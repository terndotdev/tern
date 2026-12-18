//! `delegated_task.request` in own mode: a task an agent hands to a child agent through the
//! `delegate_task` tool (`docs/server-orchestration.md`, "Agent tools in own mode").
//!
//! Ported from `dispatchDelegatedTaskRequest` in `Orchestrator.ts` and
//! `makeSubagentChildThread` and `subagentThreadTitle` in `subagentProjection.ts`. One command
//! writes the child thread, the parent's `subagent` node, the task (`subagent.updated`, origin
//! `app_owned`), the parent's subagent turn item, the child's first message (as any
//! `message.dispatch` decides it, so its run starts at once or waits for a worktree) and the
//! consumed `subagent_spawn` context transfer, under one receipt. A retry with the same command
//! id answers from that receipt.
//!
//! What follows the request lives beside it: the task's result once its child is done and the
//! wake that delivers it to the parent (`completion`, `follow`), and the commands the tools send
//! about a task (`commands`: acknowledging or disposing a delivery, the wake policy, the marker
//! a cancel commits). Intake records follow-up tasks with the message (`followup`).

use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::decide::{Event, Plan, Refusal};
use super::thread::{self, Thread, iso};
use super::{Threads, Undefined, commit, control, effects, insert_receipt, read_receipt, records};
use crate::turns::{ids, intake};

mod cancel;
pub use cancel::{Cancellation, DelegationFailure, stable_command_id};
pub(crate) mod commands;
pub(crate) mod completion;
mod follow;
pub(crate) mod followup;

type Record = Map<String, Value>;

/// The command type the receipt records.
const COMMAND_TYPE: &str = "delegated_task.request";

/// `delegated_task.request`, as the delegation tool sends it.
#[derive(Debug, Clone)]
struct Request {
    command_id: String,
    parent_thread_id: String,
    parent_run_id: String,
    parent_node_id: String,
    task: String,
    title: Option<String>,
    model_selection: Value,
    runtime_mode: String,
    interaction_mode: String,
    workspace_strategy: Option<Value>,
    completion_wake: Option<String>,
    created_by: String,
    creation_source: String,
}

impl Request {
    fn decode(input: &Value) -> Option<Self> {
        let text = |key: &str| {
            input[key]
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let model_selection = input
            .get("modelSelection")
            .filter(|model| model["instanceId"].is_string() && model["model"].is_string())?;
        Some(Self {
            command_id: text("commandId")?,
            parent_thread_id: text("parentThreadId")?,
            parent_run_id: text("parentRunId")?,
            parent_node_id: text("parentNodeId")?,
            task: text("task")?,
            title: text("title"),
            model_selection: model_selection.clone(),
            runtime_mode: text("runtimeMode")?,
            interaction_mode: text("interactionMode")?,
            workspace_strategy: input
                .get("workspaceStrategy")
                .filter(|strategy| strategy.is_object())
                .cloned(),
            completion_wake: text("completionWake"),
            created_by: text("createdBy").unwrap_or_else(|| "agent".to_owned()),
            creation_source: text("creationSource").unwrap_or_else(|| "mcp".to_owned()),
        })
    }

    fn instance_id(&self) -> &str {
        self.model_selection["instanceId"]
            .as_str()
            .unwrap_or_default()
    }
}

/// A delegation the command wrote, or the one its receipt recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delegated {
    pub task_id: String,
    pub child_thread_id: String,
    pub replayed: bool,
}

/// Why a delegation was not written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegationError {
    /// `ThreadManagementProviderInstanceDisabledError`: the instance is off for the project.
    Disabled(String),
    /// The caller lost ownership or no longer has the requested modes.
    Denied(&'static str, String),
    /// The command was refused, with why.
    Refused(String),
}

/// `resolveProjectProviderInstanceEnabled`: whether `instance_id` is on for the project.
pub fn instance_enabled(settings: &Value, project_id: &str, instance_id: &str) -> bool {
    tern_server_store::settings::project_provider_instance_enabled(
        settings,
        Some(project_id),
        instance_id,
    )
}

