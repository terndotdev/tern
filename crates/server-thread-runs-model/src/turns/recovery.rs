//! What recovery decides (`ProviderRuntimeRecoveryService.reconcile`) of the records it reads
//! for a thread (`Projection`), when own mode starts (`Trigger::Startup`) or shuts down
//! (`Trigger::Shutdown`): which effects only a live process could finish, and so are cancelled,
//! and which are requeued (`PROCESS_BOUND`, `REPLAY_SAFE`), which runs the provider never accepted
//! go back to starting (`may_rewind`, `rewind`), what recovery does not port and leaves as it is
//! (`unported`: delegated tasks, waiting runs, delegated subagent threads) unless the thread is
//! part of a local delegation (`may_be_local_child`, `local_delegation`, `delegation_owns`), the
//! order the held queue keeps (`delivery_order`), how an open item ends (`cancelled_item`), and
//! which run a restart cut short continues, with the effect that continues it (`continuation_run`,
//! `replaced_continuation`, `continuation_effect`).
//!
//! Background work a restart cuts (a native subagent cut with its run, a tool call another run
//! left open, a task a provider thread's roster lists) is recorded on the latest run that started
//! on the provider thread that awaited it (`LostWork`), for the continuation and the next turn to
//! mention (`restart_note`). A run that completed continues when such work was what it waited on
//! (`has_open_awaited_work`).
//!
//! The events the reconcile builds from these decisions are `reconcile`'s; `tern-server-threads`'
//! `recovery` reads the records, ends the native subagents and commits the events.

pub mod reconcile;

use serde_json::{Map, Value, json};

use super::restart_note::{self, never_started, ran_after};
use crate::threads::plan::Effect;
use tern_server_wire::time::parse_millis;

/// `PROCESS_BOUND_EFFECT_TYPES`: effects only the process that queued them could finish.
pub const PROCESS_BOUND: &[&str] = &[
    "provider-session.apply-model-selection",
    "provider-session.apply-thread-title",
    "provider-turn.start",
    "provider-turn.interrupt",
    "provider-turn.steer",
    "provider-turn.restart",
    "runtime-request.respond",
];

/// `REPLAY_SAFE_EFFECT_TYPES_AFTER_PROCESS_LOSS`.
pub const REPLAY_SAFE: &[&str] = &[
    "provider-runtime.continue",
    "provider-session.detach",
    "provider-thread.rollback",
    "checkpoint.capture",
    "scheduled-tasks.cleanup",
    "terminal.cleanup",
    "preview.cleanup",
    "attachment.cleanup",
    "thread-content.purge",
    "thread-title.generate",
    "delegated-tasks.stop",
];

/// What ended the provider work: a restart, found when own mode starts, or a shutdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Startup,
    Shutdown,
}

impl Trigger {
    /// The trigger's name in the reconcile's command id.
    pub fn name(self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::Shutdown => "shutdown",
        }
    }

    /// What the server did, as the notices say it.
    pub fn past(self) -> &'static str {
        match self {
            Self::Startup => "restarted",
            Self::Shutdown => "shut down",
        }
    }
}

pub type Record = Map<String, Value>;

