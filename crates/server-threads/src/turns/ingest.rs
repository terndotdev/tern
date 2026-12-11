//! `ProviderEventIngestor.normalize`: the domain events an adapter event becomes.
//!
//! An event names its thread, run and node from the entity it carries, falling back to the run
//! being ingested (`??` in upstream, so a `null` falls back too). Its driver is the adapter's,
//! its time the moment it is normalized. Payloads arrive from the bridge encoded in schema order;
//! upstream decodes them, which adds a provider thread's and a provider session's defaults
//! (`schemas`).
//!
//! Runtime requests are stored as they change, and a turn that ends cancels the questions it
//! asked that nobody answered (`dismissNativeUserInputs`).
//!
//! A provider-native subagent arrives as its child thread (`app_thread.created`), its record
//! (`subagent.updated`) and the model its thread runs on (`thread_model_selection.updated`), with
//! the follow-ups upstream writes after them (`follow_up`).
//!
//! What own mode does not ingest yet: rewinds (`retainedNativeTurnIds`) and the image bytes
//! upstream strips from dynamic tool output. Each is logged and dropped.

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};
use tern_server_provider::failure::terminal_failure;

use super::batch::Batch;
use super::ids;
use super::schemas;
use super::selection::selections_equal;
use super::write::Domain;
use crate::threads::thread::{self, iso};

/// The run an adapter event is ingested for (`ProviderEventIngestInput`).
pub struct Input<'a> {
    pub thread_id: &'a str,
    /// The run and its root node; `None` for what a session reports outside any turn.
    pub run_id: Option<&'a str>,
    pub node_id: Option<&'a str>,
    pub provider_instance_id: &'a str,
}

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// `a ?? b` for an id: a missing or `null` value falls back.
fn or(value: &Value, fallback: &str) -> String {
    value.as_str().unwrap_or(fallback).to_owned()
}

/// `a ?? b` for an id the event may leave out.
fn or_none(value: &Value, fallback: Option<&str>) -> Option<String> {
    value.as_str().or(fallback).map(str::to_owned)
}

/// The ids a domain event takes from its entity: its thread, run and node.
type Names<'a> = (&'a Value, &'a Value, &'a Value);

/// `makeDomainEvent`.
fn domain(
    input: &Input<'_>,
    event: &Value,
    kind: &'static str,
    payload: Map<String, Value>,
    (thread_id, run_id, node_id): Names<'_>,
    occurred_at: &str,
) -> Domain {
    Domain {
        kind,
        thread_id: or(thread_id, input.thread_id),
        run_id: or_none(run_id, input.run_id),
        node_id: or_none(node_id, input.node_id),
        driver: event["driver"].as_str().map(str::to_owned),
        provider_instance_id: Some(input.provider_instance_id.to_owned()),
        occurred_at: occurred_at.to_owned(),
        payload,
    }
}

/// `isNodeStored`: whether the node's stored payload is this one, read once per transaction.
fn node_stored(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    node: &Value,
) -> rusqlite::Result<bool> {
    let id = node["id"].as_str().unwrap_or_default().to_owned();
    let encoded = node.to_string();
    if let Some(cached) = batch.node_reads.get(&id) {
        return Ok(cached.as_deref() == Some(encoded.as_str()));
    }
    let stored: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_nodes WHERE node_id = ?1",
        )?
        .query_row([&id], |row| row.get(0))
        .optional()?;
    let matches = stored.as_deref() == Some(encoded.as_str());
    batch.node_reads.insert(id, stored);
    Ok(matches)
}

