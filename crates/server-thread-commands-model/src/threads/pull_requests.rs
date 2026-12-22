//! What `thread.pull-request.link` and `thread.pull-request.unlink` decide, ported from the case
//! of `Orchestrator.ts`'s thread decider: the command's fields (`Link`), and the thread's links
//! after it (`decide`). A Git action that opened a pull request and the pull request tools of
//! agents send them; `tern-server-threads`' `threads::pull_requests` reads the thread and commits
//! the event.

use serde_json::{Map, Value, json};
use tern_server_projection_model::pull_requests::Key;
use tern_server_projection_model::thread::Thread;
use tern_server_wire::schema::js_trim;

use super::decide::thread_event;
use super::plan::{Plan, Refusal};
use super::pull_request_sync::visible;
use super::watches::LINK_SOURCES;
use crate::turns::intake::Limit;

/// `legacyThreadPullRequestKey`: the key of a pull request recorded before links held one, read
/// from its URL. `tern_server_vcs::pull_requests::legacy_key` parses it.
pub type LegacyKey = fn(&Value) -> Option<Key>;

/// The link or unlink command's fields, as `OrchestrationV2ServerCommand` decodes them.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    /// `thread.pull-request.link` or `thread.pull-request.unlink`.
    pub kind: &'static str,
    pub command_id: String,
    pub thread_id: String,
    /// The key, URL, source and optional repository web URL.
    pub fields: Map<String, Value>,
}

impl Link {
    /// A link or unlink command; `None` for any other.
    pub fn read(command: &Value) -> Option<Self> {
        let object = command.as_object()?;
        let kind = match object.get("type")?.as_str()? {
            "thread.pull-request.link" => "thread.pull-request.link",
            "thread.pull-request.unlink" => "thread.pull-request.unlink",
            _ => return None,
        };
        let text = |key: &str| {
            let value = js_trim(object.get(key)?.as_str()?);
            (!value.is_empty()).then(|| value.to_owned())
        };
        let mut fields = Map::new();
        for key in ["host", "repository", "url", "source", "repositoryWebUrl"] {
            if let Some(value) = text(key) {
                fields.insert(key.to_owned(), json!(value));
            }
        }
        let number = object
            .get("number")?
            .as_u64()
            .filter(|number| (1..=9_007_199_254_740_991).contains(number))?;
        fields.insert("number".to_owned(), json!(number));
        let required: &[&str] = if kind == "thread.pull-request.link" {
            let source = fields.get("source").and_then(Value::as_str)?;
            if !LINK_SOURCES.contains(&source) {
                return None;
            }
            &["host", "repository", "url"]
        } else {
            &["host", "repository"]
        };
        required
            .iter()
            .all(|key| fields.contains_key(*key))
            .then_some(Self {
                kind,
                command_id: text("commandId")?,
                thread_id: text("threadId")?,
                fields,
            })
    }
}

fn fresh(key: &Key, url: &Value, source: &str, now: &str) -> Value {
    json!({"host": key.host, "repository": key.repository, "number": key.number,
        "url": url, "source": source, "linkedAt": now, "snapshot": null, "stack": null})
}

/// The thread's links and `linkedPullRequest` after `link`, or `None` when they stay as they
/// are. `legacy` is the thread's `linkedPullRequest` and `branch` its `branchPullRequest`.
fn change(
    link: &Link,
    now: &str,
    legacy: &Value,
    branch: &Value,
    mut links: Vec<Value>,
    legacy_key: LegacyKey,
) -> Option<(Vec<Value>, Value)> {
    let fields = Value::Object(link.fields.clone());
    let key = Key::of(&fields)?;
    let mut existing = links
        .iter()
        .position(|row| Key::of(row).as_ref() == Some(&key));
    if link.kind == "thread.pull-request.link" {
        let source = fields["source"].as_str()?;
        if existing.is_some_and(|index| {
            links[index]["source"] != "stack-dismissed"
                || matches!(source, "stack" | "stack-dismissed")
        }) {
            return None;
        }
        let branch_key = legacy_key(branch);
        let keep_branch = source == "manual"
            || source == "created"
                && branch_key.as_ref().is_some_and(|branch| {
                    branch.host != key.host || branch.repository != key.repository
                });
        if keep_branch
            && !links.iter().any(visible)
            && let Some(branch_key) = branch_key
            && branch_key != key
            && !links
                .iter()
                .any(|row| Key::of(row).as_ref() == Some(&branch_key))
        {
            links.insert(0, fresh(&branch_key, &branch["url"], "manual", now));
            existing = existing.map(|index| index + 1);
        }
        let mut entry = existing.map_or_else(
            || fresh(&key, &fields["url"], source, now),
            |index| links.remove(index),
        );
        entry["source"] = fields["source"].clone();
        entry["url"] = fields["url"].clone();
        if let Some(web_url) = fields.get("repositoryWebUrl") {
            entry["repositoryWebUrl"] = web_url.clone();
        }
        links.push(entry);
    } else {
        let index = existing?;
        let belongs_to_stack = links[index]["source"] == "stack"
            || !links[index]["stack"].is_null()
            || links.iter().any(|row| {
                Key::of(row)
                    .is_some_and(|row| row.host == key.host && row.repository == key.repository)
                    && row["stack"]["layers"].as_array().is_some_and(|layers| {
                        layers
                            .iter()
                            .any(|layer| layer["number"].as_u64() == Some(key.number))
                    })
            });
        if belongs_to_stack {
            let entry = links[index].as_object_mut()?;
            entry.insert("source".into(), json!("stack-dismissed"));
            if let Some(watch) = entry.remove("watch").filter(|watch| !watch.is_null()) {
                entry.insert("endedWatch".into(), watch);
            }
        } else {
            links.remove(index);
        }
    }
    let kept = legacy_key(legacy).is_some_and(|key| {
        links
            .iter()
            .any(|row| visible(row) && Key::of(row).as_ref() == Some(&key))
    });
    Some((links, if kept { legacy.clone() } else { Value::Null }))
}