/// `subagentThreadTitle`: the title, else the task's text, at most 72 UTF-16 units, else a
/// placeholder numbered among the parent's subagents.
pub fn subagent_thread_title(
    parent_title: &str,
    title: Option<&str>,
    prompt: &str,
    ordinal: i64,
) -> String {
    let detail = title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .or_else(|| Some(prompt.trim()).filter(|prompt| !prompt.is_empty()));
    let Some(detail) = detail else {
        return format!("{parent_title} subagent {ordinal}");
    };
    let units: Vec<u16> = detail.encode_utf16().collect();
    if units.len() <= 72 {
        return detail.to_owned();
    }
    let mut end = 69;
    // Never split a surrogate pair.
    if (0xd800..=0xdbff).contains(&units[end - 1]) && (0xdc00..=0xdfff).contains(&units[end]) {
        end -= 1;
    }
    format!("{}...", String::from_utf16_lossy(&units[..end]))
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn record(
    transaction: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Option<Record>> {
    let stored: Option<String> = transaction
        .prepare_cached(sql)?
        .query_row(params, |row| row.get(0))
        .optional()?;
    Ok(stored.and_then(|stored| serde_json::from_str(&stored).ok()))
}

/// `backgroundSubagentOutlivesRun`: a native background subagent of the run's provider keeps
/// working, and delegating, after the thread's latest run settled.
fn background_outlives(
    transaction: &Transaction<'_>,
    thread: &Thread,
    runs: &[Record],
    run: &Record,
) -> rusqlite::Result<bool> {
    let latest = runs
        .iter()
        .filter(|run| text(run, "status") != Some("queued"))
        .max_by_key(|run| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0));
    if thread.archived()
        || runs.iter().any(control::is_active)
        || latest.and_then(|latest| text(latest, "id")) != text(run, "id")
    {
        return Ok(false);
    }
    let instance = text(run, "providerInstanceId").unwrap_or_default();
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_threads AS provider, \
               json_each(provider.payload_json, '$.pendingBackgroundTasks') AS task \
               WHERE provider.thread_id = ?1 \
                 AND json_extract(task.value, '$.kind') = 'subagent' \
                 AND json_extract(provider.payload_json, '$.providerInstanceId') = ?2) \
             OR EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
               WHERE thread_id = ?1 AND type = 'subagent' AND status IN ('pending', 'running', 'waiting') \
                 AND json_extract(payload_json, '$.origin') <> 'app_owned' \
                 AND json_extract(payload_json, '$.providerInstanceId') = ?2)",
        )?
        .query_row([thread.id(), instance], |row| row.get(0))
}

/// The run a thread's agent delegates from: its latest active run, or the latest run while a
/// native background subagent outlives it.
fn parent_run(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<Option<Record>> {
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(None);
    };
    let runs = control::runs(transaction, thread_id)?;
    if let Some(active) = runs.iter().rev().find(|run| control::is_active(run)) {
        return Ok(Some(active.clone()));
    }
    let latest = runs
        .iter()
        .filter(|run| text(run, "status") != Some("queued"))
        .max_by_key(|run| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0));
    match latest {
        Some(run) if background_outlives(transaction, &thread, &runs, run)? => {
            Ok(Some(run.clone()))
        }
        _ => Ok(None),
    }
}

/// `OrchestrationV2ContextSourcePoint` encodes its fields in the schema's order.
fn source_point_order(point: Map<String, Value>) -> Map<String, Value> {
    [
        "threadId",
        "runId",
        "checkpointId",
        "turnItemId",
        "providerThreadRef",
        "providerTurnRef",
    ]
    .into_iter()
    .filter_map(|key| Some((key.to_owned(), point.get(key)?.clone())))
    .collect()
}

/// What the decision writes: the plan under the parent's receipt, and the child's effects,
/// which run on the child thread.
struct Decision {
    plan: Plan,
    child_effects: Vec<super::decide::Effect>,
    cancel_unsettled: Option<(&'static [&'static str], String)>,
    child_run: Record,
}