/// `getRuntimeRecoveryProjection`, the records recovery decides on.
#[derive(Debug, Clone, Default)]
pub struct Projection {
    pub thread: Record,
    pub runs: Vec<Record>,
    pub attempts: Vec<Record>,
    pub nodes: Vec<Record>,
    pub subagents: Vec<Record>,
    pub sessions: Vec<Record>,
    pub provider_threads: Vec<Record>,
    pub provider_turns: Vec<Record>,
    pub requests: Vec<Record>,
    pub messages: Vec<Record>,
    pub items: Vec<Record>,
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn status(record: &Record) -> &str {
    text(record, "status").unwrap_or_default()
}

fn nonterminal_item(status: &str) -> bool {
    matches!(status, "pending" | "running" | "waiting")
}

fn background_capable(kind: &str) -> bool {
    matches!(kind, "command_execution" | "dynamic_tool" | "subagent")
}

/// `rewindUnacceptedRuns`: whether a run is marked running, with an attempt, so it goes back to
/// starting unless a provider turn of its attempts proves the provider accepted its prompt.
pub fn may_rewind(run: &Record) -> bool {
    let rewinds = status(run) == "running"
        || (status(run) == "starting" && !run.get("startedAt").is_none_or(Value::is_null));
    rewinds && run.get("activeAttemptId").is_some_and(|id| !id.is_null())
}

/// A run the provider never accepted goes back to starting, never started.
pub fn rewind(run: &mut Record) {
    run.insert("status".into(), json!("starting"));
    run.insert("startedAt".into(), Value::Null);
}

/// Why own mode leaves the thread as it is, when it holds work recovery does not port.
pub fn unported(projection: &Projection, live: &[&Record]) -> Option<&'static str> {
    if projection
        .subagents
        .iter()
        .any(|subagent| text(subagent, "origin") != Some("provider_native"))
    {
        return Some("delegated tasks");
    }
    if live.iter().any(|run| status(run) == "waiting") {
        return Some("a run waiting on background work");
    }
    if projection.thread["lineage"]["relationshipToParent"] == "subagent"
        && !is_native_subagent(&projection.thread)
    {
        return Some("a delegated subagent thread");
    }
    None
}

/// `isProviderNativeSubagentThread`.
pub fn is_native_subagent(thread: &Record) -> bool {
    thread["lineage"]["relationshipToParent"] == "subagent"
        && thread.get("creationSource") == Some(&json!("provider"))
}

/// `isAppOwnedDelegation`, for a subagent record or item.
pub fn app_owned_delegation(task: &Record) -> bool {
    text(task, "origin") == Some("app_owned")
        && (task.get("childThreadId").is_some_and(|id| !id.is_null())
            || task.contains_key("remoteChild"))
}

/// Whether the thread may be the child of a task the app delegated locally: a subagent thread
/// the app made, forked from the task's node. Only the app-owned subagent row of that node, in
/// the parent thread, confirms it; it is read only when this holds.
pub fn may_be_local_child(thread: &Record) -> bool {
    thread["lineage"]["relationshipToParent"] == "subagent"
        && thread.get("creationSource") != Some(&json!("provider"))
        && thread
            .get("forkedFrom")
            .is_some_and(|fork| fork["type"] == "node")
}

/// Whether recovery treats the thread as part of a local delegation, which keeps its task rows
/// and completion wakes and recovers past `unported`: a confirmed local child (`local_child`) or
/// the parent of an app-owned task that is no other subagent thread, whose tasks are each
/// provider-native or app-owned with a child thread. A provider-native child or an incomplete
/// imported lineage keeps the existing recovery rules.
pub fn local_delegation(projection: &Projection, local_child: bool) -> bool {
    let local_parent = projection
        .subagents
        .iter()
        .any(|task| text(task, "origin") == Some("app_owned"));
    (local_child || local_parent)
        && (projection.thread["lineage"]["relationshipToParent"] != "subagent" || local_child)
        && projection.subagents.iter().all(|task| {
            matches!(text(task, "origin"), Some("provider_native"))
                || (text(task, "origin") == Some("app_owned")
                    && text(task, "childThreadId").is_some())
        })
}

/// Whether the delegation follower owns the queued run: its message carries a delegated task's
/// completion. In a local delegation such a run keeps its place and delivery while the
/// interrupted provider turn is reconciled. `queued_messages` are the messages of the queued
/// runs that were found.
pub fn delegation_owns(run: &Record, queued_messages: &[Record]) -> bool {
    queued_messages.iter().any(|message| {
        message.get("id") == run.get("userMessageId") && message.contains_key("delegatedCompletion")
    })
}

/// `awaitingProviderThreadId`.
fn awaiting_provider_thread<'a>(item: &'a Record, runs: &'a [Record]) -> Option<&'a str> {
    let run_thread = runs
        .iter()
        .find(|run| run.get("id") == item.get("runId"))
        .and_then(|run| text(run, "providerThreadId"));
    if text(item, "type") == Some("subagent") && text(item, "origin") == Some("provider_native") {
        run_thread.or_else(|| text(item, "providerThreadId"))
    } else {
        text(item, "providerThreadId").or(run_thread)
    }
}

