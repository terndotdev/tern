//! What `delegated_task.request` decides from the records it reads, ported from
//! `dispatchDelegatedTaskRequest` in `Orchestrator.ts` and `makeSubagentChildThread` in
//! `subagentProjection.ts`: the run a thread's agent delegates from (`parent_run`,
//! `background_outlives`), whether a request may delegate from it and what it writes (`decide`:
//! the child thread, the parent's `subagent` node, the task, its turn item, the child's first
//! message and the consumed `subagent_spawn` transfer), how a retry and a refusal are answered
//! (`replay`, `refusal_answer`), which child run waits on its worktree (`preparing`), and what
//! `delegated_task` answers of a task's child records (`work_state`, `scope_to_runs`).
//!
//! The records are read through `ParentReads` and `RequestReads`, each only when the decision
//! reaches it.

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};
use tern_server_wire::time::iso;

use super::{
    Progress, Record, delivery_value, ordinal, source_point_order, subagent_thread_title, text,
};
use crate::threads::control;
use crate::threads::plan::{Effect, Event, Plan, Refusal};
use crate::turns::schemas;

/// `delegated_task.request`, as the delegation tool sends it.
#[derive(Debug, Clone)]
pub struct Request {
    pub command_id: String,
    pub parent_thread_id: String,
    pub parent_run_id: String,
    pub parent_node_id: String,
    pub task: String,
    pub title: Option<String>,
    pub model_selection: Value,
    pub runtime_mode: String,
    pub interaction_mode: String,
    pub workspace_strategy: Option<Value>,
    pub completion_wake: Option<String>,
    pub created_by: String,
    pub creation_source: String,
    /// The user started it beside the parent (`subagent.start`): no run of the parent delegates
    /// it, so it has no parent run or node and its end wakes no agent.
    pub started: bool,
}

impl Request {
    pub fn decode(input: &Value) -> Option<Self> {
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
            started: false,
        })
    }

    /// `subagent.start`, as a client sends it: the parent thread, the model, the modes and the
    /// first message (`text`), with an optional title. The first message is the task.
    pub fn decode_started(input: &Value) -> Option<Self> {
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
            parent_run_id: String::new(),
            parent_node_id: String::new(),
            task: text("text")?,
            title: text("title"),
            model_selection: model_selection.clone(),
            runtime_mode: text("runtimeMode")?,
            interaction_mode: text("interactionMode")?,
            workspace_strategy: None,
            completion_wake: None,
            created_by: text("createdBy").unwrap_or_else(|| "user".to_owned()),
            creation_source: text("creationSource").unwrap_or_else(|| "web".to_owned()),
            started: true,
        })
    }

    /// The command type its receipt records.
    pub fn command_type(&self) -> &'static str {
        if self.started {
            "subagent.start"
        } else {
            "delegated_task.request"
        }
    }

    pub fn instance_id(&self) -> &str {
        self.model_selection["instanceId"]
            .as_str()
            .unwrap_or_default()
    }
}

/// The ids a request names, each derived from its command id: the task's node, the child thread,
/// the child's first message, the parent's turn item and the `subagent_spawn` transfer.
#[derive(Debug, Clone)]
pub struct Ids {
    pub task: String,
    pub child: String,
    pub message: String,
    pub item: String,
    pub transfer: String,
}

/// What finding the run a thread's agent delegates from reads.
pub trait ParentReads {
    type Error;
    /// `getThread`: the stored thread, deleted ones included. `Err` when its payload cannot be
    /// written back exactly.
    fn stored_thread(
        &mut self,
        thread_id: &str,
    ) -> Result<Option<Result<Thread, Unreadable>>, Self::Error>;
    /// The thread's runs, in order.
    fn runs(&mut self, thread_id: &str) -> Result<Vec<Record>, Self::Error>;
    /// Whether a native subagent of `instance_id` still works for the thread: background work
    /// its provider thread reports, or a provider-owned subagent item still open.
    fn native_subagent(&mut self, thread_id: &str, instance_id: &str) -> Result<bool, Self::Error>;
}