/// `dispatchDelegatedTaskRequest`.
fn decide(
    transaction: &Transaction<'_>,
    request: &Request,
    providers: &dyn intake::Providers,
    now: i64,
) -> rusqlite::Result<Result<Decision, Refusal>> {
    let parent_id = request.parent_thread_id.as_str();
    let parent = match thread::read(transaction, parent_id)? {
        None => return Ok(Err(Refusal::Missing)),
        Some(Err(_)) => {
            return Ok(Err(Refusal::NotApplied(
                "a thread whose stored payload Rust cannot write back exactly".to_owned(),
            )));
        }
        Some(Ok(thread)) => thread,
    };
    let runs = control::runs(transaction, parent_id)?;
    let not_active = || {
        Refusal::Dispatch(format!(
            "Parent run {} is not active.",
            request.parent_run_id
        ))
    };
    let Some(run) = runs
        .iter()
        .find(|run| text(run, "id") == Some(request.parent_run_id.as_str()))
    else {
        return Ok(Err(not_active()));
    };
    if !control::is_active(run) && !background_outlives(transaction, &parent, &runs, run)? {
        return Ok(Err(not_active()));
    }
    // `stopReachedRun`: Stop left its interrupt request on the run.
    let stopping = transaction
        .prepare_cached(
            "SELECT 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request'",
        )?
        .exists([parent_id, request.parent_run_id.as_str()])?;
    if stopping {
        return Ok(Err(Refusal::Dispatch(format!(
            "Parent run {} is stopping.",
            request.parent_run_id
        ))));
    }
    let node = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_nodes \
         WHERE thread_id = ?1 AND node_id = ?2",
        [parent_id, request.parent_node_id.as_str()],
    )?;
    let root_node = run.get("rootNodeId").filter(|id| !id.is_null()).cloned();
    if node.as_ref().and_then(|node| text(node, "runId")) != text(run, "id") || root_node.is_none()
    {
        return Ok(Err(Refusal::Dispatch(format!(
            "Parent node {} is not part of active run {}.",
            request.parent_node_id, request.parent_run_id
        ))));
    }
    let instance = request.instance_id().to_owned();
    let driver = match providers.driver(&instance) {
        Ok(driver) => driver,
        Err(cause) => return Ok(Err(Refusal::Dispatch(cause))),
    };

    let command_id = request.command_id.as_str();
    let task_id = ids::delegated_task_node(command_id);
    let child_id = ids::delegated_task_thread(command_id);
    let message_id = ids::delegated_task_message(command_id);
    let item_id = ids::delegated_task_item(command_id);
    let count: i64 = transaction
        .prepare_cached(
            "SELECT COUNT(*) FROM orchestration_v2_projection_subagents WHERE thread_id = ?1",
        )?
        .query_row([parent_id], |row| row.get(0))?;
    let title = subagent_thread_title(
        parent.text("title").unwrap_or_default(),
        request.title.as_deref(),
        &request.task,
        count + 1,
    );
    let at = iso(now);

    // `makeSubagentChildThread`: the parent's thread, less what stays with it.
    let mut child = parent.0.clone();
    child.shift_remove("delegatedFrom");
    child.shift_remove("historyOrigin");
    let root = parent
        .get("lineage")
        .map_or(json!(parent_id), |lineage| lineage["rootThreadId"].clone());
    for (key, value) in [
        ("createdBy", json!(request.created_by)),
        ("creationSource", json!(request.creation_source)),
        ("id", json!(child_id)),
        ("title", json!(title)),
        ("titleRegeneration", Value::Null),
        ("titleRenamed", json!(false)),
        ("linkedPullRequest", Value::Null),
        ("pullRequests", json!([])),
        ("providerInstanceId", json!(instance)),
        ("modelSelection", request.model_selection.clone()),
        ("activeProviderThreadId", Value::Null),
        (
            "lineage",
            json!({ "parentThreadId": parent_id, "relationshipToParent": "subagent", "rootThreadId": root }),
        ),
        ("forkedFrom", json!({ "type": "node", "nodeId": task_id })),
        ("createdAt", json!(at)),
        ("updatedAt", json!(at)),
        ("archivedAt", Value::Null),
        ("settledOverride", Value::Null),
        ("settledAt", Value::Null),
        ("snoozedUntil", Value::Null),
        ("snoozedAt", Value::Null),
        ("pinnedAt", Value::Null),
        ("pinOrderKey", Value::Null),
        ("autoSettleDisabledAt", Value::Null),
        ("guestShare", Value::Null),
        ("lastVisitedAt", Value::Null),
        ("deletedAt", Value::Null),
        ("runtimeMode", json!(request.runtime_mode)),
        ("interactionMode", json!(request.interaction_mode)),
    ] {
        child.insert(key.into(), value);
    }
    if request.workspace_strategy.is_some() {
        child.insert("branch".into(), Value::Null);
        child.insert("worktreePath".into(), Value::Null);
    }
    let Ok(child_payload) = Thread(child).encode() else {
        return Ok(Err(Refusal::NotApplied(
            "a thread Rust cannot write exactly".to_owned(),
        )));
    };

    let mut task = Map::new();
    for (key, value) in [
        ("id", json!(task_id)),
        ("threadId", json!(parent_id)),
        ("runId", json!(request.parent_run_id)),
        ("parentNodeId", json!(request.parent_node_id)),
        ("origin", json!("app_owned")),
        ("createdBy", json!(request.created_by)),
        ("driver", json!(driver)),
        ("providerInstanceId", json!(instance)),
        ("providerThreadId", Value::Null),
        ("childThreadId", json!(child_id)),
        ("nativeTaskRef", Value::Null),
        ("prompt", json!(request.task)),
        ("title", json!(request.title)),
        ("model", request.model_selection["model"].clone()),
        ("modelSelection", request.model_selection.clone()),
    ] {
        task.insert(key.into(), value);
    }
    if let Some(wake) = &request.completion_wake {
        task.insert("completionWake".into(), json!(wake));
    }
    for (key, value) in [
        ("status", json!("running")),
        ("result", Value::Null),
        ("startedAt", json!(at)),
        ("completedAt", Value::Null),
        ("updatedAt", json!(at)),
    ] {
        task.insert(key.into(), value);
    }
    let node = crate::turns::schemas::ordered(&[
        ("id", json!(task_id)),
        ("threadId", json!(parent_id)),
        ("runId", json!(request.parent_run_id)),
        ("parentNodeId", json!(request.parent_node_id)),
        ("rootNodeId", root_node.clone().unwrap_or_default()),
        ("kind", json!("subagent")),
        ("status", json!("running")),
        ("countsForRun", json!(false)),
        ("providerThreadId", Value::Null),
        ("providerTurnId", Value::Null),
        ("nativeItemRef", Value::Null),
        ("runtimeRequestId", Value::Null),
        ("checkpointScopeId", Value::Null),
        ("startedAt", json!(at)),
        ("completedAt", Value::Null),
    ]);
    let provider_turn = crate::turns::rollback::provider_turn_for_run(transaction, parent_id, run)?;
    // `getNextTurnItemOrdinal`; the write gives it its place in the run's range.
    let ordinal: i64 = transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1",
        )?
        .query_row([parent_id], |row| row.get(0))?;
    let item = crate::turns::schemas::ordered(&[
        ("id", json!(item_id)),
        ("threadId", json!(parent_id)),
        ("runId", json!(request.parent_run_id)),
        ("nodeId", json!(task_id)),
        (
            "providerThreadId",
            run.get("providerThreadId").cloned().unwrap_or_default(),
        ),
        (
            "providerTurnId",
            provider_turn
                .as_ref()
                .and_then(|turn| turn.get("id"))
                .cloned()
                .unwrap_or_default(),
        ),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", json!(ordinal)),
        ("status", json!("running")),
        ("title", json!(request.title.as_deref().unwrap_or(&title))),
        ("startedAt", json!(at)),
        ("completedAt", Value::Null),
        ("updatedAt", json!(at)),
        ("type", json!("subagent")),
        ("subagentId", json!(task_id)),
        ("origin", json!("app_owned")),
        ("driver", json!(driver)),
        ("providerInstanceId", json!(instance)),
        ("childThreadId", json!(child_id)),
        ("prompt", json!(request.task)),
        ("result", Value::Null),
    ]);
    let scoped = |kind: &'static str, thread_id: &str, payload: Record| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(request.parent_run_id.clone()),
        node_id: Some(task_id.clone()),
        driver: Some(driver.clone()),
        provider_instance_id: Some(instance.clone()),
        occurred_at: at.clone(),
        payload,
        ..Event::default()
    };
    let mut events = vec![
        Event {
            kind: "thread.created",
            thread_id: child_id.clone(),
            driver: Some(driver.clone()),
            provider_instance_id: Some(instance.clone()),
            occurred_at: at.clone(),
            thread: Some(child_payload.clone()),
            payload: child_payload.clone(),
            ..Event::default()
        },
        scoped("node.updated", parent_id, node),
        scoped("subagent.updated", parent_id, task),
        scoped("turn-item.updated", parent_id, item),
    ];

    // The child's first message, decided as any message against the thread the command creates,
    // which the savepoint holds only while it is decided.
    let mut dispatch = json!({
        "type": "message.dispatch",
        "createdBy": request.created_by,
        "creationSource": request.creation_source,
        "commandId": command_id,
        "threadId": child_id,
        "senderThreadId": parent_id,
        "messageId": message_id,
        "text": request.task,
        "attachments": [],
        "dispatchMode": { "type": "start_immediately" },
    });
    if let Some(strategy) = &request.workspace_strategy {
        dispatch["dispatchMode"] = json!({ "type": "defer_start", "workspaceStrategy": strategy });
    }
    let message = match dispatch.as_object().map(intake::decode_message) {
        Some(Ok(message)) => message,
        Some(Err(Some(what))) => return Ok(Err(Refusal::NotApplied(what))),
        _ => {
            return Ok(Err(Refusal::Dispatch(
                "The delegated task's first message does not match its schema.".to_owned(),
            )));
        }
    };
    transaction.execute_batch("SAVEPOINT delegation")?;
    let decided = thread::write(transaction, &child_payload).and_then(|()| {
        intake::message(transaction, &child_id, command_id, &message, providers, now)
    });
    transaction.execute_batch("ROLLBACK TO delegation; RELEASE delegation")?;
    let message_plan = match decided? {
        Ok(plan) => plan,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let Some(child_run) = message_plan
        .events
        .iter()
        .find(|event| event.kind == "run.created" && event.thread_id == child_id)
        .map(|event| event.payload.clone())
    else {
        return Ok(Err(Refusal::Dispatch(format!(
            "Delegated child thread {child_id} did not create a run."
        ))));
    };
    events.extend(message_plan.events);

    let mut source_point = match crate::turns::switch::source_point(transaction, parent_id, run)? {
        Value::Object(point) => point,
        _ => Map::new(),
    };
    source_point.insert("turnItemId".into(), json!(item_id));
    let source_point = source_point_order(source_point);
    let transfer = crate::turns::schemas::ordered(&[
        (
            "id",
            json!(ids::context_transfer(
                "subagent_spawn",
                parent_id,
                &child_id
            )),
        ),
        ("type", json!("subagent_spawn")),
        ("sourceThreadId", json!(parent_id)),
        ("targetThreadId", json!(child_id)),
        ("sourcePoint", Value::Object(source_point)),
        ("basePoint", Value::Null),
        (
            "sourceProviderInstanceId",
            run.get("providerInstanceId").cloned().unwrap_or_default(),
        ),
        ("targetProviderInstanceId", json!(instance)),
        ("targetRunId", child_run["id"].clone()),
        ("status", json!("consumed")),
        ("resolution", Value::Null),
        ("createdBy", json!(request.created_by)),
        ("error", Value::Null),
        ("createdAt", json!(at)),
        ("updatedAt", json!(at)),
        ("consumedAt", json!(at)),
    ]);
    events.push(Event {
        kind: "context-transfer.created",
        thread_id: child_id.clone(),
        run_id: text(&child_run, "id").map(str::to_owned),
        provider_instance_id: Some(instance.clone()),
        occurred_at: at.clone(),
        payload: transfer,
        ..Event::default()
    });
    Ok(Ok(Decision {
        plan: Plan {
            events,
            ..Plan::default()
        },
        child_effects: message_plan.effects,
        cancel_unsettled: message_plan.cancel_unsettled,
        child_run,
    }))
}

