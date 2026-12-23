//! Agent reads, messages and waits for local threads.
use serde_json::{Value, json};
use tern_protocol::ids::ThreadId;
use tern_protocol::thread_links::ThreadLink;
use tern_server_projection::reads;
use tern_server_wire::time::parse_millis;
use tern_server_wire::uri::encode_uri_component;

use super::{AgentTools, ToolResult, answer, check_limit, text, workflow_step::is_step};

impl AgentTools<'_> {
    /// A Markdown link tern opens on this server or its named environment.
    pub(crate) fn link(&self, thread_id: &str, title: &str) -> String {
        ThreadLink {
            environment: Some(self.environment_id.to_owned()),
            thread: ThreadId(thread_id.to_owned()),
        }
        .markdown(title)
    }

    pub(crate) async fn list_threads(&self, input: &Value) -> ToolResult {
        let caller = self.caller_shell(false).await?;
        let project = if input["allProjects"] == true {
            None
        } else {
            Some(input["projectId"].as_str().or_else(|| caller["projectId"].as_str()).ok_or_else(|| {
                "Pass projectId, or allProjects: true for every project. This MCP client is not running inside a tern thread.".to_owned()
            })?.to_owned())
        };
        if input["allProjects"] != true
            && let Some(project) = input["projectId"].as_str()
        {
            self.project(project).await?;
        }
        let db = self.threads.db().clone();
        let shell = self.shell.clone();
        let filter = input.clone();
        let project_id = project.clone();
        let step = is_step(&caller).then(|| text(&caller, "id").to_owned());
        let list = tokio::task::spawn_blocking(move || {
            let list = reads::active_threads(&db, project_id.as_deref())?;
            let mut candidates = list.as_array().cloned().unwrap_or_default();
            candidates.sort_by(|left, right| {
                text(right, "updatedAt")
                    .cmp(text(left, "updatedAt"))
                    .then_with(|| text(left, "id").cmp(text(right, "id")))
            });
            candidates.retain(|thread| {
                // Side chats are never listed (`isListedThreadLineage`).
                let lineage = &thread["lineage"];
                lineage["sideChat"] != true
                    && (filter["includeSubagents"] != false
                        || (lineage["relationshipToParent"] != "subagent" && !is_step(thread)))
                    && step
                        .as_deref()
                        .is_none_or(|step| !is_step(thread) || text(thread, "id") == step)
                    && filter["settled"]
                        .as_bool()
                        .is_none_or(|value| value == settled(thread))
                    && filter["titleContains"].as_str().is_none_or(|title| {
                        text(thread, "title")
                            .to_lowercase()
                            .contains(&title.to_lowercase())
                    })
            });
            let cursor = offset(&filter, "cursor", 0);
            let limit = offset(&filter, "limit", 10).min(100);
            let statuses = filter["statuses"]
                .as_array()
                .filter(|values| !values.is_empty());
            let by_shell = statuses.is_some() || filter["snoozed"].is_boolean();
            let count = candidates.len();
            let ids = candidates
                .into_iter()
                .map(|thread| text(&thread, "id").to_owned());
            let ids = if by_shell {
                ids.collect::<Vec<_>>()
            } else {
                ids.skip(cursor).take(limit).collect::<Vec<_>>()
            };
            let mut shells = shell.active_shells(&ids)?["threads"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let ordering = ids
                .iter()
                .enumerate()
                .map(|(index, id)| (id.as_str(), index))
                .collect::<std::collections::HashMap<_, _>>();
            shells.sort_by_key(|shell| ordering.get(text(shell, "id")).copied());
            if by_shell {
                shells.retain(|shell| {
                    statuses.is_none_or(|values| values.contains(&status(shell)))
                        && filter["snoozed"]
                            .as_bool()
                            .is_none_or(|value| value == snoozed(shell))
                });
                let total = shells.len();
                Ok::<_, String>((shells.into_iter().skip(cursor).take(limit).collect(), total))
            } else {
                Ok((shells, count))
            }
        })
        .await
        .map_err(|_| "Unable to list threads.".to_owned())??;
        let (shells, total) = list;
        let end = offset(input, "cursor", 0).saturating_add(offset(input, "limit", 10).min(100));
        Ok(json!({
            "projectId": project, "currentThreadId": caller["id"],
            "threads": shells.iter().map(|shell| ordered(self.summary(shell, true), &[
                "threadId", "projectId", "title", "link", "createdBy", "creationSource",
                "status", "latestRunId", "providerInstanceId", "model", "runtimeMode",
                "interactionMode", "linkedPullRequest", "pullRequests", "pullRequestCount",
                "openPullRequestCount", "settled", "settledAt", "snoozed", "snoozedUntil",
                "pinned", "blockedOnThreadWait", "pendingBackgroundTasks", "parentThreadId",
                "relationshipToParent", "delegatedFrom", "itemCount", "createdAt", "updatedAt",
            ])).collect::<Vec<_>>(),
            "nextCursor": (end < total).then_some(end), "total": total,
        }))
    }

    pub(crate) async fn project(&self, id: &str) -> ToolResult {
        let shell = self.shell.clone();
        let ids = vec![id.to_owned()];
        tokio::task::spawn_blocking(move || {
            let value = shell.project_shells(Some(&ids))?;
            value
                .as_array()
                .and_then(|projects| projects.first().cloned())
                .ok_or_else(|| "The project was not found.".to_owned())
        })
        .await
        .map_err(|_| "The operation could not be completed.".to_owned())?
    }

    pub(crate) async fn send(&self, input: &Value) -> ToolResult {
        let caller = self.caller_shell(true).await?;
        let target = self.target(input).await?;
        let limit = self.caller.limit(&caller);
        check_limit(&limit, &target)?;
        let thread_id = text(&target, "id");
        let key = input["clientRequestId"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let key = encode_uri_component(&key);
        let namespace = encode_uri_component(self.caller.namespace());
        let message = format!("message:mcp:{namespace}:thread-send:{key}");
        let mut request = json!({
            "projectId": target["projectId"], "threadId": thread_id,
            "commandId": format!("command:mcp:{namespace}:thread-send:{key}"),
            "messageId": message, "text": input["message"], "createdBy": "agent",
            "creationSource": "mcp", "freshContext": input["freshContext"] == true,
            "limit": {"runtimeMode": limit.runtime_mode, "interactionMode": limit.interaction_mode},
        });
        for field in ["mode", "outputSchema"] {
            if let Some(value) = input.get(field) {
                request[field] = value.clone();
            }
        }
        if !caller.is_null() {
            request["senderThreadId"] = caller["id"].clone();
        }
        let sent = answer(self.threads.send(&request).await)?;
        let run = &sent["run"];
        let mut result = json!({
            "threadId": thread_id, "link": self.link(thread_id, text(&target, "title")),
            "messageId": message, "runId": run["id"], "status": run["status"],
            "delivery": sent["delivery"],
        });
        if let Some(task) = run.get("delegatedTaskId") {
            result["taskId"] = task.clone();
        }
        Ok(result)
    }

    async fn child_wakes_parent(
        &self,
        parent: &str,
        target: &Value,
        run: &Value,
    ) -> Result<bool, String> {
        // The first run is untagged. Its fork node names the task until it has a result.
        let tagged = run["delegatedTaskId"].as_str();
        let fork = &target["forkedFrom"];
        let Some(task_id) =
            tagged.or_else(|| fork["nodeId"].as_str().filter(|_| fork["type"] == "node"))
        else {
            return Ok(false);
        };
        let db = self.threads.db().clone();
        let parent = parent.to_owned();
        let child = text(target, "id").to_owned();
        let task_id = task_id.to_owned();
        let tagged = tagged.is_some();
        tokio::task::spawn_blocking(move || {
            let error = |value: Value| text(&value, "message").to_owned();
            let tasks = reads::thread_records(
                &db,
                &parent,
                &["subagents".into()],
                &serde_json::Map::from_iter([("subagentIds".into(), json!([task_id]))]),
            )
            .map_err(error)?;
            let task = &tasks["subagents"][0];
            if task["id"] != task_id
                || task["origin"] != "app_owned"
                || task["threadId"] != parent
                || task["childThreadId"] != child
                || task["completionDelivery"]["state"] == "disposed"
                || (!tagged && !task["result"].is_null())
            {
                return Ok(false);
            }
            // A live question or approval needs an answer before the child can finish.
            let records = reads::thread_records(
                &db,
                &child,
                &["runtimeRequests".into()],
                &serde_json::Map::from_iter([(
                    "runtimeRequestStatuses".into(),
                    json!(["pending"]),
                )]),
            )
            .map_err(error)?;
            Ok(!records["runtimeRequests"]
                .as_array()
                .is_some_and(|requests| {
                    requests
                        .iter()
                        .any(|request| request["responseCapability"]["type"] == "live")
                }))
        })
        .await
        .map_err(|_| "Could not check whether the child will wake this thread.".to_owned())?
    }

    pub(crate) async fn wait(&self, input: &Value) -> ToolResult {
        let caller = self.caller_shell(false).await?;
        let target = self.target(input).await?;
        let mut request = input.clone();
        request["projectId"] = target["projectId"].clone();
        request["timeoutMs"] = json!(input["timeoutMs"].as_u64().unwrap_or(30_000));
        let waited = answer(self.threads.wait(&request).await)?;
        let run = &waited["run"];
        let mut result = json!({
            "threadId": target["id"], "runId": run["id"],
            "status": run_outcome(run), "timedOut": waited["timedOut"],
        });
        if waited["timedOut"] == true
            && result["status"] != "waiting"
            && let Some(parent) = caller["id"].as_str()
            && self.child_wakes_parent(parent, &target, run).await?
        {
            result["next"] = json!(super::delegation::RUNNING_TASK_NEXT);
        }
        if let Some(output) = run["output"].get("value") {
            result["output"] = output.clone();
        }
        let failure = &run["failure"];
        if result["status"] == "failed" && failure.is_object() {
            result["failure"] = json!({"class": failure["class"], "message": failure["message"]});
        }
        if let Some(run) = waited.get("resultRun") {
            result["resultRun"] = json!({"runId": run["id"], "status": run_outcome(run)});
        }
        Ok(result)
    }

    pub(crate) fn summary(&self, shell: &Value, include_links: bool) -> Value {
        let work = shell["pendingBackgroundTasks"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|task| {
                let mut task = task.clone();
                if let Some(fields) = task.as_object_mut() {
                    fields.retain(|name, _| {
                        matches!(
                            name.as_str(),
                            "taskId" | "kind" | "description" | "awaited" | "childThreadId"
                        )
                    });
                }
                task
            })
            .collect::<Vec<_>>();
        let mut summary = json!({
            "threadId": shell["id"], "projectId": shell["projectId"], "title": shell["title"],
            "link": self.link(text(shell, "id"), text(shell, "title")),
            "createdBy": shell["createdBy"], "creationSource": shell["creationSource"],
            "status": status(shell), "latestRunId": shell["latestRunId"],
            "providerInstanceId": shell["modelSelection"]["instanceId"], "model": shell["modelSelection"]["model"],
            "runtimeMode": shell["runtimeMode"], "interactionMode": shell["interactionMode"],
            "linkedPullRequest": shell["linkedPullRequest"],
            "settled": settled(shell), "settledAt": if settled(shell) { &shell["settledAt"] } else { &Value::Null },
            "snoozed": snoozed(shell), "snoozedUntil": if snoozed(shell) { &shell["snoozedUntil"] } else { &Value::Null },
            "pinned": !shell["pinnedAt"].is_null(), "blockedOnThreadWait": shell["blockedOnThreadWait"] == true,
            "pendingBackgroundTasks": work, "parentThreadId": shell["lineage"]["parentThreadId"],
            "relationshipToParent": shell["lineage"]["relationshipToParent"], "itemCount": shell["visibleItemCount"],
            "createdAt": shell["createdAt"], "updatedAt": shell["updatedAt"],
        });
        if !shell["delegatedFrom"].is_null() {
            summary["delegatedFrom"] = shell["delegatedFrom"].clone();
        }
        let links = shell["pullRequests"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|link| link["source"] != "stack-dismissed")
            .collect::<Vec<_>>();
        summary["pullRequestCount"] = json!(links.len());
        if include_links {
            let mut open = links
                .into_iter()
                .filter(|link| {
                    !matches!(
                        link["snapshot"]["state"].as_str(),
                        Some("merged" | "closed")
                    )
                })
                .collect::<Vec<_>>();
            open.sort_by_key(|link| {
                std::cmp::Reverse((
                    !link["watch"].is_null(),
                    text(&link["snapshot"], "updatedAt").max(text(link, "linkedAt")),
                ))
            });
            summary["openPullRequestCount"] = json!(open.len());
            summary["pullRequests"] = json!(open.into_iter().take(5).map(|link| json!({
                "host": link["host"], "repository": link["repository"], "number": link["number"],
                "url": link["url"], "source": link["source"], "state": link["snapshot"]["state"],
                "watching": !link["watch"].is_null(), "watchStartedAt": link["watch"]["startedAt"],
            })).collect::<Vec<_>>());
        }
        summary
    }
}

pub(crate) fn offset(input: &Value, key: &str, default: usize) -> usize {
    input[key]
        .as_u64()
        .and_then(|number| usize::try_from(number).ok())
        .unwrap_or(default)
}

fn settled(shell: &Value) -> bool {
    shell["settledOverride"] == "settled"
}

fn snoozed(shell: &Value) -> bool {
    parse_millis(text(shell, "snoozedUntil"))
        .is_some_and(|end| end > jiff::Timestamp::now().as_millisecond())
}

fn status(shell: &Value) -> Value {
    if !shell["activityRunStatus"].is_null() {
        return shell["activityRunStatus"].clone();
    }
    if shell["status"] != "failed"
        && shell["pendingBackgroundTasks"]
            .as_array()
            .is_some_and(|tasks| {
                tasks.iter().any(|task| {
                    task["awaited"] == true
                        || matches!(task["kind"].as_str(), Some("subagent" | "wait"))
                })
            })
    {
        return json!("waiting");
    }
    shell["status"].clone()
}

fn run_outcome(run: &Value) -> Value {
    if run.is_null() {
        json!("idle")
    } else {
        run["status"].clone()
    }
}

/// MCP also returns the answer as serialized text, so keep the upstream field order.
pub(crate) fn ordered(mut value: Value, fields: &[&str]) -> Value {
    #[expect(
        clippy::expect_used,
        reason = "all callers pass the object literals from summary or timeline_item"
    )]
    let object = value.as_object_mut().expect("tool result object");
    let ordered = fields
        .iter()
        .filter_map(|name| {
            object
                .shift_remove(*name)
                .map(|value| ((*name).to_owned(), value))
        })
        .collect();
    debug_assert!(object.is_empty(), "uncopied tool result fields");
    Value::Object(ordered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_is_snoozed_until_its_wake_time_or_without_end() {
        for (until, expected) in [
            (json!(null), false),
            (json!("2020-01-01T00:00:00.000Z"), false),
            (json!("2999-01-01T00:00:00.000Z"), true),
            (json!("9999-12-31T23:59:59.000Z"), true),
        ] {
            assert_eq!(
                snoozed(&json!({ "snoozedUntil": until })),
                expected,
                "{until}"
            );
        }
    }
}
