//! The bounded agent-facing thread timeline. Provider-internal records are projected to the
//! same public fields used by the MCP toolkit.
use serde_json::{Value, json};
use tern_server_projection::{reads, search::snippet::without_webhook_token};

use super::{
    AgentTools, ToolResult,
    orchestrator::{offset, ordered},
    text,
};

const PAGE_BUDGET: usize = 48_000;

impl AgentTools<'_> {
    pub(crate) async fn read_thread(&self, input: &Value) -> ToolResult {
        self.caller_shell(false).await?;
        let id = text(input, "threadId");
        let shell = self.shell(id).await?;
        if shell.is_null() || !shell["deletedAt"].is_null() {
            return Err(format!("Thread {id} is no longer available."));
        }
        let db = self.threads.db().clone();
        let thread_id = id.to_owned();
        let read_input = input.clone();
        let (mut items, page, runs, count, pending) = tokio::task::spawn_blocking(move || {
            let input = read_input;
            let error = |value: Value| text(&value, "message").to_owned();
            let newest_first =
                input.get("beforePosition").is_some() || input.get("afterPosition").is_none();
            let mut options = serde_json::Map::new();
            for field in ["afterPosition", "beforePosition", "itemId", "view"] {
                if let Some(value) = input.get(field) {
                    options.insert(field.to_owned(), value.clone());
                }
            }
            options.entry("view").or_insert(json!("messages"));
            options.insert(
                "limit".to_owned(),
                json!(offset(&input, "limit", 10).min(100)),
            );
            if newest_first {
                options.entry("beforePosition").or_insert(Value::Null);
            }
            let page = reads::timeline_page(&db, &thread_id, &options).map_err(error)?;
            let mut scope = serde_json::Map::new();
            scope.insert(
                "latestRunLimit".into(),
                json!(offset(&input, "runLimit", 10).min(100)),
            );
            scope.insert(
                "runStatuses".into(),
                json!(["preparing", "queued", "starting", "running", "waiting"]),
            );
            scope.insert("runtimeRequestStatuses".into(), json!(["pending"]));
            let records = reads::thread_records(
                &db,
                &thread_id,
                &["runs".into(), "runtimeRequests".into()],
                &scope,
            )
            .map_err(error)?;
            let count = reads::run_count(&db, &thread_id).map_err(error)?;
            let mut runs = records["runs"].as_array().cloned().unwrap_or_default();
            runs.sort_by_key(|run| std::cmp::Reverse(run["ordinal"].as_u64().unwrap_or_default()));
            runs.truncate(offset(&input, "runLimit", 10).min(100));
            let attempts = runs
                .iter()
                .filter_map(|run| run["activeAttemptId"].as_str())
                .collect::<Vec<_>>();
            let mut filter = serde_json::Map::new();
            filter.insert("providerTurnAttemptIds".into(), json!(attempts));
            let providers =
                reads::thread_records(&db, &thread_id, &["providerTurns".into()], &filter)
                    .map_err(error)?;
            let runs = runs
                .iter()
                .map(|run| {
                    let model = providers["providerTurns"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|turn| turn["attemptId"] == run["activeAttemptId"])
                        .max_by_key(|turn| turn["ordinal"].as_u64().unwrap_or_default())
                        .map_or(&Value::Null, |turn| &turn["model"]);
                    json!({
                        "runId": run["id"], "ordinal": run["ordinal"], "status": run["status"],
                        "providerInstanceId": run["modelSelection"]["instanceId"],
                        "model": run["modelSelection"]["model"], "executedModel": model,
                        "requestedAt": run["requestedAt"], "startedAt": run["startedAt"],
                        "completedAt": run["completedAt"],
                    })
                })
                .collect::<Vec<_>>();
            let pending = records["runtimeRequests"].as_array().map_or(0, Vec::len);
            let mut selected = std::collections::BTreeMap::<&str, Vec<&str>>::new();
            let rows = page["items"].as_array().into_iter().flatten();
            for row in rows.clone() {
                if let Some(id) = row["item"]["messageId"].as_str() {
                    selected
                        .entry(text(row, "sourceThreadId"))
                        .or_default()
                        .push(id);
                }
            }
            let mut messages = std::collections::BTreeMap::new();
            for (thread, ids) in selected {
                let mut filter = serde_json::Map::new();
                filter.insert("messageIds".into(), json!(ids));
                let records = reads::thread_records(&db, thread, &["messages".into()], &filter)
                    .map_err(error)?;
                messages.insert(thread, records);
            }
            let empty = Value::Null;
            let items = rows
                .map(|row| {
                    let message = messages
                        .get(text(row, "sourceThreadId"))
                        .and_then(|record| record["messages"].as_array())
                        .and_then(|messages| {
                            messages
                                .iter()
                                .find(|message| message["id"] == row["item"]["messageId"])
                        })
                        .unwrap_or(&empty);
                    timeline_item(row, message, &input)
                })
                .collect::<Vec<_>>();
            Ok::<_, String>((items, page, runs, count, pending))
        })
        .await
        .map_err(|_| "The thread could not be read.".to_owned())??;
        let first = input.get("afterPosition").is_none()
            && input.get("itemId").is_none()
            && input["beforePosition"]
                .as_i64()
                .is_none_or(|before| before >= page["totalItems"].as_i64().unwrap_or_default());
        let mut detail = self.summary(&shell, first);
        detail["activeRunId"] = shell["activeRunId"].clone();
        detail["runCount"] = count;
        detail["itemCount"] = page["totalItems"].clone();
        detail["pendingRequestCount"] = json!(pending);
        detail["archived"] = json!(!shell["archivedAt"].is_null());
        for field in [
            "titleRegeneration",
            "lastTitleRegeneration",
            "branch",
            "worktreePath",
        ] {
            detail[field] = shell[field].clone();
        }
        let newest_first =
            input.get("beforePosition").is_some() || input.get("afterPosition").is_none();
        let before = items.len();
        let mut size = detail.to_string().len()
            + json!(runs).to_string().len()
            + items
                .iter()
                .map(|item| item.to_string().len() + 1)
                .sum::<usize>();
        while size > PAGE_BUDGET && items.len() > 1 {
            let index = if newest_first { 0 } else { items.len() - 1 };
            let removed = items.remove(index);
            size -= removed.to_string().len() + 1;
        }
        Ok(json!({
            "thread": ordered(detail, &[
                "threadId", "projectId", "title", "link", "createdBy", "creationSource",
                "status", "latestRunId", "activeRunId", "providerInstanceId", "model",
                "runtimeMode", "interactionMode", "linkedPullRequest", "pullRequests", "pullRequestCount",
                "openPullRequestCount", "titleRegeneration", "lastTitleRegeneration", "branch",
                "worktreePath", "parentThreadId", "relationshipToParent", "delegatedFrom", "runCount",
                "itemCount", "pendingRequestCount", "archived", "settled", "settledAt", "snoozed",
                "snoozedUntil", "pinned", "blockedOnThreadWait", "pendingBackgroundTasks", "createdAt", "updatedAt",
            ]),
            "recentRuns": runs,
            "items": items,
            "nextPosition": items.last().map_or(&Value::Null, |item| &item["position"]),
            "hasMore": page["hasMore"] == true || !newest_first && items.len() < before,
            "earlierPosition": if page["hasEarlier"] == true || newest_first && items.len() < before {
                items.first().map_or(&Value::Null, |item| &item["position"])
            } else { &Value::Null },
        }))
    }
}

