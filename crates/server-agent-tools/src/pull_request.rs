//! The pull request tools update the same thread links and watches as the desktop.
use serde_json::{Value, json};
use tern_server_threads::turns::intake::Limit;
use tern_server_vcs::pull_requests::{Key, normalize_key, shell::parse_pull_request_url, visible};

use super::{AgentTools, ToolResult, answer, check_limit, text};

const CHILD_NEXT: &str =
    "End your reply with: PR <full URL>, head <SHA>, checks and reviews <state>.";

struct Target {
    key: Key,
    url: String,
}

impl Target {
    fn parse(url: &str) -> Option<Self> {
        let url = url::Url::parse(url).ok()?;
        if !matches!(url.scheme(), "https" | "http")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        let path = url.path().trim_start_matches('/');
        if let Some((repository, number)) = path.split_once("/-/merge_requests/") {
            let number: u64 = number.split('/').next()?.parse().ok()?;
            if number == 0 || number > 9_007_199_254_740_991 || !repository.contains('/') {
                return None;
            }
            let key = normalize_key(url.host_str()?, repository, number);
            let url = format!(
                "{}/{repository}/-/merge_requests/{number}",
                url.origin().ascii_serialization()
            );
            return Some(Self { key, url });
        }
        let (key, base) = parse_pull_request_url(url.as_str())?;
        let url = format!("{base}/pull/{}", key.number);
        Some(Self { key, url })
    }

    fn identity(&self) -> Value {
        json!({"host": self.key.host, "repository": self.key.repository, "number": self.key.number})
    }

    fn result(&self) -> Value {
        let mut result = self.identity();
        result["url"] = json!(self.url);
        result
    }
}