/// The adapter event's domain events, for an event own mode ingests.
pub fn normalize(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    input: &Input<'_>,
    event: &Value,
) -> rusqlite::Result<Vec<Domain>> {
    let now = iso(Timestamp::now().as_millisecond());
    let null = Value::Null;
    let kind = event["type"].as_str().unwrap_or_default();
    let events = match kind {
        // A provider's own child thread (a native subagent's), or a change to its title or model.
        "app_thread.created" => {
            let mut offered = object(&event["appThread"]);
            // `makeSubagentChildThread` sets `historyOrigin: undefined`, which the bridge's JSON
            // codec sends as `null` and upstream's own store leaves out.
            if offered.get("historyOrigin") == Some(&Value::Null) {
                offered.remove("historyOrigin");
            }
            let id = offered
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let existing = thread::read(transaction, &id)?;
            let (kind, payload) = match existing {
                None => (
                    "thread.created",
                    thread::Thread(offered.clone())
                        .encode()
                        .unwrap_or_else(|_| offered.clone()),
                ),
                Some(Ok(mut existing)) => {
                    if event["createOnly"] == true
                        || (existing.get("title") == offered.get("title")
                            && selections_equal(
                                existing.get("modelSelection").unwrap_or(&null),
                                offered.get("modelSelection").unwrap_or(&null),
                            ))
                    {
                        return Ok(Vec::new());
                    }
                    for key in ["title", "modelSelection"] {
                        existing.set(key, offered.get(key).cloned().unwrap_or(Value::Null));
                    }
                    existing.set("updatedAt", json!(now));
                    let Ok(encoded) = existing.encode() else {
                        return Ok(Vec::new());
                    };
                    ("thread.metadata-updated", encoded)
                }
                Some(Err(_)) => {
                    tracing::warn!(thread = %id, "a child thread whose row Rust cannot rewrite");
                    return Ok(Vec::new());
                }
            };
            vec![domain(
                input,
                event,
                kind,
                payload,
                (&json!(id), &null, &null),
                &now,
            )]
        }
        // A provider changed an option of the thread's model, such as its reasoning effort.
        "thread_model_selection.updated" => {
            let thread_id = event["threadId"].as_str().unwrap_or_default();
            let Some(Ok(mut thread)) = thread::read(transaction, thread_id)? else {
                return Ok(Vec::new());
            };
            let mut current = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
            if current["instanceId"] != event["instanceId"] {
                return Ok(Vec::new());
            }
            let Some(options) = current.get_mut("options").and_then(Value::as_array_mut) else {
                return Ok(Vec::new());
            };
            let changes = event["changes"].as_array().cloned().unwrap_or_default();
            let mut changed = false;
            for option in options.iter_mut() {
                if let Some(change) = changes.iter().find(|change| {
                    change["id"] == option["id"] && change["from"] == option["value"]
                }) {
                    changed = true;
                    option["value"] = change["to"].clone();
                }
            }
            if !changed {
                return Ok(Vec::new());
            }
            thread.set("modelSelection", current);
            thread.set("updatedAt", json!(now));
            let Ok(payload) = thread.encode() else {
                return Ok(Vec::new());
            };
            vec![domain(
                input,
                event,
                "thread.model-selection-updated",
                payload,
                (&json!(thread_id), &null, &null),
                &now,
            )]
        }
        "subagent.updated" => {
            let subagent = &event["subagent"];
            vec![domain(
                input,
                event,
                "subagent.updated",
                object(subagent),
                (&subagent["threadId"], &subagent["runId"], &subagent["id"]),
                &now,
            )]
        }
        "provider_session.updated" => vec![domain(
            input,
            event,
            "provider-session.updated",
            object(&event["providerSession"]),
            (&null, &null, &null),
            &now,
        )],
        "provider_thread.updated" => {
            if event.get("retainedNativeTurnIds").is_some() {
                tracing::warn!("own mode does not roll back rewound runs yet");
            }
            let thread = object(&event["providerThread"]);
            let payload = schemas::provider_thread(&thread).unwrap_or(thread);
            vec![domain(
                input,
                event,
                "provider-thread.updated",
                payload,
                (&event["providerThread"]["appThreadId"], &null, &null),
                &now,
            )]
        }
        "provider_turn.updated" => {
            let turn = &event["providerTurn"];
            let mut events = if matches!(
                turn["status"].as_str(),
                Some("completed" | "interrupted" | "failed" | "cancelled")
            ) {
                dismiss(
                    transaction,
                    input,
                    event,
                    turn["id"].as_str().unwrap_or_default(),
                    event["threadId"].as_str().unwrap_or(input.thread_id),
                    &now,
                )?
            } else {
                Vec::new()
            };
            events.push(domain(
                input,
                event,
                "provider-turn.updated",
                object(turn),
                (&event["threadId"], &null, &turn["nodeId"]),
                &now,
            ));
            events
        }
        "runtime_request.updated" => {
            let request = &event["runtimeRequest"];
            vec![domain(
                input,
                event,
                "runtime-request.updated",
                object(request),
                (&event["threadId"], &null, &request["nodeId"]),
                &now,
            )]
        }
        "node.updated" => {
            // Adapters send an unchanged node again with each text delta.
            if node_stored(transaction, batch, &event["node"])? {
                return Ok(Vec::new());
            }
            let node = &event["node"];
            vec![domain(
                input,
                event,
                "node.updated",
                object(node),
                (&node["threadId"], &node["runId"], &node["id"]),
                &now,
            )]
        }
        "message.updated" => {
            let message = &event["message"];
            vec![domain(
                input,
                event,
                "message.updated",
                object(message),
                (&message["threadId"], &message["runId"], &message["nodeId"]),
                &now,
            )]
        }
        "turn_item.updated" => {
            let item = &event["turnItem"];
            vec![domain(
                input,
                event,
                "turn-item.updated",
                bound_file_change(object(item)),
                (&item["threadId"], &item["runId"], &item["nodeId"]),
                &now,
            )]
        }
        "plan.updated" => {
            let plan = &event["plan"];
            let mut payload = object(plan);
            if plan["kind"] == "todo_list" {
                let previous: Option<String> = transaction
                    .prepare_cached(
                        "SELECT payload_json FROM orchestration_v2_projection_plans \
                         WHERE thread_id = ?1 AND plan_id = ?2",
                    )?
                    .query_row(
                        [
                            plan["threadId"].as_str().unwrap_or_default(),
                            plan["id"].as_str().unwrap_or_default(),
                        ],
                        |row| row.get(0),
                    )
                    .optional()?;
                let previous = previous
                    .and_then(|stored| serde_json::from_str::<Value>(&stored).ok())
                    .filter(|stored| stored["kind"] == "todo_list");
                payload = with_step_durations(payload, previous.as_ref(), &now);
            }
            vec![domain(
                input,
                event,
                "plan.updated",
                payload,
                (&plan["threadId"], &plan["runId"], &plan["nodeId"]),
                &now,
            )]
        }
        "turn.terminal" => {
            let mut events = dismiss(
                transaction,
                input,
                event,
                event["providerTurnId"].as_str().unwrap_or_default(),
                input.thread_id,
                &now,
            )?;
            // A turn that did not start has its failure written when the run settles.
            if event["status"] != "failed" || event["failureItemPersisted"] == false {
                return Ok(events);
            }
            let item = failure_item(
                input.thread_id,
                input.run_id.unwrap_or_default(),
                input.node_id.unwrap_or_default(),
                event,
                &now,
            );
            events.push(domain(
                input,
                event,
                "turn-item.updated",
                item,
                (&null, &null, &null),
                &now,
            ));
            events
        }
        // A steer the provider took into its running turn: its message is pending until the
        // provider reads it, then completed.
        "steer.updated" => {
            let thread_id = event["threadId"].as_str().unwrap_or(input.thread_id);
            let item_id = ids::message_item(event["messageId"].as_str().unwrap_or_default());
            let stored: Option<String> = transaction
                .prepare_cached(
                    "SELECT payload_json FROM orchestration_v2_projection_turn_items \
                     WHERE thread_id = ?1 AND turn_item_id = ?2",
                )?
                .query_row([thread_id, item_id.as_str()], |row| row.get(0))
                .optional()?;
            let Some(mut item) =
                stored.and_then(|stored| serde_json::from_str::<Map<String, Value>>(&stored).ok())
            else {
                return Ok(Vec::new());
            };
            let status = &event["status"];
            let current = item.get("status").cloned().unwrap_or(Value::Null);
            if item.get("type") != Some(&json!("user_message"))
                || &current == status
                || (current != "pending" && current != "completed")
            {
                return Ok(Vec::new());
            }
            let completed_at = if status == "pending" {
                Value::Null
            } else {
                json!(now)
            };
            item.insert("status".into(), status.clone());
            item.insert("completedAt".into(), completed_at);
            item.insert("updatedAt".into(), json!(now));
            let names = (
                item["threadId"].clone(),
                item["runId"].clone(),
                item["nodeId"].clone(),
            );
            vec![domain(
                input,
                event,
                "turn-item.updated",
                item,
                (&names.0, &names.1, &names.2),
                &now,
            )]
        }
        "background_work.updated"
        | "background_work.lost"
        | "command_output.delta"
        | "prompt_suggestion.updated" => Vec::new(),
        other => {
            tracing::warn!(
                event = other,
                "own mode does not ingest this provider event yet"
            );
            Vec::new()
        }
    };
    Ok(events)
}