fn timeline_item(row: &Value, message: &Value, input: &Value) -> Value {
    let item = &row["item"];
    let body = item_text(item).map(|body| without_webhook_token(&body));
    let start = if input["itemId"].is_string() {
        offset(input, "textOffset", 0)
    } else {
        0
    };
    let max = offset(input, "maxCharsPerItem", 500).min(20_000);
    let mut end = start;
    let mut truncated = false;
    let excerpt = body.as_ref().map(|body| {
        let mut cursor = 0;
        let mut excerpt = String::new();
        for character in body.chars() {
            let next = cursor + character.len_utf16();
            if cursor >= start {
                if next > start.saturating_add(max) && !excerpt.is_empty() {
                    truncated = true;
                    break;
                }
                excerpt.push(character);
                end = next;
            }
            cursor = next;
        }
        excerpt
    });
    let mut result = json!({
        "position": row["position"], "visibility": row["visibility"],
        "sourceThreadId": row["sourceThreadId"], "itemId": row["sourceItemId"],
        "runId": item["runId"], "messageId": item["messageId"], "createdBy": message["createdBy"],
        "creationSource": message["creationSource"], "type": item["type"], "status": item["status"],
        "title": item["title"], "text": excerpt, "textTruncated": truncated,
        "nextTextOffset": truncated.then_some(end), "updatedAt": item["updatedAt"],
    });
    if let Some(sender) = message.get("senderThreadId") {
        result["senderThreadId"] = sender.clone();
    }
    if item["type"] == "subagent" {
        result["subagentId"] = item["subagentId"].clone();
    }
    ordered(
        result,
        &[
            "position",
            "visibility",
            "sourceThreadId",
            "itemId",
            "subagentId",
            "runId",
            "messageId",
            "createdBy",
            "creationSource",
            "senderThreadId",
            "type",
            "status",
            "title",
            "text",
            "textTruncated",
            "nextTextOffset",
            "updatedAt",
        ],
    )
}