/// What a committed delegation leaves to do after its transaction.
struct Committed {
    delegated: Delegated,
    /// The child's run waiting on its worktree, with its project.
    preparing: Option<(String, String)>,
}

/// The command in the caller's transaction: replayed from its receipt, refused (with a rejected
/// receipt, as upstream records a refused dispatch), or written.
fn write(
    transaction: &Transaction<'_>,
    request: &Request,
    settings: &Value,
    providers: &dyn intake::Providers,
) -> rusqlite::Result<Result<(Committed, Undefined), DelegationError>> {
    let command_id = request.command_id.as_str();
    let parent_id = request.parent_thread_id.as_str();
    let delegated = |replayed| Delegated {
        task_id: ids::delegated_task_node(command_id),
        child_thread_id: ids::delegated_task_thread(command_id),
        replayed,
    };
    if let Some(receipt) = read_receipt(transaction, command_id)? {
        return Ok(if receipt.status == "accepted" {
            Ok((
                Committed {
                    delegated: delegated(true),
                    preparing: None,
                },
                Vec::new(),
            ))
        } else {
            Err(DelegationError::Refused(format!(
                "Command {command_id} was previously rejected: {}",
                receipt
                    .error
                    .unwrap_or_else(|| "Previously rejected.".to_owned())
            )))
        });
    }
    let project_id = match thread::read(transaction, parent_id)? {
        Some(Ok(parent)) => parent.text("projectId").unwrap_or_default().to_owned(),
        _ => {
            return Ok(Err(DelegationError::Refused(format!(
                "Thread {parent_id} was not found."
            ))));
        }
    };
    // The dispatch's own check: the instance must be on for the parent's project.
    if !instance_enabled(settings, &project_id, request.instance_id()) {
        return Ok(Err(DelegationError::Disabled(format!(
            "Provider instance \"{}\" is disabled for project {project_id}.",
            request.instance_id()
        ))));
    }
    let now = Timestamp::now().as_millisecond();
    let decision = match decide(transaction, request, providers, now)? {
        Ok(decision) => decision,
        Err(Refusal::NotApplied(what)) => {
            return Ok(Err(DelegationError::Refused(format!(
                "tern-server does not apply {what} yet."
            ))));
        }
        Err(refusal) => {
            let message = match refusal {
                Refusal::Dispatch(cause) => cause,
                Refusal::Failed { message, .. } | Refusal::Caused { message, .. } => message,
                _ => format!("No orchestration projection exists for thread {parent_id}."),
            };
            let sequence = records::latest_sequence(transaction, parent_id)?;
            insert_receipt(
                transaction,
                command_id,
                parent_id,
                COMMAND_TYPE,
                &iso(now),
                sequence,
                Some(&message),
            )?;
            return Ok(Err(DelegationError::Refused(message)));
        }
    };
    let child_id = ids::delegated_task_thread(command_id);
    let committed = commit(
        transaction,
        command_id,
        parent_id,
        COMMAND_TYPE,
        &decision.plan,
    )?;
    effects::enqueue(transaction, command_id, &child_id, &decision.child_effects)?;
    if let Some((types, reason)) = &decision.cancel_unsettled {
        effects::cancel_unsettled(transaction, &child_id, types, reason)?;
    }
    let preparing = (text(&decision.child_run, "status") == Some("preparing"))
        .then(|| text(&decision.child_run, "id").map(str::to_owned))
        .flatten()
        .map(|run| (run, project_id));
    Ok(Ok((
        Committed {
            delegated: delegated(false),
            preparing,
        },
        committed.undefined,
    )))
}