/// The background work the reconcile cancels, by the provider thread that awaited it, in the
/// order upstream's map keeps (`recordCancelledBackgroundWork`).
#[derive(Debug, Default)]
pub struct LostWork {
    by_thread: Vec<(String, Vec<restart_note::Work>)>,
    native_ids: Vec<String>,
}

impl LostWork {
    fn record(&mut self, provider_thread_id: Option<&str>, work: restart_note::Work) {
        let Some(id) = provider_thread_id else {
            return;
        };
        match self.by_thread.iter_mut().find(|(thread, _)| thread == id) {
            Some((_, list)) => list.push(work),
            None => self.by_thread.push((id.to_owned(), vec![work])),
        }
    }

    /// `recordCancelledBackgroundItem`.
    pub fn record_item(&mut self, item: &Record, projection: &Projection) {
        if !background_capable(text(item, "type").unwrap_or_default()) {
            return;
        }
        let awaiting = awaiting_provider_thread(item, &projection.runs);
        let own_thread = if text(item, "providerThreadId") == awaiting {
            None
        } else {
            projection
                .provider_threads
                .iter()
                .find(|thread| thread.get("id") == item.get("providerThreadId"))
        };
        let resume = own_thread.and_then(|thread| {
            thread.get("nativeThreadRef").unwrap_or(&Value::Null)["nativeId"].as_str()
        });
        let Some(mut work) = restart_note::cancelled_turn_item_work(item, resume) else {
            return;
        };
        let native_id = item.get("nativeItemRef").unwrap_or(&Value::Null)["nativeId"].as_str();
        // The roster lists this shell too, by its own id or the item's: record it once, keeping
        // its wait.
        let roster_task = match native_id {
            Some(native) if text(item, "type") == Some("command_execution") => projection
                .provider_threads
                .iter()
                .find(|thread| text(thread, "id") == awaiting)
                .and_then(|thread| {
                    thread
                        .get("pendingBackgroundTasks")
                        .and_then(Value::as_array)
                })
                .and_then(|tasks| {
                    tasks.iter().filter_map(Value::as_object).find(|task| {
                        text(task, "taskId") == Some(native)
                            || text(task, "nativeItemId") == Some(native)
                    })
                }),
            _ => None,
        };
        if roster_task.is_some_and(|task| task.get("awaited") == Some(&json!(true))) {
            work.insert("awaited".into(), json!(true));
        }
        self.record(awaiting, work);
        if let Some(native) = native_id {
            self.native_ids.push(native.to_owned());
        }
        if let Some(task_id) = roster_task.and_then(|task| text(task, "taskId")) {
            self.native_ids.push(task_id.to_owned());
        }
    }
    /// The tasks a provider thread with no owner node still lists, each once: a subagent
    /// already recorded covers the shells it started.
    pub fn record_roster(&mut self, provider_thread: &Record) {
        if !provider_thread
            .get("ownerNodeId")
            .is_none_or(Value::is_null)
        {
            return;
        }
        for task in provider_thread
            .get("pendingBackgroundTasks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
        {
            let task_id = text(task, "taskId").unwrap_or_default();
            if self.native_ids.iter().any(|id| id == task_id)
                || text(task, "parentTaskId")
                    .is_some_and(|parent| self.native_ids.iter().any(|id| id == parent))
            {
                continue;
            }
            self.native_ids.push(task_id.to_owned());
            self.record(
                text(provider_thread, "id"),
                restart_note::cancelled_roster_task_work(task),
            );
        }
    }

    /// The runs the cut work is noted on, with the `run.background-work-cancelled` payload of
    /// each: the latest run that started on the provider thread that awaited the work, with the
    /// work it already carried first. A provider thread with no such run notes nothing.
    pub fn notes<'r>(&self, runs: &'r [Record]) -> Vec<(&'r Record, Record)> {
        self.by_thread
            .iter()
            .filter_map(|(provider_thread_id, work)| {
                let note_run = restart_note::latest_started_run(runs, provider_thread_id)?;
                let mut payload = Map::new();
                payload.insert(
                    "runId".into(),
                    note_run.get("id").cloned().unwrap_or(Value::Null),
                );
                payload.insert(
                    "restartCancelledBackgroundWork".into(),
                    Value::Array(
                        restart_note::merge(&restart_note::work_of(note_run), work)
                            .into_iter()
                            .map(Value::Object)
                            .collect(),
                    ),
                );
                Some((note_run, payload))
            })
            .collect()
    }
}