impl AgentTools<'_> {
    pub(crate) async fn pull_request(&self, name: &str, input: &Value) -> ToolResult {
        let write = name != "list_thread_pull_requests";
        let caller = if write {
            self.caller_shell(true).await?
        } else {
            Value::Null
        };
        let thread = self.target(input).await?;
        let id = text(&thread, "id");
        let links = thread["pullRequests"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|link| visible(link))
            .collect::<Vec<_>>();
        if !write {
            return Ok(list(&links, input));
        }
        let limit = self.caller.limit(&caller);
        check_limit(&limit, &thread)?;
        let child = thread["lineage"]["relationshipToParent"] == "subagent";
        let was_linked = |key: &Key| links.iter().any(|link| Key::of(link).as_ref() == Some(key));
        if name == "link_pull_requests" {
            let mut invalid = Vec::new();
            let mut fresh = Vec::new();
            let mut existing = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for url in input["urls"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                let Some(target) = Target::parse(url) else {
                    invalid.push(url);
                    continue;
                };
                if !seen.insert(target.key.clone()) {
                    continue;
                }
                if was_linked(&target.key) {
                    existing.push(target.key);
                } else {
                    self.change_link(id, &target, true, &limit).await?;
                    fresh.push(target.key);
                }
            }
            let mut result = json!({"linked": groups(fresh), "alreadyLinked": groups(existing), "linkedCount": seen.len()});
            if !invalid.is_empty() {
                result["invalidUrls"] = json!(invalid);
            }
            if child {
                result["next"] = json!(CHILD_NEXT);
            }
            return Ok(result);
        }
        if name == "unlink_pull_requests" {
            let mut unlinked = Vec::<Value>::new();
            let mut count = 0;
            for link in &links {
                let state = &link["snapshot"]["state"];
                if !input["states"]
                    .as_array()
                    .is_some_and(|states| states.contains(state))
                {
                    continue;
                }
                let Some(key) = Key::of(link) else { continue };
                self.change_link(
                    id,
                    &Target {
                        key: key.clone(),
                        url: text(link, "url").to_owned(),
                    },
                    false,
                    &limit,
                )
                .await?;
                count += 1;
                if let Some(group) = unlinked.iter_mut().find(|group| {
                    group["host"] == key.host
                        && group["repository"] == key.repository
                        && &group["state"] == state
                }) {
                    #[expect(
                        clippy::expect_used,
                        reason = "unlinked starts empty and only receives objects with a numbers array below"
                    )]
                    group["numbers"]
                        .as_array_mut()
                        .expect("group numbers")
                        .push(json!(key.number));
                } else {
                    unlinked.push(json!({"host": key.host, "repository": key.repository, "state": state, "numbers": [key.number]}));
                }
            }
            return Ok(
                json!({"unlinked": unlinked, "unlinkedCount": count, "remaining": links.len() - count}),
            );
        }
        let target = self.pr_target(input, &thread).await?;
        let existing = was_linked(&target.key);
        let mut result = target.result();
        match name {
            "link_pull_request" => {
                if !existing {
                    self.change_link(id, &target, true, &limit).await?;
                }
                result["alreadyLinked"] = json!(existing);
                if child {
                    result["next"] = json!(CHILD_NEXT);
                }
            }
            "unlink_pull_request" => {
                if existing {
                    self.change_link(id, &target, false, &limit).await?;
                }
                result = target.identity();
                result["wasLinked"] = json!(existing);
            }
            _ => {
                return self
                    .watch(name == "watch_pull_request", input, &thread, &target, limit)
                    .await;
            }
        }
        Ok(result)
    }

    async fn pr_target(&self, input: &Value, thread: &Value) -> Result<Target, String> {
        if let Some(url) = input["url"].as_str() {
            return Target::parse(url).ok_or_else(|| {
                "This is not a recognised pull request URL. Pass repository and number instead."
                    .to_owned()
            });
        }
        let project = self.project(text(thread, "projectId")).await?;
        let identity = &project["repositoryIdentity"];
        let host = input["host"]
            .as_str()
            .or_else(|| identity["host"].as_str())
            .ok_or_else(|| {
                "This thread's project has no recognised remote. Pass host or url.".to_owned()
            })?;
        let repository = input["repository"]
            .as_str()
            .or_else(|| identity["repository"].as_str())
            .ok_or_else(|| "Pass repository and number, or a pull request URL.".to_owned())?;
        let number = input["number"]
            .as_u64()
            .ok_or_else(|| "Pass a pull request number or URL.".to_owned())?;
        let prefix = if host == "gitlab.com" {
            "-/merge_requests"
        } else {
            "pull"
        };
        Target::parse(&format!("https://{host}/{repository}/{prefix}/{number}"))
            .ok_or_else(|| "This is not a recognised pull request target.".to_owned())
    }

    async fn change_link(
        &self,
        id: &str,
        target: &Target,
        linking: bool,
        limit: &Limit,
    ) -> Result<(), String> {
        let mut command = target.result();
        let tag = if linking { "link" } else { "unlink" };
        command["type"] = json!(format!("thread.pull-request.{tag}"));
        command["commandId"] = json!(format!("server:mcp-pr-{tag}:{id}:{}", uuid::Uuid::new_v4()));
        command["threadId"] = json!(id);
        if linking {
            command["source"] = json!("agent");
        }
        self.threads
            .link_pull_request_with_limit(&command, Some(limit.clone()))
            .await
            .map(|_| ())
    }

    async fn watch(
        &self,
        watching: bool,
        input: &Value,
        thread: &Value,
        target: &Target,
        limit: Limit,
    ) -> ToolResult {
        let id = text(thread, "id");
        if watching && thread["lineage"]["relationshipToParent"] == "subagent" {
            return Err("A subagent's parent thread watches pull requests.".to_owned());
        }
        let before = linked(thread, &target.key).unwrap_or(&Value::Null);
        let was_watching = !before["watch"].is_null();
        let mut result = target.result();
        result["watching"] = json!(false);
        result["wasWatching"] = json!(was_watching);
        let summary = if watching && !was_watching && before["snapshot"]["state"] != "merged" {
            self.source_control.read_pull_request(self.threads.db(), "summary", json!({
                "projectId": thread["projectId"], "host": target.key.host,
                "repository": target.key.repository, "number": target.key.number, "allowStale": false,
            }), json!({"recoverTransientFailure": false, "bypassCache": true})).await.and_then(Result::ok)
        } else {
            None
        };
        let state = if before["snapshot"]["state"] == "merged" {
            Some("merged")
        } else {
            summary
                .as_ref()
                .and_then(|summary| summary["state"].as_str())
        };
        if watching && let Some(state @ ("closed" | "merged")) = state {
            result["state"] = json!(state);
            result["next"] = json!(format!(
                "This PR is already {state}, so there is nothing to watch. Report that and end your turn."
            ));
            return Ok(result);
        }
        let mut command = target.identity();
        command["type"] = json!("thread.pull-request.watch");
        command["threadId"] = json!(id);
        command["commandId"] = json!(format!("server:mcp-pr-watch:{id}:{}", uuid::Uuid::new_v4()));
        command["watching"] = json!(watching);
        if watching {
            command["link"] = json!({"url": target.url, "source": "agent"});
            if let Some(until) = input.get("until") {
                command["until"] = until.clone();
            }
            if let Some(summary) = summary {
                command["checksPending"] = json!(summary["checksState"] == "pending");
                if !summary["checksState"].is_null() {
                    result["checksState"] = summary["checksState"].clone();
                    if summary["checksState"] == "passing" {
                        result["next"] = json!(
                            "Checks already pass on this head, so no wake will come for them. Act on that now; the watch still wakes you on later changes."
                        );
                    }
                }
            }
        }
        answer(self.threads.dispatch_with(&command, Some(limit)).await)?;
        result["watching"] = json!(
            linked(&self.shell(id).await?, &target.key)
                .is_some_and(|link| !link["watch"].is_null())
        );
        Ok(result)
    }
}

fn groups(keys: Vec<Key>) -> Vec<Value> {
    let mut groups = Vec::<Value>::new();
    for key in keys {
        if let Some(group) = groups
            .iter_mut()
            .find(|group| group["host"] == key.host && group["repository"] == key.repository)
        {
            #[expect(
                clippy::expect_used,
                reason = "groups starts empty and only receives objects with a numbers array below"
            )]
            group["numbers"]
                .as_array_mut()
                .expect("group numbers")
                .push(json!(key.number));
        } else {
            groups.push(
                json!({"host": key.host, "repository": key.repository, "numbers": [key.number]}),
            );
        }
    }
    groups
}