impl Threads {
    /// Whether a delegation with this command id was accepted already: a retry replays it.
    pub fn delegation_accepted(&self, command_id: &str) -> Result<bool, String> {
        self.db
            .read(|transaction| read_receipt(transaction, command_id))
            .map(|receipt| receipt.is_some_and(|receipt| receipt.status == "accepted"))
            .map_err(|error: rusqlite::Error| error.to_string())
    }

    /// The run a thread's agent delegates from (`latestActiveRun`, else the latest run while a
    /// background subagent outlives it), or `None` when it has none.
    pub fn delegation_parent_run(&self, thread_id: &str) -> Result<Option<Value>, String> {
        self.db
            .read(|transaction| parent_run(transaction, thread_id))
            .map(|run| run.map(Value::Object))
            .map_err(|error: rusqlite::Error| error.to_string())
    }

    /// `delegated_task.request`: the task and its child thread, written or replayed from the
    /// receipt. A child run that waits on a worktree is prepared in the background.
    pub async fn delegate(self: &Arc<Self>, input: &Value) -> Result<Delegated, DelegationError> {
        self.dispatch_delegation(input, None).await
    }

    /// Native MCP dispatch carries the authenticated caller outside the command payload.
    pub async fn delegate_from(
        self: &Arc<Self>,
        caller: &tern_server_mcp::ThreadCaller,
        input: &Value,
    ) -> Result<Delegated, DelegationError> {
        self.dispatch_delegation(input, Some(caller.clone())).await
    }