fn item_text(item: &Value) -> Option<String> {
    let fields = |names: &[&str]| {
        names
            .iter()
            .filter_map(|name| item[*name].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    Some(match text(item, "type") {
        "user_message" | "assistant_message" | "reasoning" => item["text"].as_str()?.to_owned(),
        "proposed_plan" => item["markdown"].as_str()?.to_owned(),
        "notification" => fields(&["summary", "detail"]),
        "compaction" => item["summary"].as_str()?.to_owned(),
        "approval_request" => [
            item["prompt"].as_str().or(item["requestKind"].as_str()),
            item["reason"].as_str(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n"),
        "command_execution" => format!("$ {}", fields(&["input", "output"])),
        "system_notice" | "run_interrupt_request" | "run_interrupt_result" => {
            item["message"].as_str()?.to_owned()
        }
        "error" => item["failure"]["message"].as_str()?.to_owned(),
        "checkpoint" => json_text(&item["files"]),
        "todo_list" => item["explanation"]
            .as_str()
            .map(str::to_owned)
            .into_iter()
            .chain(
                item["steps"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|step| format!("[{}] {}", text(step, "status"), text(step, "text"))),
            )
            .collect::<Vec<_>>()
            .join("\n"),
        "file_search" => {
            json_text(&json!({"pattern": item["pattern"], "results": item["results"]}))
        }
        "web_search" => {
            json_text(&json!({"patterns": item["patterns"], "results": item["results"]}))
        }
        "user_input_request" => {
            if let Some(answer) = item.get("questionAnswer") {
                let mut payload = json!({"answers": answer["answers"]});
                let mut attachments = serde_json::Map::new();
                for (question, files) in answer["attachmentsByQuestionId"]
                    .as_object()
                    .into_iter()
                    .flatten()
                {
                    let sanitized = files
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|file| {
                            json!({"type": file["type"], "id": file["id"], "name": file["name"],
                            "mimeType": file["mimeType"], "sizeBytes": file["sizeBytes"]})
                        })
                        .collect::<Vec<_>>();
                    if !sanitized.is_empty() {
                        attachments.insert(question.clone(), json!(sanitized));
                    }
                }
                if !attachments.is_empty() {
                    payload["attachmentsByQuestionId"] = json!(attachments);
                }
                payload["questions"] = item["questions"].clone();
                json_text(&payload)
            } else {
                json_text(&item["questions"])
            }
        }
        "handoff" => item["summary"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| {
                format!(
                    "{} handoff to {}",
                    text(item, "strategy"),
                    text(item, "toProviderInstanceId")
                )
            }),
        "thread_created" => format!(
            "Created thread {} with {} ({}).",
            text(item, "targetThreadId"),
            text(item, "targetProviderInstanceId"),
            text(item, "targetModel")
        ),
        "secret_request" => format!(
            "Asked the user for {}: {}.",
            text(item, "label"),
            text(item, "secretStatus")
        ),
        "feedback_request" => format!(
            "Asked the user to approve a {} report about {} for the tern team: {}.",
            text(&item["preview"], "kind"),
            text(&item["preview"], "subject"),
            text(item, "feedbackStatus")
        ),
        "link_request" => {
            if item["linkStatus"] == "linked" {
                format!(
                    "Linked {} ({}).",
                    item["linkedLabel"]
                        .as_str()
                        .or(item["url"].as_str())
                        .unwrap_or("an environment"),
                    text(item, "linkedAccess")
                )
            } else {
                format!(
                    "Asked the user to link {}: {}.",
                    item["url"].as_str().unwrap_or("an environment"),
                    text(item, "linkStatus")
                )
            }
        }
        "file_change" => {
            let mut lines = vec![text(item, "fileName").to_owned()];
            if item["additions"].is_number() || item["deletions"].is_number() {
                lines.push(format!(
                    "+{} -{}",
                    item["additions"].as_u64().unwrap_or(0),
                    item["deletions"].as_u64().unwrap_or(0)
                ));
            }
            if let Some(diff) = item["diffStr"].as_str().or(item["newStr"].as_str()) {
                lines.push(diff.to_owned());
            }
            lines.join("\n")
        }
        "subagent" => item["result"]
            .as_str()
            .or(item["progress"].as_str())
            .or(item["prompt"].as_str())?
            .to_owned(),
        "fork" => format!("Forked to thread {}.", text(item, "targetThreadId")),
        "dynamic_tool" => {
            let mut fields = serde_json::Map::new();
            for field in ["toolName", "input", "output"] {
                if let Some(value) = item.get(field) {
                    fields.insert(field.to_owned(), value.clone());
                }
            }
            if let Some(secret) = fields
                .get_mut("input")
                .and_then(|input| input.get_mut("schedule"))
                .and_then(|schedule| schedule.get_mut("signature"))
                .and_then(|signature| signature.get_mut("secret"))
                .filter(|secret| secret.is_string())
            {
                *secret = json!("[withheld]");
            }
            json_text(&Value::Object(fields))
        }
        _ => return None,
    })
}

fn json_text(value: &Value) -> String {
    #[expect(
        clippy::expect_used,
        reason = "JSON values have string keys and JSON numbers and the output is an in-memory string"
    )]
    serde_json::to_string_pretty(value).expect("JSON value")
}