/// What `ingestNormalized` writes after an event's own domain events were stored, in a write of
/// its own: a new child thread's branch read again from its worktree, and the model a native
/// subagent turned out to run on, on its thread (`syncSubagentThreadModel`).
pub fn follow_up(
    transaction: &Transaction<'_>,
    input: &Input<'_>,
    event: &Value,
    stored: &[Domain],
) -> rusqlite::Result<Vec<Domain>> {
    let now = iso(Timestamp::now().as_millisecond());
    let null = Value::Null;
    match event["type"].as_str() {
        Some("app_thread.created") => {
            let Some(created) = stored.iter().find(|stored| stored.kind == "thread.created") else {
                return Ok(Vec::new());
            };
            let child = &created.payload;
            let (Some(worktree), Some(branch)) = (
                child.get("worktreePath").and_then(Value::as_str),
                child.get("branch").and_then(Value::as_str),
            ) else {
                return Ok(Vec::new());
            };
            // Git renames before scanning committed threads; if that scan missed this creation,
            // HEAD already has the new name.
            let Some(head) = head_branch(worktree) else {
                return Ok(Vec::new());
            };
            if head == branch {
                return Ok(Vec::new());
            }
            let mut payload = child.clone();
            payload.insert("branch".into(), json!(head));
            payload.insert("updatedAt".into(), json!(now));
            Ok(vec![domain(
                input,
                event,
                "thread.metadata-updated",
                payload,
                (&json!(created.thread_id), &null, &null),
                &now,
            )])
        }
        Some("subagent.updated") => {
            let subagent = &event["subagent"];
            let model = &subagent["model"];
            let reported = subagent.get("modelSelection");
            let Some(child_id) = subagent["childThreadId"].as_str() else {
                return Ok(Vec::new());
            };
            if subagent["origin"] != "provider_native" || (model.is_null() && reported.is_none()) {
                return Ok(Vec::new());
            }
            let Some(Ok(mut thread)) = thread::read(transaction, child_id)? else {
                return Ok(Vec::new());
            };
            let current = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
            let selection = match reported {
                Some(reported) => reported.clone(),
                None if model.is_null() || *model == current["model"] => current.clone(),
                None => json!({ "instanceId": current["instanceId"], "model": model }),
            };
            if selections_equal(&current, &selection) {
                return Ok(Vec::new());
            }
            thread.set("modelSelection", selection);
            thread.set("updatedAt", json!(now));
            let Ok(payload) = thread.encode() else {
                return Ok(Vec::new());
            };
            Ok(vec![domain(
                input,
                event,
                "thread.model-selection-updated",
                payload,
                (&json!(child_id), &null, &null),
                &now,
            )])
        }
        _ => Ok(Vec::new()),
    }
}