    async fn dispatch_delegation(
        self: &Arc<Self>,
        input: &Value,
        caller: Option<tern_server_mcp::ThreadCaller>,
    ) -> Result<Delegated, DelegationError> {
        let Some(request) = Request::decode(input) else {
            return Err(DelegationError::Refused(
                "The delegated task request does not match its schema.".to_owned(),
            ));
        };
        let settings = self.turns.settings();
        let this = self.clone();
        let blocking = request.clone();
        let committed = tokio::task::spawn_blocking(move || {
            this.commit_delegation(&blocking, &settings, caller.as_ref())
        })
        .await
        .map_err(|error| DelegationError::Refused(format!("The delegation ended: {error}")))??;
        if let Some((run_id, project_id)) = &committed.preparing
            && let Some(strategy) = request
                .workspace_strategy
                .as_ref()
                .and_then(Value::as_object)
                .and_then(|strategy| super::launch::decode_strategy(strategy).ok())
        {
            self.prepare_run_later(
                super::workspace::DeferredRun {
                    command_id: &request.command_id,
                    thread_id: &committed.delegated.child_thread_id,
                    project_id,
                    run_id,
                    text: &request.task,
                    sender_thread_id: &request.parent_thread_id,
                },
                strategy,
            );
        }
        self.run_effects_later(&committed.delegated.child_thread_id);
        // The task's result reaches the parent when the child's work ends.
        self.follow_delegations();
        Ok(committed.delegated)
    }

    fn commit_delegation(
        &self,
        request: &Request,
        settings: &Value,
        caller: Option<&tern_server_mcp::ThreadCaller>,
    ) -> Result<Committed, DelegationError> {
        let dispatch = |tx: &Transaction<'_>| write(tx, request, settings, self.turns.as_ref());
        let written = if let Some(caller) = caller {
            self.as_delegator(caller, |tx, owner, _| {
                if request.parent_thread_id != caller.thread_id {
                    return Err(DelegationFailure::denied());
                }
                let limit = DelegationFailure::limit(owner)?;
                if let Some(mode) = limit.exceeded(&request.runtime_mode, &request.interaction_mode)
                {
                    return Err(DelegationFailure {
                        code: super::metadata::mode_code(mode),
                        message: "Child modes exceed the calling thread's current modes.".into(),
                    });
                }
                Ok(dispatch(tx)?)
            })
            .map_err(|error| DelegationError::Denied(error.code, error.message))?
        } else {
            self.db
                .write(dispatch)
                .map_err(|error| DelegationError::Refused(error.to_string()))?
        };
        let (committed, undefined) = written?;
        for (sequence, keys) in undefined {
            self.db.note_undefined(sequence, keys);
        }
        Ok(committed)
    }

    /// A task and the progress used by completion, from the same snapshot. An unfinished
    /// child can have a terminal first run while it waits for its own delegates.
    pub fn delegated_task_status(
        &self,
        parent_thread_id: &str,
        task_id: &str,
    ) -> Result<Option<Value>, String> {
        self.task_records(parent_thread_id, task_id, true)
    }

    /// A task `parent_thread_id` delegated, with its child thread records:
    /// `{ task, childThread, runs, transfers, requests, nodes, providerTurns, messages,
    /// userMessages }`, or
    /// `None` when the thread has no such task.
    pub fn delegated_task(
        &self,
        parent_thread_id: &str,
        task_id: &str,
    ) -> Result<Option<Value>, String> {
        self.task_records(parent_thread_id, task_id, false)
    }