fn linked<'a>(thread: &'a Value, key: &Key) -> Option<&'a Value> {
    thread["pullRequests"]
        .as_array()?
        .iter()
        .find(|link| visible(link) && Key::of(link).as_ref() == Some(key))
}

fn list(links: &[&Value], input: &Value) -> Value {
    let mut rows = links.iter().copied().enumerate().filter_map(|(index, link)| {
        let key = Key::of(link)?;
        let state = link["snapshot"]["state"].as_str().unwrap_or("open");
        let states = input["states"].as_array();
        if states.is_some_and(|states| !states.is_empty() && !states.contains(&json!(state))) {
            return None;
        }
        let cursor = format!("{} {} {} {:010}", text(link, "linkedAt"), text(link, "host"), key.repository, key.number);
        if cursor.as_str() <= text(input, "cursor") {
            return None;
        }
        Some((index, cursor, json!({
            "host": key.host, "repository": link["repository"], "number": key.number,
            "url": link["url"], "source": link["source"], "watching": !link["watch"].is_null(),
            "state": link["snapshot"]["state"], "title": link["snapshot"]["title"],
            "headBranch": link["snapshot"]["headBranch"], "baseBranch": link["snapshot"]["baseBranch"],
            "isDraft": link["snapshot"]["isDraft"], "stack": null,
        })))
    }).collect::<Vec<_>>();
    rows.sort_by(|left, right| left.1.cmp(&right.1));
    let next = (rows.len() > 50).then(|| rows[49].1.clone());
    rows.truncate(50);
    let chains = chains(links).into_iter().filter_map(|(kind, entries)| {
        let mut present = false;
        for (index, depth) in &entries {
            if let Some((_, _, value)) = rows.iter_mut().find(|(row, _, _)| *row == *index) {
                present = true;
                if entries.len() > 1 {
                    value["stack"] = json!({"kind": kind, "position": depth + 1, "size": entries.len()});
                }
            }
        }
        present.then(|| json!({"kind": kind, "numbers": entries.iter().map(|(index, _)| &links[*index]["number"]).collect::<Vec<_>>()}))
    }).collect::<Vec<_>>();
    json!({"pullRequests": rows.into_iter().map(|(_, _, row)| row).collect::<Vec<_>>(), "chains": chains, "nextCursor": next})
}

fn chains(links: &[&Value]) -> Vec<(&'static str, Vec<(usize, usize)>)> {
    let repository = |i: usize| Key::of(links[i]).map(|key| (key.host, key.repository));
    let mut chains = Vec::new();
    let mut placed = vec![false; links.len()];
    for (i, link) in links.iter().enumerate() {
        let Some(stack) = link["stack"]["id"].as_str() else {
            continue;
        };
        if placed[i] {
            continue;
        }
        let mut members = (i..links.len())
            .filter(|n| links[*n]["stack"]["id"] == stack && repository(*n) == repository(i))
            .collect::<Vec<_>>();
        let layers_for = |member: usize| {
            links[member]["stack"]["layers"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
        };
        let layers = members
            .iter()
            .map(|member| layers_for(*member))
            .max_by_key(|layers| {
                let covered = layers
                    .iter()
                    .filter(|layer| {
                        members
                            .iter()
                            .any(|m| links[*m]["number"] == layer["number"])
                    })
                    .count();
                (covered, layers.len())
            })
            .unwrap_or_default();
        members.sort_by_key(|member| {
            layers
                .iter()
                .position(|layer| layer["number"] == links[*member]["number"])
                .unwrap_or(layers.len())
        });
        for member in &members {
            placed[*member] = true;
        }
        chains.push((
            "native",
            members
                .into_iter()
                .enumerate()
                .map(|(depth, i)| (i, depth))
                .collect(),
        ));
    }
    let parents = links
        .iter()
        .enumerate()
        .map(|(i, link)| {
            let branch = link["snapshot"]["baseBranch"].as_str()?;
            let mut parents = (0..links.len()).filter(|other| {
                !placed[*other]
                    && links[*other]["snapshot"]["headBranch"] == branch
                    && repository(*other) == repository(i)
            });
            let parent = parents.next()?;
            (parent != i && parents.next().is_none()).then_some(parent)
        })
        .collect::<Vec<_>>();
    for (root, parent) in parents.iter().enumerate() {
        if placed[root] || parent.is_some() {
            continue;
        }
        let mut pending = vec![(root, 0)];
        let mut layers = Vec::new();
        while let Some((i, depth)) = pending.pop() {
            if placed[i] {
                continue;
            }
            placed[i] = true;
            layers.push((i, depth));
            pending.extend(
                parents
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, parent)| **parent == Some(i))
                    .map(|(child, _)| (child, depth + 1)),
            );
        }
        chains.push(("derived", layers));
    }
    chains.extend(
        placed
            .iter()
            .enumerate()
            .filter(|(_, placed)| !**placed)
            .map(|(index, _)| ("derived", vec![(index, 0)])),
    );
    chains
}