/// What a request reads beyond its parent run.
pub trait RequestReads: ParentReads {
    /// `stopReachedRun`: whether Stop left its interrupt request on the run.
    fn stopping(&mut self, thread_id: &str, run_id: &str) -> Result<bool, Self::Error>;
    fn node(&mut self, thread_id: &str, node_id: &str) -> Result<Option<Record>, Self::Error>;
    /// The driver of the provider instance, or why it has none.
    fn driver(&mut self, instance_id: &str) -> Result<Result<String, String>, Self::Error>;
    /// How many tasks the thread delegated.
    fn task_count(&mut self, thread_id: &str) -> Result<i64, Self::Error>;
    /// The provider turn of the run.
    fn provider_turn(
        &mut self,
        thread_id: &str,
        run: &Record,
    ) -> Result<Option<Record>, Self::Error>;
    /// `getNextTurnItemOrdinal`.
    fn next_item_ordinal(&mut self, thread_id: &str) -> Result<i64, Self::Error>;
    /// The child's first message (`dispatch`, a `message.dispatch` command), decided as any
    /// message against the child thread the command creates (`child`), which the store holds only
    /// while it is decided.
    fn first_message(
        &mut self,
        child: &Record,
        dispatch: &Value,
    ) -> Result<Result<Plan, Refusal>, Self::Error>;
    /// Where the run's context stands, as a transfer's source point records it.
    fn source_point(&mut self, thread_id: &str, run: &Record) -> Result<Value, Self::Error>;
}

/// The thread's latest run that is not queued.
pub fn latest_run(runs: &[Record]) -> Option<&Record> {
    runs.iter()
        .filter(|run| text(run, "status") != Some("queued"))
        .max_by_key(|run| ordinal(run))
}

/// `backgroundSubagentOutlivesRun`: a native background subagent of the run's provider keeps
/// working, and delegating, after the thread's latest run settled. The store is asked only for
/// the latest run of an unarchived thread with no run under way.
pub fn background_outlives<R: ParentReads>(
    reads: &mut R,
    thread: &Thread,
    runs: &[Record],
    run: &Record,
) -> Result<bool, R::Error> {
    if thread.archived()
        || runs.iter().any(control::is_active)
        || latest_run(runs).and_then(|latest| text(latest, "id")) != text(run, "id")
    {
        return Ok(false);
    }
    let instance = text(run, "providerInstanceId").unwrap_or_default();
    reads.native_subagent(thread.id(), instance)
}

/// The run a thread's agent delegates from: its latest active run, or the latest run while a
/// native background subagent outlives it. `None` when the thread is missing or unreadable.
pub fn parent_run<R: ParentReads>(
    reads: &mut R,
    thread_id: &str,
) -> Result<Option<Record>, R::Error> {
    let Some(Ok(thread)) = reads.stored_thread(thread_id)? else {
        return Ok(None);
    };
    let runs = reads.runs(thread_id)?;
    if let Some(active) = runs.iter().rev().find(|run| control::is_active(run)) {
        return Ok(Some(active.clone()));
    }
    match latest_run(&runs) {
        Some(run) if background_outlives(reads, &thread, &runs, run)? => Ok(Some(run.clone())),
        _ => Ok(None),
    }
}

/// What a request writes: the plan under the parent's receipt, and the child's effects, which run
/// on the child thread.
#[derive(Debug)]
pub struct Decision {
    pub plan: Plan,
    pub child_effects: Vec<Effect>,
    pub cancel_unsettled: Option<(&'static [&'static str], String)>,
    pub child_run: Record,
}