/// The event `link` leaves on `thread`, within the modes of the agent it is sent for (`limit`).
pub fn decide(
    link: &Link,
    mut updated: Thread,
    limit: Option<&Limit>,
    legacy_key: LegacyKey,
    now: &str,
) -> Result<Plan, Refusal> {
    if updated.deleted() {
        return Err(Refusal::Dispatch(format!(
            "Thread {} is deleted.",
            link.thread_id
        )));
    }
    if let Some(limit) = limit
        && let Some(refusal) = limit.refusal(
            &link.thread_id,
            updated.text("runtimeMode").unwrap_or("full-access"),
            updated.text("interactionMode").unwrap_or("default"),
        )
    {
        return Err(refusal);
    }
    let legacy = updated.get("linkedPullRequest").unwrap_or(&Value::Null);
    let branch = updated.get("branchPullRequest").unwrap_or(&Value::Null);
    let links = match updated.get("pullRequests") {
        Some(Value::Array(links)) => links.clone(),
        None => legacy_key(legacy)
            .map(|key| fresh(&key, &legacy["url"], "manual", "1970-01-01T00:00:00.000Z"))
            .into_iter()
            .collect(),
        Some(_) => {
            return Err(Refusal::Dispatch(
                "The stored pull request links are invalid.".into(),
            ));
        }
    };
    if let Some((links, legacy)) = change(link, now, legacy, branch, links, legacy_key) {
        updated.set("pullRequests", Value::Array(links));
        updated.set("linkedPullRequest", legacy);
        updated.set("updatedAt", json!(now));
    }
    thread_event("thread.pull-request-synced", &updated, now).map(|event| Plan {
        events: vec![event],
        ..Plan::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlinking_a_stack_layer_preserves_its_ended_watch_and_allows_manual_relinking() {
        let command = Link::read(&json!({
            "type": "thread.pull-request.link",
            "commandId": "created",
            "threadId": "t",
            "host": "github.com",
            "repository": "acme/demo",
            "number": 12,
            "url": "https://github.com/acme/demo/pull/12",
            "source": "created",
        }))
        .unwrap();
        let now = "2026-12-03T00:00:00.000Z";
        let mut stack_layer = fresh(
            &Key::of(&Value::Object(command.fields.clone())).unwrap(),
            &command.fields["url"],
            "stack",
            now,
        );
        stack_layer["watch"] = json!({"status": "watching"});
        let unlink = Link {
            kind: "thread.pull-request.unlink",
            ..command.clone()
        };
        let changed = |link: &Link, links| {
            change(link, now, &Value::Null, &Value::Null, links, |link| {
                Key::of(link)
            })
            .unwrap()
            .0
        };
        let dismissed = changed(&unlink, vec![stack_layer]);
        assert_eq!(dismissed[0]["source"], "stack-dismissed");
        assert_eq!(dismissed[0]["endedWatch"]["status"], "watching");
        assert!(dismissed[0].get("watch").is_none());
        let relinked = changed(&command, dismissed);
        assert_eq!(relinked[0]["source"], "created");
        assert_eq!(relinked[0]["endedWatch"]["status"], "watching");
    }
}
