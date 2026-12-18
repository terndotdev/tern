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
//!
//! What it decides from the rows it reads is `tern_server_threads_model`'s `turns::ingest`.

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};
use tern_server_provider::failure::terminal_failure;
use tern_server_threads_model::turns::ingest::{
    self as decide, bound_file_change, domain, ends_turn, offered_child, steered,
    with_step_durations,
};

use super::batch::Batch;
use super::ids;
use super::schemas;
use super::write::Domain;
use crate::threads::thread::{self, iso};

pub use tern_server_threads_model::turns::ingest::Input;

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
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
            let offered = offered_child(event);
            let id = offered
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let existing = thread::read(transaction, &id)?;
            match decide::child_thread(input, event, offered, existing, &now) {
                Ok(written) => written.into_iter().collect(),
                Err(_) => {
                    tracing::warn!(thread = %id, "a child thread whose row Rust cannot rewrite");
                    return Ok(Vec::new());
                }
            }
        }
        // A provider changed an option of the thread's model, such as its reasoning effort.
        "thread_model_selection.updated" => {
            let thread_id = event["threadId"].as_str().unwrap_or_default();
            let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
                return Ok(Vec::new());
            };
            decide::model_options(input, event, thread, &now)
                .into_iter()
                .collect()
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
            let mut events = if ends_turn(&turn["status"]) {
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
            let Some(item) = stored
                .and_then(|stored| serde_json::from_str::<Map<String, Value>>(&stored).ok())
                .and_then(|item| steered(item, &event["status"], &now))
            else {
                return Ok(Vec::new());
            };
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
            let Some(child_id) = decide::subagent_model_child(event) else {
                return Ok(Vec::new());
            };
            let Some(Ok(thread)) = thread::read(transaction, child_id)? else {
                return Ok(Vec::new());
            };
            Ok(decide::subagent_model(input, event, child_id, thread, &now)
                .into_iter()
                .collect())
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
    let requests = decide::unanswered(
        transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
                 WHERE thread_id = ?1 AND provider_turn_id = ?2 AND kind = 'user_input' \
                   AND status = 'pending'",
            )?
            .query_map([thread_id, provider_turn_id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(decode)
            .collect(),
    );
    if requests.is_empty() {
        return Ok(Vec::new());
    }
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
        .collect();
    Ok(decide::dismissed(
        input, event, thread_id, requests, nodes, items, now,
    ))
}

/// `makeProviderFailureTurnItem`: the error item a failed turn's terminal leaves
/// (`turns::ingest::failure_item`).
pub(super) fn failure_item(
    thread_id: &str,
    run_id: &str,
    node_id: &str,
    event: &Value,
    now: &str,
) -> Map<String, Value> {
    decide::failure_item(
        (thread_id, run_id, node_id),
        event,
        terminal_failure(&event["failure"]).into_owned(),
        ids::provider_item,
        now,
    )
}