/// `hasOpenAwaitedWork`: work the run's provider thread waits on that a restart cuts. App-owned
/// delegations continue in their own threads and report back.
pub fn has_open_awaited_work(projection: &Projection, provider_thread: &Record) -> bool {
    let open_item = projection.items.iter().any(|item| {
        nonterminal_item(status(item))
            && !(text(item, "type") == Some("subagent") && app_owned_delegation(item))
            && restart_note::cancelled_turn_item_work(item, None)
                .is_some_and(|work| restart_note::is_awaited(&work))
            && awaiting_provider_thread(item, &projection.runs) == text(provider_thread, "id")
    });
    open_item
        || (provider_thread
            .get("ownerNodeId")
            .is_none_or(Value::is_null)
            && provider_thread
                .get("pendingBackgroundTasks")
                .and_then(Value::as_array)
                .is_some_and(|tasks| {
                    tasks.iter().filter_map(Value::as_object).any(|task| {
                        restart_note::is_awaited(&restart_note::cancelled_roster_task_work(task))
                    })
                }))
}

/// `resolveStaleBackgroundItemProviderInstanceId`.
pub fn stale_item_instance(item: &Record, projection: &Projection) -> Option<String> {
    if let Some(run) = projection.runs.iter().find(|run| {
        item.get("runId").is_some_and(|id| !id.is_null()) && run.get("id") == item.get("runId")
    }) {
        return text(run, "providerInstanceId").map(str::to_owned);
    }
    if text(item, "type") == Some("subagent") {
        return text(item, "providerInstanceId").map(str::to_owned);
    }
    if let Some(provider_thread) = text(item, "providerThreadId").and_then(|id| {
        projection
            .provider_threads
            .iter()
            .find(|thread| text(thread, "id") == Some(id))
    }) {
        return text(provider_thread, "providerInstanceId").map(str::to_owned);
    }
    projection
        .provider_threads
        .first()
        .map_or(&projection.thread, |thread| thread)
        .get("providerInstanceId")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// `queuedRunsInDeliveryOrder`, for runs none of whose messages is a delegated completion.
pub fn delivery_order(queued: &[Record]) -> Vec<Record> {
    let mut queued = queued.to_vec();
    let position = |run: &Record| {
        run.get("queuePosition")
            .and_then(Value::as_i64)
            .unwrap_or_else(|| run["ordinal"].as_i64().unwrap_or_default())
    };
    queued.sort_by(|left, right| {
        position(left)
            .cmp(&position(right))
            .then(left["ordinal"].as_i64().cmp(&right["ordinal"].as_i64()))
    });
    queued
}

/// `restartContinuationBlocked`, for the records own mode keeps.
fn continuation_blocked(projection: &Projection, source: &Record, now: i64, settled: bool) -> bool {
    let thread = &projection.thread;
    let snoozed = thread
        .get("snoozedUntil")
        .and_then(Value::as_str)
        .and_then(parse_millis)
        .is_some_and(|until| until > now);
    if !thread.get("archivedAt").is_none_or(Value::is_null)
        || !thread.get("deletedAt").is_none_or(Value::is_null)
        || thread.get("settledOverride") == Some(&json!("settled"))
        || snoozed
    {
        return true;
    }
    let attempt = text(source, "activeAttemptId");
    let turn = projection
        .provider_turns
        .iter()
        .filter(|turn| text(turn, "runAttemptId") == attempt)
        .max_by_key(|turn| turn["ordinal"].as_i64().unwrap_or_default());
    if !settled
        && turn.is_some_and(|turn| matches!(status(turn), "completed" | "failed" | "interrupted"))
    {
        return true;
    }
    projection.requests.iter().any(|request| {
        !matches!(
            text(request, "kind"),
            Some("dynamic_tool_call" | "auth_refresh")
        ) && request["responseCapability"]["type"] != "message"
            && status(request) == "pending"
    })
}

/// `restartContinuationRun`: the run a restart cut short that should continue, if any.
pub fn continuation_run(projection: &Projection, now: i64) -> Option<Record> {
    let run = projection
        .runs
        .iter()
        .filter(|run| status(run) != "queued" && !never_started(run))
        .fold(None::<&Record>, |latest, run| match latest {
            Some(latest) if !ran_after(run, latest) => Some(latest),
            _ => Some(run),
        })?;
    let prepared = status(run) == "starting" && run.contains_key("restartContinuationOfRunId");
    let settled = matches!(status(run), "completed" | "waiting");
    if status(run) != "running" && !prepared && !settled {
        return None;
    }
    if continuation_blocked(projection, run, now, settled) {
        return None;
    }
    let live_turn_required = !prepared && !settled;
    if projection.thread.get("providerInstanceId") != run.get("providerInstanceId") {
        return None;
    }
    let provider_thread = projection
        .provider_threads
        .iter()
        .find(|thread| thread.get("id") == run.get("providerThreadId"))?;
    let native = &provider_thread["nativeThreadRef"];
    if provider_thread.get("appThreadId") != projection.thread.get("id")
        || !provider_thread
            .get("ownerNodeId")
            .is_none_or(Value::is_null)
        || provider_thread.get("providerInstanceId") != run.get("providerInstanceId")
        || native["nativeId"].is_null()
        || native["strength"] != "strong"
        || native["driver"] != provider_thread["driver"]
        || (live_turn_required && status(provider_thread) != "active")
        || matches!(status(provider_thread), "closed" | "archived")
    {
        return None;
    }
    let session = projection
        .sessions
        .iter()
        .find(|session| session.get("id") == provider_thread.get("providerSessionId"))?;
    if session.get("providerInstanceId") != run.get("providerInstanceId")
        || session.get("driver") != provider_thread.get("driver")
        || (!prepared && matches!(status(session), "stopped" | "error"))
    {
        return None;
    }
    // Settled runs continue only for work they wait on, and need a live session so stale
    // crash records cannot wake them.
    if settled {
        return has_open_awaited_work(projection, provider_thread).then(|| run.clone());
    }
    if live_turn_required
        && !projection.provider_turns.iter().any(|turn| {
            turn.get("providerThreadId") == provider_thread.get("id")
                && turn.get("runAttemptId") == run.get("activeAttemptId")
                && status(turn) == "running"
        })
    {
        return None;
    }
    Some(run.clone())
}

/// `cancelledItem`.
pub fn cancelled_item(item: &Record, now: &str) -> Record {
    let mut out = item.clone();
    if text(item, "type") == Some("secret_request") && text(item, "secretStatus") == Some("pending")
    {
        out.insert("status".into(), json!("cancelled"));
        out.insert("secretStatus".into(), json!("cancelled"));
    } else {
        if out.contains_key("streaming") {
            out.insert("streaming".into(), json!(false));
        }
        out.insert("status".into(), json!("cancelled"));
    }
    out.insert("completedAt".into(), json!(now));
    out.insert("updatedAt".into(), json!(now));
    out
}

/// The restart continuation effect of a run.
pub fn continuation_id(run_id: &str) -> String {
    format!("effect:restart-continuation:{run_id}")
}

/// The continuation effect a continuing run replaces, whose request is read: that of the run it
/// continues, unless the run already settled.
pub fn replaced_continuation(run: &Record) -> Option<String> {
    let previous = text(run, "restartContinuationOfRunId")?;
    (!matches!(status(run), "completed" | "waiting")).then(|| continuation_id(previous))
}

/// The effect that continues `run`, which `continuation_run` named. `previous` is the request of
/// the effect it replaces (`replaced_continuation`), so the count of process losses carries on.
pub fn continuation_effect(run: &Record, previous: Option<&Value>) -> Effect {
    let run_id = text(run, "id").unwrap_or_default();
    let mut process_loss_count = 1;
    if let Some(request) = previous
        && request["type"] == "provider-runtime.continue"
    {
        process_loss_count += request["processLossCount"].as_i64().unwrap_or(0);
    }
    Effect {
        id: continuation_id(run_id),
        request: json!({
            "type": "provider-runtime.continue",
            "sourceRunId": run_id,
            "processLossCount": process_loss_count,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(value: Value) -> Record {
        value.as_object().unwrap().clone()
    }

    fn projection(thread: Value, runs: Vec<Value>, items: Vec<Value>) -> Projection {
        Projection {
            thread: record(thread),
            runs: runs.into_iter().map(record).collect(),
            items: items.into_iter().map(record).collect(),
            ..Projection::default()
        }
    }

    fn native_subagent_item(run: Value) -> Value {
        json!({ "type": "subagent", "origin": "provider_native", "status": "running", "runId": run, "providerThreadId": "pt-child" })
    }

    #[test]
    fn a_native_subagent_cut_with_its_run_is_noted_on_that_run() {
        let run = json!({ "id": "run-1", "ordinal": 1, "status": "running", "providerThreadId": "pt-1", "startedAt": "2026-12-01T00:00:00.000Z" });
        let mut item = native_subagent_item(json!("run-1"));
        item["id"] = json!("item-1");
        item["title"] = json!("Survey");
        let projection = projection(
            json!({ "lineage": { "relationshipToParent": null } }),
            vec![run],
            vec![item],
        );
        let mut lost = LostWork::default();
        lost.record_item(&projection.items[0], &projection);
        assert_eq!(lost.by_thread.len(), 1);
        let (provider_thread, work) = &lost.by_thread[0];
        assert_eq!(provider_thread, "pt-1");
        assert_eq!(work[0]["label"], "Survey");
        let noted = restart_note::latest_started_run(&projection.runs, provider_thread);
        assert_eq!(noted.map(|run| &run["id"]), Some(&json!("run-1")));
    }

    #[test]
    fn a_completed_run_continues_only_for_work_it_waited_on() {
        let mut projection = projection(
            json!({ "lineage": { "relationshipToParent": null } }),
            Vec::new(),
            Vec::new(),
        );
        let mut provider_thread = record(json!({
            "id": "pt-1", "ownerNodeId": null,
            "pendingBackgroundTasks": [{ "taskId": "b2u", "kind": "command", "description": "cargo build" }],
        }));
        projection.provider_threads.push(provider_thread.clone());
        assert!(!has_open_awaited_work(&projection, &provider_thread));
        provider_thread["pendingBackgroundTasks"][0]["awaited"] = json!(true);
        assert!(has_open_awaited_work(&projection, &provider_thread));
    }

    #[test]
    fn a_native_subagents_thread_is_recovered() {
        // Its work runs under runless root turns, so no run of the thread records it.
        let projection = projection(
            json!({ "lineage": { "relationshipToParent": "subagent" }, "creationSource": "provider" }),
            Vec::new(),
            vec![
                json!({ "type": "command_execution", "status": "running", "runId": null, "providerThreadId": "pt-child" }),
            ],
        );
        assert_eq!(unported(&projection, &[]), None);
    }

    #[test]
    fn a_delegated_child_thread_is_left_as_it_is() {
        let projection = projection(
            json!({ "lineage": { "relationshipToParent": "subagent" }, "creationSource": "mcp" }),
            Vec::new(),
            Vec::new(),
        );
        assert_eq!(
            unported(&projection, &[]),
            Some("a delegated subagent thread")
        );
    }
}