/// `makeSubagentChildThread`: the parent's thread, less what stays with it.
fn child_thread(
    parent: &Thread,
    request: &Request,
    ids: &Ids,
    title: &str,
    at: &str,
) -> Map<String, Value> {
    let parent_id = request.parent_thread_id.as_str();
    let mut child = parent.0.clone();
    child.shift_remove("delegatedFrom");
    child.shift_remove("historyOrigin");
    let root = parent
        .get("lineage")
        .map_or(json!(parent_id), |lineage| lineage["rootThreadId"].clone());
    for (key, value) in [
        ("createdBy", json!(request.created_by)),
        ("creationSource", json!(request.creation_source)),
        ("id", json!(ids.child)),
        ("title", json!(title)),
        ("titleRegeneration", Value::Null),
        ("titleRenamed", json!(false)),
        ("linkedPullRequest", Value::Null),
        ("pullRequests", json!([])),
        ("providerInstanceId", json!(request.instance_id())),
        ("modelSelection", request.model_selection.clone()),
        ("activeProviderThreadId", Value::Null),
        (
            "lineage",
            json!({ "parentThreadId": parent_id, "relationshipToParent": "subagent", "rootThreadId": root }),
        ),
        ("forkedFrom", json!({ "type": "node", "nodeId": ids.task })),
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
    child
}

/// The task (`OrchestrationV2Subagent`, origin `app_owned`) as it starts.
fn task(request: &Request, ids: &Ids, driver: &str, at: &str) -> Record {
    let mut task = Map::new();
    for (key, value) in [
        ("id", json!(ids.task)),
        ("threadId", json!(request.parent_thread_id)),
        ("runId", json!(request.parent_run_id)),
        ("parentNodeId", json!(request.parent_node_id)),
        ("origin", json!("app_owned")),
        ("createdBy", json!(request.created_by)),
        ("driver", json!(driver)),
        ("providerInstanceId", json!(request.instance_id())),
        ("providerThreadId", Value::Null),
        ("childThreadId", json!(ids.child)),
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
    task
}

/// The child's first message: it starts at once, or waits for the worktree its strategy asks. One
/// the user started a subagent with is the user's own, sent from no other thread.
fn first_dispatch(request: &Request, ids: &Ids) -> Value {
    let mut dispatch = json!({
        "type": "message.dispatch",
        "createdBy": request.created_by,
        "creationSource": request.creation_source,
        "commandId": request.command_id,
        "threadId": ids.child,
        "senderThreadId": request.parent_thread_id,
        "messageId": ids.message,
        "text": request.task,
        "attachments": [],
        "dispatchMode": { "type": "start_immediately" },
    });
    if let Some(strategy) = &request.workspace_strategy {
        dispatch["dispatchMode"] = json!({ "type": "defer_start", "workspaceStrategy": strategy });
    }
    if request.started
        && let Some(dispatch) = dispatch.as_object_mut()
    {
        dispatch.remove("senderThreadId");
    }
    dispatch
}

/// `dispatchDelegatedTaskRequest`: the request is refused unless its parent run is active (or
/// outlived by a background subagent), not stopping, and holds the parent node, and its instance
/// has a driver. Then it writes the child thread, the parent's `subagent` node, the task, the
/// parent's subagent turn item, the child's first message as any `message.dispatch` decides it,
/// and the consumed `subagent_spawn` transfer.
pub fn decide<R: RequestReads>(
    reads: &mut R,
    request: &Request,
    ids: &Ids,
    now: i64,
) -> Result<Result<Decision, Refusal>, R::Error> {
    if request.started {
        return decide_started(reads, request, ids, now);
    }
    let parent_id = request.parent_thread_id.as_str();
    let parent = match stored_parent(reads, parent_id)? {
        Ok(parent) => parent,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let runs = reads.runs(parent_id)?;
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
    if !control::is_active(run) && !background_outlives(reads, &parent, &runs, run)? {
        return Ok(Err(not_active()));
    }
    if reads.stopping(parent_id, &request.parent_run_id)? {
        return Ok(Err(Refusal::Dispatch(format!(
            "Parent run {} is stopping.",
            request.parent_run_id
        ))));
    }
    let node = reads.node(parent_id, &request.parent_node_id)?;
    let root_node = run.get("rootNodeId").filter(|id| !id.is_null()).cloned();
    if node.as_ref().and_then(|node| text(node, "runId")) != text(run, "id") || root_node.is_none()
    {
        return Ok(Err(Refusal::Dispatch(format!(
            "Parent node {} is not part of active run {}.",
            request.parent_node_id, request.parent_run_id
        ))));
    }
    let instance = request.instance_id().to_owned();
    let driver = match reads.driver(&instance)? {
        Ok(driver) => driver,
        Err(cause) => return Ok(Err(Refusal::Dispatch(cause))),
    };

    let count = reads.task_count(parent_id)?;
    let title = subagent_thread_title(
        parent.text("title").unwrap_or_default(),
        request.title.as_deref(),
        &request.task,
        count + 1,
    );
    let at = iso(now);
    let Ok(child_payload) = Thread(child_thread(&parent, request, ids, &title, &at)).encode()
    else {
        return Ok(Err(Refusal::NotApplied(
            "a thread Rust cannot write exactly".to_owned(),
        )));
    };
    let task = task(request, ids, &driver, &at);
    let node = schemas::ordered(&[
        ("id", json!(ids.task)),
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
    let provider_turn = reads.provider_turn(parent_id, run)?;
    // The write gives the ordinal its place in the run's range.
    let ordinal = reads.next_item_ordinal(parent_id)?;
    let item = schemas::ordered(&[
        ("id", json!(ids.item)),
        ("threadId", json!(parent_id)),
        ("runId", json!(request.parent_run_id)),
        ("nodeId", json!(ids.task)),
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
        ("subagentId", json!(ids.task)),
        ("origin", json!("app_owned")),
        ("driver", json!(driver)),
        ("providerInstanceId", json!(instance)),
        ("childThreadId", json!(ids.child)),
        ("prompt", json!(request.task)),
        ("result", Value::Null),
    ]);
    let scoped = |kind: &'static str, payload: Record| Event {
        kind,
        thread_id: parent_id.to_owned(),
        run_id: Some(request.parent_run_id.clone()),
        node_id: Some(ids.task.clone()),
        driver: Some(driver.clone()),
        provider_instance_id: Some(instance.clone()),
        occurred_at: at.clone(),
        payload,
        ..Event::default()
    };
    let mut events = vec![
        Event {
            kind: "thread.created",
            thread_id: ids.child.clone(),
            driver: Some(driver.clone()),
            provider_instance_id: Some(instance.clone()),
            occurred_at: at.clone(),
            thread: Some(child_payload.clone()),
            payload: child_payload.clone(),
            ..Event::default()
        },
        scoped("node.updated", node),
        scoped("subagent.updated", task),
        scoped("turn-item.updated", item),
    ];

    let message_plan = match reads.first_message(&child_payload, &first_dispatch(request, ids))? {
        Ok(plan) => plan,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let Some(child_run) = message_plan
        .events
        .iter()
        .find(|event| event.kind == "run.created" && event.thread_id == ids.child)
        .map(|event| event.payload.clone())
    else {
        return Ok(Err(Refusal::Dispatch(format!(
            "Delegated child thread {} did not create a run.",
            ids.child
        ))));
    };
    events.extend(message_plan.events);

    let mut source_point = match reads.source_point(parent_id, run)? {
        Value::Object(point) => point,
        _ => Map::new(),
    };
    source_point.insert("turnItemId".into(), json!(ids.item));
    let source_point = source_point_order(source_point);
    let transfer = schemas::ordered(&[
        ("id", json!(ids.transfer)),
        ("type", json!("subagent_spawn")),
        ("sourceThreadId", json!(parent_id)),
        ("targetThreadId", json!(ids.child)),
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
        thread_id: ids.child.clone(),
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

/// The parent thread a request names, or why it cannot be read.
fn stored_parent<R: ParentReads>(
    reads: &mut R,
    parent_id: &str,
) -> Result<Result<Thread, Refusal>, R::Error> {
    Ok(match reads.stored_thread(parent_id)? {
        None => Err(Refusal::Missing),
        Some(Err(_)) => Err(Refusal::NotApplied(
            "a thread whose stored payload Rust cannot write back exactly".to_owned(),
        )),
        Some(Ok(thread)) => Ok(thread),
    })
}

/// `subagent.start`: a subagent the user starts beside the parent thread. It is refused for a
/// side chat, which has no subagents, and an instance with no driver. Then it writes the child
/// thread, the task and the child's first message as any `message.dispatch` decides it. The task
/// has no parent run, and its node is its own id, as no run's node holds it. Its delivery starts
/// disposed, so its end wakes no agent of the parent.
fn decide_started<R: RequestReads>(
    reads: &mut R,
    request: &Request,
    ids: &Ids,
    now: i64,
) -> Result<Result<Decision, Refusal>, R::Error> {
    let parent_id = request.parent_thread_id.as_str();
    let parent = match stored_parent(reads, parent_id)? {
        Ok(parent) => parent,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if parent.deleted() || parent.archived() {
        return Ok(Err(Refusal::Missing));
    }
    if parent
        .get("lineage")
        .is_some_and(|lineage| lineage["sideChat"] == true)
    {
        return Ok(Err(Refusal::Dispatch(
            "A side chat cannot start a subagent.".to_owned(),
        )));
    }
    let instance = request.instance_id().to_owned();
    let driver = match reads.driver(&instance)? {
        Ok(driver) => driver,
        Err(cause) => return Ok(Err(Refusal::Dispatch(cause))),
    };
    let count = reads.task_count(parent_id)?;
    let title = subagent_thread_title(
        parent.text("title").unwrap_or_default(),
        request.title.as_deref(),
        &request.task,
        count + 1,
    );
    let at = iso(now);
    let Ok(child_payload) = Thread(child_thread(&parent, request, ids, &title, &at)).encode()
    else {
        return Ok(Err(Refusal::NotApplied(
            "a thread Rust cannot write exactly".to_owned(),
        )));
    };
    let mut task = task(request, ids, &driver, &at);
    task.insert("runId".into(), Value::Null);
    task.insert("parentNodeId".into(), json!(ids.task));
    task.insert("completionDelivery".into(), delivery_value("disposed"));
    let mut events = vec![
        Event {
            kind: "thread.created",
            thread_id: ids.child.clone(),
            driver: Some(driver.clone()),
            provider_instance_id: Some(instance.clone()),
            occurred_at: at.clone(),
            thread: Some(child_payload.clone()),
            payload: child_payload.clone(),
            ..Event::default()
        },
        Event {
            kind: "subagent.updated",
            thread_id: parent_id.to_owned(),
            node_id: Some(ids.task.clone()),
            driver: Some(driver),
            provider_instance_id: Some(instance),
            occurred_at: at,
            payload: task,
            ..Event::default()
        },
    ];
    let message_plan = match reads.first_message(&child_payload, &first_dispatch(request, ids))? {
        Ok(plan) => plan,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let Some(child_run) = message_plan
        .events
        .iter()
        .find(|event| event.kind == "run.created" && event.thread_id == ids.child)
        .map(|event| event.payload.clone())
    else {
        return Ok(Err(Refusal::Dispatch(format!(
            "Subagent thread {} did not create a run.",
            ids.child
        ))));
    };
    events.extend(message_plan.events);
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

/// How a retry answers from the receipt its command left: replayed when it was accepted, else
/// refused again with why.
pub fn replay(command_id: &str, accepted: bool, error: Option<String>) -> Result<(), String> {
    if accepted {
        return Ok(());
    }
    Err(format!(
        "Command {command_id} was previously rejected: {}",
        error.unwrap_or_else(|| "Previously rejected.".to_owned())
    ))
}

/// How a refused request is answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// Own mode does not apply it: nothing is recorded, so a retry decides again.
    NotApplied(String),
    /// Refused with this message, which a rejected receipt records, as upstream records a
    /// refused dispatch.
    Rejected(String),
}

/// What a refusal of `decide` answers.
pub fn refusal_answer(refusal: Refusal, parent_id: &str) -> Refused {
    match refusal {
        Refusal::NotApplied(what) => {
            Refused::NotApplied(format!("tern-server does not apply {what} yet."))
        }
        Refusal::Dispatch(cause) => Refused::Rejected(cause),
        Refusal::Failed { message, .. } | Refusal::Caused { message, .. } => {
            Refused::Rejected(message)
        }
        Refusal::Missing => Refused::Rejected(format!(
            "No orchestration projection exists for thread {parent_id}."
        )),
    }
}

/// The child run that waits on its worktree, prepared once the request commits.
pub fn preparing(child_run: &Record) -> Option<String> {
    (text(child_run, "status") == Some("preparing"))
        .then(|| text(child_run, "id").map(str::to_owned))
        .flatten()
}

/// What `delegated_task` says of an unfinished task's work.
pub fn work_state(progress: &Progress) -> &'static str {
    if progress.working {
        "working"
    } else if progress.result_available {
        "result_available"
    } else {
        "waiting_for_children"
    }
}

/// `records`' `nodes` and `requests`, kept to the task's `runs`: a node of one of them, and a
/// request of a node kept or of no node.
pub fn scope_to_runs(records: &mut Value, runs: &[Record]) {
    let run_ids: HashSet<_> = runs.iter().filter_map(|run| text(run, "id")).collect();
    if let Some(nodes) = records["nodes"].as_array_mut() {
        nodes.retain(|node| {
            node["runId"]
                .as_str()
                .is_some_and(|id| run_ids.contains(id))
        });
    }
    let node_ids: HashSet<_> = records["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| node["id"].as_str().map(str::to_owned))
        .collect();
    if let Some(requests) = records["requests"].as_array_mut() {
        requests.retain(|request| {
            request["nodeId"]
                .as_str()
                .is_none_or(|id| node_ids.contains(id))
        });
    }
}