    fn task_records(
        &self,
        parent_thread_id: &str,
        task_id: &str,
        include_progress: bool,
    ) -> Result<Option<Value>, String> {
        self.db
            .read(|transaction| {
                let Some(task) = record(
                    transaction,
                    "SELECT payload_json FROM orchestration_v2_projection_subagents \
                     WHERE subagent_id = ?1 AND thread_id = ?2 AND origin = 'app_owned' \
                       AND child_thread_id IS NOT NULL",
                    [task_id, parent_thread_id],
                )?
                else {
                    return Ok(None);
                };
                let child = text(&task, "childThreadId").unwrap_or_default().to_owned();
                let all = |sql: &str| -> rusqlite::Result<Vec<Value>> {
                    transaction
                        .prepare_cached(sql)?
                        .query_map([child.as_str()], |row| row.get::<_, String>(0))?
                        .map(|row| row.map(|text| serde_json::from_str(&text).unwrap_or_default()))
                        .collect()
                };
                let thread = thread::read(transaction, &child)?.and_then(Result::ok);
                let mut records = json!({
                    "task": task,
                    "childThread": thread.as_ref().map(|thread| &thread.0),
                    "transfers": all("SELECT payload_json FROM orchestration_v2_projection_context_transfers \
                                      WHERE target_thread_id = ?1 OR source_thread_id = ?1")?,
                    "requests": all("SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
                                     WHERE thread_id = ?1 AND status = 'pending'")?,
                    "nodes": all("SELECT payload_json FROM orchestration_v2_projection_nodes \
                                  WHERE thread_id = ?1 AND run_id IS NOT NULL")?,
                    "providerTurns": all("SELECT payload_json FROM orchestration_v2_projection_provider_turns \
                                          WHERE thread_id = ?1 ORDER BY ordinal ASC")?,
                    "messages": all("SELECT payload_json FROM orchestration_v2_projection_messages \
                                     WHERE thread_id = ?1 AND role = 'assistant' ORDER BY created_at ASC")?,
                });
                if let Some(thread) = thread {
                    let runs = completion::runs_of(transaction, &child)?;
                    let child = completion::Child::with_runs(transaction, thread, runs)?
                        .for_task(task_id);
                    if include_progress && completion::at(&task, "result").is_null() {
                        let unsettled = completion::at(&task, "cancelledRunId").is_null();
                        let progress = child.task_progress(transaction, unsettled)?;
                        records["workState"] = json!(if progress.working {
                            "working"
                        } else if progress.result_available {
                            "result_available"
                        } else {
                            "waiting_for_children"
                        });
                        if let Some(run) = progress.result_run {
                            records["resultRunId"] = completion::at(&run, "id").clone();
                        }
                    }
                    let run_ids: std::collections::HashSet<_> = child.runs.iter()
                        .filter_map(|run| text(run, "id")).collect();
                    if let Some(nodes) = records["nodes"].as_array_mut() {
                        nodes.retain(|node| node["runId"].as_str().is_some_and(|id| run_ids.contains(id)));
                    }
                    let node_ids: std::collections::HashSet<_> = records["nodes"]
                        .as_array().into_iter().flatten()
                        .filter_map(|node| node["id"].as_str().map(str::to_owned)).collect();
                    if let Some(requests) = records["requests"].as_array_mut() {
                        requests.retain(|request|request["nodeId"].as_str().is_none_or(|id| node_ids.contains(id)));
                    }
                    records["runs"] = json!(child.runs);
                    records["userMessages"] = json!(child.messages);
                } else {
                    records["runs"] = json!([]);
                    records["userMessages"] = json!([]);
                }
                Ok(Some(records))
            })
            .map_err(|error: rusqlite::Error| error.to_string())
    }

    /// The thread's open delegated tasks, for the answer to a task id it does not have.
    pub fn open_delegated_tasks(&self, parent_thread_id: &str) -> Result<Vec<Value>, String> {
        self.db
            .read(|transaction| {
                transaction
                    .prepare_cached(
                        "SELECT payload_json FROM orchestration_v2_projection_subagents \
                         WHERE thread_id = ?1 AND origin = 'app_owned' AND child_thread_id IS NOT NULL \
                           AND status IN ('pending', 'running', 'waiting') ORDER BY subagent_id",
                    )?
                    .query_map([parent_thread_id], |row| row.get::<_, String>(0))?
                    .map(|row| row.map(|text| serde_json::from_str(&text).unwrap_or_default()))
                    .collect::<rusqlite::Result<Vec<Value>>>()
            })
            .map_err(|error: rusqlite::Error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turns::intake::tests::{COORDINATOR, Claude, coordinator, steers};

    fn settings() -> Value {
        json!({ "providerInstances": { "claude": { "driver": "claudeAgent", "enabled": true } } })
    }

    fn request(command: &str) -> Request {
        Request::decode(&json!({
            "commandId": command, "parentThreadId": COORDINATOR, "parentRunId": "r1",
            "parentNodeId": "n1", "task": "Survey the repository", "title": "Survey",
            "modelSelection": { "instanceId": "claude", "model": "claude-opus" },
            "runtimeMode": "auto", "interactionMode": "plan", "completionWake": "always",
            "createdBy": "agent", "creationSource": "mcp",
        }))
        .unwrap()
    }

    fn payload(db: &crate::db::Database, sql: &str, id: &str) -> Option<Record> {
        db.read(|transaction| record(transaction, sql, [id]))
            .unwrap()
    }

    #[test]
    fn a_delegation_writes_its_child_thread_task_and_first_run() {
        let parent = coordinator(steers(), "running", "running");
        let written = parent
            .db
            .write(|transaction| write(transaction, &request("c1"), &settings(), &Claude))
            .unwrap()
            .unwrap()
            .0;
        let child_id = ids::delegated_task_thread("c1");
        assert_eq!(written.delegated.child_thread_id, child_id);
        assert!(!written.delegated.replayed);

        let child = payload(
            &parent.db,
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            &child_id,
        )
        .unwrap();
        assert_eq!(child["lineage"]["parentThreadId"], COORDINATOR);
        assert_eq!(child["lineage"]["relationshipToParent"], "subagent");
        assert_eq!(
            child["forkedFrom"]["nodeId"],
            json!(written.delegated.task_id)
        );
        assert_eq!(
            (&child["runtimeMode"], &child["interactionMode"]),
            (&json!("auto"), &json!("plan"))
        );
        let task = payload(
            &parent.db,
            "SELECT payload_json FROM orchestration_v2_projection_subagents WHERE subagent_id = ?1",
            &written.delegated.task_id,
        )
        .unwrap();
        assert_eq!(
            (
                &task["origin"],
                &task["status"],
                &task["childThreadId"],
                &task["runId"]
            ),
            (
                &json!("app_owned"),
                &json!("running"),
                &json!(child_id),
                &json!("r1")
            )
        );
        let item = payload(
            &parent.db,
            "SELECT payload_json FROM orchestration_v2_projection_turn_items WHERE turn_item_id = ?1",
            &ids::delegated_task_item("c1"),
        )
        .unwrap();
        assert_eq!(
            (&item["type"], &item["runId"]),
            (&json!("subagent"), &json!("r1"))
        );
        let run = payload(
            &parent.db,
            "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
            &child_id,
        )
        .unwrap();
        assert_eq!(run["status"], "starting");
        let transfer = payload(
            &parent.db,
            "SELECT payload_json FROM orchestration_v2_projection_context_transfers \
             WHERE target_thread_id = ?1",
            &child_id,
        )
        .unwrap();
        assert_eq!(
            (
                &transfer["type"],
                &transfer["status"],
                &transfer["targetRunId"]
            ),
            (&json!("subagent_spawn"), &json!("consumed"), &run["id"])
        );
        // The child's turn starts on the child's thread, under the parent's receipt.
        let (effects, receipt): (i64, String) = parent
            .db
            .read(|transaction| {
                Ok::<_, rusqlite::Error>((
                    transaction.query_row(
                        "SELECT COUNT(*) FROM orchestration_v2_effect_outbox \
                         WHERE thread_id = ?1 AND effect_type = 'provider-turn.start'",
                        [&child_id],
                        |row| row.get(0),
                    )?,
                    transaction.query_row(
                        "SELECT aggregate_id FROM orchestration_command_receipts \
                         WHERE command_id = 'c1' AND status = 'accepted'",
                        [],
                        |row| row.get(0),
                    )?,
                ))
            })
            .unwrap();
        assert_eq!((effects, receipt.as_str()), (1, COORDINATOR));
        // Archive sees the running task, and the parent still takes messages.
        let work = parent
            .db
            .read(|transaction| records::read(transaction, COORDINATOR))
            .unwrap();
        assert!(work.running_delegated_tasks);

        // A retry answers from the receipt and writes nothing.
        let again = parent
            .db
            .write(|transaction| write(transaction, &request("c1"), &settings(), &Claude))
            .unwrap()
            .unwrap()
            .0;
        assert!(again.delegated.replayed);
        assert_eq!(again.delegated.task_id, written.delegated.task_id);
    }

    #[test]
    fn a_delegated_child_accepts_user_input_and_checks_completion_wakes() {
        let parent = coordinator(steers(), "running", "running");
        parent
            .db
            .write(|transaction| write(transaction, &request("c1"), &settings(), &Claude))
            .unwrap()
            .unwrap();
        let child_id = ids::delegated_task_thread("c1");
        let dispatch = |message: intake::Message| {
            parent
                .db
                .write(|transaction| {
                    intake::message(transaction, &child_id, "c2", &message, &Claude, 0)
                })
                .unwrap()
        };
        // The wake of a task the child delegated is checked against the child's cohort, which
        // has no delivery here, rather than refused as a follow-up.
        let wake = super::follow::wake_message("m-wake".to_owned(), "r-child", &json!(1), &[]);
        match dispatch(wake.clone()) {
            Err(Refusal::Dispatch(message)) => {
                assert!(message.contains("no longer dispatchable"), "{message}");
            }
            _ => panic!("the wake is checked against the child's cohort"),
        }
        let follow_up = intake::Message {
            delegated_completion: None,
            created_by: "user".to_owned(),
            queue: false,
            ..wake
        };
        assert!(
            dispatch(follow_up).is_ok(),
            "the owner may continue the task"
        );
    }

    #[test]
    fn a_delegation_needs_an_active_parent_run_and_an_enabled_instance() {
        let parent = coordinator(steers(), "completed", "completed");
        let refused = parent
            .db
            .write(|transaction| write(transaction, &request("c2"), &settings(), &Claude))
            .unwrap();
        assert_eq!(
            refused.err(),
            Some(DelegationError::Refused(
                "Parent run r1 is not active.".to_owned()
            ))
        );
        let off = json!({ "providerInstances": { "claude": { "driver": "claudeAgent", "enabled": false } } });
        let disabled = parent
            .db
            .write(|transaction| write(transaction, &request("c3"), &off, &Claude))
            .unwrap();
        assert!(matches!(disabled, Err(DelegationError::Disabled(_))));
    }

    #[test]
    fn a_child_title_is_the_title_or_the_task_cut_at_72_units() {
        assert_eq!(
            subagent_thread_title("Parent", Some("  Fix it "), "task", 1),
            "Fix it"
        );
        assert_eq!(
            subagent_thread_title("Parent", None, "  ", 3),
            "Parent subagent 3"
        );
        let long = "a".repeat(80);
        assert_eq!(
            subagent_thread_title("Parent", None, &long, 1),
            format!("{}...", "a".repeat(69))
        );
        // A surrogate pair straddling the cut stays whole.
        let emoji = format!("{}😀{}", "a".repeat(68), "b".repeat(10));
        assert_eq!(
            subagent_thread_title("Parent", None, &emoji, 1),
            format!("{}...", "a".repeat(68))
        );
    }
}