/// `GitVcsDriver.resolveBranchName(worktree, "HEAD")`: the branch HEAD is on, if any.
fn head_branch(worktree: &str) -> Option<String> {
    let out = crate::vcs::git::Call::new(
        "GitVcsDriver.resolveBranchName.resolveRef",
        worktree,
        &[
            "rev-parse",
            "--symbolic-full-name",
            "--verify",
            "--end-of-options",
            "HEAD",
        ],
    )
    .run()
    .ok()?;
    if out.exit_code != 0 {
        return None;
    }
    out.stdout
        .trim()
        .strip_prefix("refs/heads/")
        .map(str::to_owned)
}

/// `dismissNativeUserInputs`: when a turn ends, the questions it asked that nobody can answer any
/// more (pending, asked in the turn, not answered as a message) are cancelled with their nodes
/// and items, but for those the provider kept (`retainedRuntimeRequestIds`).
fn dismiss(
    transaction: &Transaction<'_>,
    input: &Input<'_>,
    event: &Value,
    provider_turn_id: &str,
    thread_id: &str,
    now: &str,
) -> rusqlite::Result<Vec<Domain>> {
    let decode = |stored: String| serde_json::from_str::<Map<String, Value>>(&stored).ok();
    let requests: Vec<Map<String, Value>> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
             WHERE thread_id = ?1 AND provider_turn_id = ?2 AND kind = 'user_input' \
               AND status = 'pending'",
        )?
        .query_map([thread_id, provider_turn_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(decode)
        .filter(|request| request["responseCapability"]["type"] != "message")
        .collect();
    if requests.is_empty() {
        return Ok(Vec::new());
    }
    let kept: Vec<&str> = event["retainedRuntimeRequestIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let request_ids: Vec<&str> = requests
        .iter()
        .filter_map(|request| request["id"].as_str())
        .collect();
    let node_ids = Value::from(
        requests
            .iter()
            .filter_map(|request| request["nodeId"].as_str())
            .collect::<Vec<_>>(),
    )
    .to_string();
    let nodes: Vec<Map<String, Value>> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_nodes \
             WHERE thread_id = ?1 AND node_id IN (SELECT value FROM json_each(?2))",
        )?
        .query_map([thread_id, node_ids.as_str()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(decode)
        .collect();
    let items: Vec<Map<String, Value>> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND provider_turn_id = ?2 AND type = 'user_input_request'",
        )?
        .query_map([thread_id, provider_turn_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(decode)
        .filter(|item| {
            item["requestId"]
                .as_str()
                .is_some_and(|id| request_ids.contains(&id))
        })
        .collect();
    let thread = json!(thread_id);
    let null = Value::Null;
    let mut events = Vec::new();
    for request in requests {
        if request["id"].as_str().is_some_and(|id| kept.contains(&id)) {
            continue;
        }
        let mut cancelled = request.clone();
        cancelled.insert("status".into(), json!("cancelled"));
        cancelled.insert("resolvedAt".into(), json!(now));
        events.push(domain(
            input,
            event,
            "runtime-request.updated",
            cancelled,
            (&thread, &null, &request["nodeId"]),
            now,
        ));
    }
    for node in nodes {
        if node["runtimeRequestId"]
            .as_str()
            .is_some_and(|id| kept.contains(&id))
        {
            continue;
        }
        let mut cancelled = node.clone();
        cancelled.insert("status".into(), json!("cancelled"));
        cancelled.insert("completedAt".into(), json!(now));
        events.push(domain(
            input,
            event,
            "node.updated",
            cancelled,
            (&thread, &node["runId"], &node["id"]),
            now,
        ));
    }
    for item in items {
        if item["requestId"]
            .as_str()
            .is_some_and(|id| kept.contains(&id))
        {
            continue;
        }
        let mut cancelled = item.clone();
        cancelled.insert("status".into(), json!("cancelled"));
        cancelled.insert("completedAt".into(), json!(now));
        cancelled.insert("updatedAt".into(), json!(now));
        events.push(domain(
            input,
            event,
            "turn-item.updated",
            cancelled,
            (&thread, &item["runId"], &item["nodeId"]),
            now,
        ));
    }
    Ok(events)
}

const MAX_DETAIL_STRING_BYTES: usize = 32_768;
const TRUNCATION_MARKER: &str = "\n… output truncated for transport";

/// `truncateDetail`: text over 32 KiB, cut to fit with the marker. The prefix is the first
/// `budget` UTF-16 units, then the first `budget` bytes of that, losing a character cut in two.
fn truncate_detail(value: &str) -> Option<String> {
    if value.len() <= MAX_DETAIL_STRING_BYTES {
        return None;
    }
    let budget = MAX_DETAIL_STRING_BYTES - TRUNCATION_MARKER.len();
    let mut units = 0;
    let mut end = 0;
    for (index, character) in value.char_indices() {
        units += character.len_utf16();
        if units > budget || index + character.len_utf8() > budget {
            break;
        }
        end = index + character.len_utf8();
    }
    let prefix = value[..end]
        .strip_suffix('\u{FFFD}')
        .unwrap_or(&value[..end]);
    Some(format!("{prefix}{TRUNCATION_MARKER}"))
}

/// `boundFileChangeForStorage`.
fn bound_file_change(mut item: Map<String, Value>) -> Map<String, Value> {
    if item.get("type").and_then(Value::as_str) != Some("file_change") {
        return item;
    }
    for key in ["diffStr", "oldStr", "newStr"] {
        if let Some(bounded) = item
            .get(key)
            .and_then(Value::as_str)
            .and_then(truncate_detail)
        {
            item.insert(key.into(), json!(bounded));
        }
    }
    item
}

fn millis(at: &str) -> Option<i64> {
    at.parse::<Timestamp>().ok().map(Timestamp::as_millisecond)
}

/// `withPlanStepDurations`: how long each step of a to-do list took. A step keeps its timing
/// only while its id and text are unchanged.
fn with_step_durations(
    mut plan: Map<String, Value>,
    previous: Option<&Value>,
    occurred_at: &str,
) -> Map<String, Value> {
    let occurred_ms = millis(occurred_at).unwrap_or_default();
    let previous_steps: Vec<&Value> = previous
        .and_then(|previous| previous["steps"].as_array())
        .map(|steps| steps.iter().collect())
        .unwrap_or_default();
    let prior_of = |step: &Value| -> Option<&Value> {
        previous_steps
            .iter()
            .find(|prior| prior["id"] == step["id"])
            .copied()
            .filter(|prior| prior["text"] == step["text"])
    };
    let steps: Vec<Value> = plan
        .get("steps")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let has_new_completion = steps.iter().any(|step| {
        step["status"] == "completed"
            && prior_of(step).is_none_or(|prior| prior["status"] != "completed")
    });
    let mut fallback_consumed = false;
    let mut out = Vec::with_capacity(steps.len());
    for step in &steps {
        let prior = prior_of(step);
        let mut next = schemas::ordered(&[
            ("id", step["id"].clone()),
            ("text", step["text"].clone()),
            ("status", step["status"].clone()),
        ]);
        let prior_status = prior.map(|prior| &prior["status"]);
        let prior_anchor = prior.and_then(|prior| prior["durationAnchorAt"].as_str());
        if step["status"] == "completed" {
            if prior_status.is_some_and(|status| status == "completed") {
                if let Some(duration) = prior.and_then(|prior| prior.get("durationMs")) {
                    next.insert("durationMs".into(), duration.clone());
                }
            } else {
                let anchor = if prior_status.is_some_and(|status| status == "running")
                    || !fallback_consumed
                {
                    prior_anchor
                } else {
                    Some(occurred_at)
                };
                fallback_consumed = true;
                let duration = match anchor {
                    None => 0,
                    Some(anchor) => {
                        millis(anchor).map_or(0, |anchor| (occurred_ms - anchor).max(0))
                    }
                };
                if duration > 0 {
                    next.insert("durationMs".into(), json!(duration));
                }
            }
        } else if step["status"] == "running" {
            let anchor = if prior_status.is_some_and(|status| status == "running") {
                prior_anchor.unwrap_or(occurred_at)
            } else {
                occurred_at
            };
            next.insert("durationAnchorAt".into(), json!(anchor));
        } else {
            let anchor =
                if has_new_completion || prior_status.is_none_or(|status| status != "pending") {
                    occurred_at
                } else {
                    prior_anchor.unwrap_or(occurred_at)
                };
            next.insert("durationAnchorAt".into(), json!(anchor));
        }
        out.push(Value::Object(next));
    }
    plan.insert("steps".into(), Value::Array(out));
    plan
}

/// `makeProviderFailureTurnItem`: the error item a failed turn's terminal leaves.
pub(super) fn failure_item(
    thread_id: &str,
    run_id: &str,
    node_id: &str,
    event: &Value,
    now: &str,
) -> Map<String, Value> {
    let failure = terminal_failure(&event["failure"]).into_owned();
    let driver = event["driver"].as_str().unwrap_or_default();
    let provider_turn = event["providerTurnId"].as_str().unwrap_or_default();
    let id = event["failureItemId"].as_str().map_or_else(
        || ids::provider_item(driver, &format!("terminal-failure:{provider_turn}")),
        str::to_owned,
    );
    let title = if failure["class"] == "usage_limit" {
        "Usage limit reached"
    } else {
        "Provider error"
    };
    let started = event["retryStartedAt"].as_str().unwrap_or(now);
    let mut item = schemas::ordered(&[
        ("id", json!(id)),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(node_id)),
        ("providerThreadId", event["providerThreadId"].clone()),
        ("providerTurnId", json!(provider_turn)),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", event["failureItemOrdinal"].clone()),
        ("status", json!("failed")),
        ("title", json!(title)),
        ("startedAt", json!(started)),
        ("completedAt", json!(now)),
        ("updatedAt", json!(now)),
        ("type", json!("error")),
        ("failure", failure),
    ]);
    if let Some(retry) = event.get("retry") {
        item.insert("retry".into(), retry.clone());
    }
    item
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(id: &str, status: &str) -> Value {
        json!({ "id": id, "text": id, "status": status })
    }

    #[test]
    fn a_completed_step_takes_the_time_since_it_started_running() {
        let plan =
            json!({ "kind": "todo_list", "steps": [step("a", "running"), step("b", "pending")] });
        let first = with_step_durations(
            plan.as_object().unwrap().clone(),
            None,
            "2026-12-02T00:00:00.000Z",
        );
        assert_eq!(
            first["steps"][0]["durationAnchorAt"],
            "2026-12-02T00:00:00.000Z"
        );
        let done =
            json!({ "kind": "todo_list", "steps": [step("a", "completed"), step("b", "running")] });
        let second = with_step_durations(
            done.as_object().unwrap().clone(),
            Some(&Value::Object(first)),
            "2026-12-02T00:00:02.500Z",
        );
        assert_eq!(second["steps"][0]["durationMs"], 2500);
        // `b` starts running now.
        assert_eq!(
            second["steps"][1]["durationAnchorAt"],
            "2026-12-02T00:00:02.500Z"
        );
    }

    #[test]
    fn a_long_diff_is_cut_to_the_wire_limit() {
        let text = "가".repeat(20_000);
        let cut = truncate_detail(&text).unwrap();
        assert!(cut.len() <= MAX_DETAIL_STRING_BYTES);
        assert!(cut.ends_with(TRUNCATION_MARKER));
        assert!(truncate_detail("short").is_none());
    }
}
