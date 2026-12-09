//! Background work and the wakes it brings (`pendingBackgroundTasksByNativeThread`,
//! `wakeBuffers`, `offerWakeContinuation`).
//!
//! Commands Claude runs in the background and its background subagents show on the provider
//! thread as pending work (`pendingBackgroundTasks`) while they run. When one finishes after its
//! turn ended, Claude Code starts a turn of its own: its frames are buffered, and the session
//! offers the server a continuation run. That run sends no prompt; it replays the buffer and
//! settles with the result Claude gave, carrying a notice of the work that finished.
//!
//! Monitors, scheduled wakeups, workflows and wakes absorbed into a user's turn come with later
//! steps.

use std::collections::HashSet;
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_provider::event::{ContinuationGuard, Dispatch, OfferGuard, ProviderEvent};
use tern_server_provider::notification::{Report, WorkKind, background_work_notification};
use tern_server_provider::{ids, schema};

use super::finalize::TurnEnd;
use super::state::State;
use super::{Session, now};
use crate::adapter::instance::DRIVER;
use crate::adapter::tool::{self, first_string_field};

/// `CLAUDE_WAKE_TURN_START_DEADLINE`: a continuation whose wake never opened a turn completes
/// after this.
pub(crate) const WAKE_TURN_START_DEADLINE: Duration = Duration::from_secs(120);

/// The session's background work and its wakes.
#[derive(Debug, Default)]
pub(crate) struct Wakes {
    /// Frames since the last turn settled (`wakeBuffers`' messages).
    pub buffer: Vec<Value>,
    /// The summary of the last task that finished in them (`wakeBuffers`' detail).
    pub detail: Option<String>,
    /// Work that finished, to name in the next continuation (`wakeReportsByNativeThread`).
    pub reports: Vec<(String, Report)>,
    /// The offer that is out, by generation (`requestedContinuations`).
    pub offered: Option<u64>,
    pub generation: u64,
    /// The thread and provider thread a continuation continues (`lastTurnRouteByNativeThread`).
    pub route: Option<(String, String)>,
    /// Background commands still running, oldest first (`pendingBackgroundTasksByNativeThread`).
    pub roster: Vec<Value>,
    /// Subagents Claude runs in the background (`backgroundedSubagentTaskIds`).
    pub backgrounded: HashSet<String>,
}

/// `claudeTaskOutcome`, as a report reads it.
fn report_outcome(status: Option<&str>) -> &'static str {
    match status {
        Some("completed") => "completed",
        Some("stopped") => "cancelled",
        _ => "failed",
    }
}

/// `isClaudeTurnStartMessage`.
fn is_turn_start(message: &Value) -> bool {
    message["type"] == "system" && message["subtype"] == "init"
}

/// `isClaudeEmptyTaskNotificationSuccess`: a task's lifecycle result. It can come before a
/// wake's own turn, and ends none.
fn is_empty_task_result(message: &Value) -> bool {
    message["type"] == "result"
        && message["origin"]["kind"] == "task-notification"
        && message["subtype"] == "success"
        && message["is_error"] != true
        && message["num_turns"] == 0
        && message["result"].as_str().is_some_and(str::is_empty)
}

/// `isClaudeRootTurnFrame`.
pub(crate) fn is_root_turn_frame(message: &Value) -> bool {
    is_turn_start(message)
        || (matches!(
            message["type"].as_str(),
            Some("user" | "assistant" | "stream_event")
        ) && message.get("parent_tool_use_id").is_none_or(Value::is_null))
}

impl Session {
    /// Background work a frame starts or ends, on the roster and in the reports. Returns
    /// whether the roster changed.
    pub(crate) fn read_background_work(&self, state: &mut State, message: &Value) -> bool {
        if message["type"] != "system" {
            return false;
        }
        let task_id = message["task_id"].as_str().unwrap_or_default();
        match message["subtype"].as_str() {
            Some("task_started") if message["task_type"] == "local_bash" => {
                if message["is_backgrounded"] != true
                    || state
                        .wakes
                        .roster
                        .iter()
                        .any(|task| task["taskId"] == task_id)
                {
                    return false;
                }
                let task = self.background_task(state, message);
                state.wakes.roster.push(task);
                true
            }
            Some("task_started") => {
                if message["is_backgrounded"] == true
                    && message["spawn_depth"].as_u64().unwrap_or(1) <= 1
                {
                    state.wakes.backgrounded.insert(task_id.to_owned());
                }
                false
            }
            Some("background_tasks_changed") => {
                let Some(listed) = message["tasks"].as_array() else {
                    return false;
                };
                let listed: HashSet<&str> = listed
                    .iter()
                    .filter_map(|entry| entry["task_id"].as_str())
                    .collect();
                let before = state.wakes.roster.len();
                state.wakes.roster.retain(|task| {
                    task["taskId"]
                        .as_str()
                        .is_some_and(|id| listed.contains(id))
                });
                before != state.wakes.roster.len()
            }
            Some("task_notification") => {
                let outcome = report_outcome(message["status"].as_str());
                if let Some(index) = state
                    .wakes
                    .roster
                    .iter()
                    .position(|task| task["taskId"] == task_id)
                {
                    let task = state.wakes.roster.remove(index);
                    let label = task["command"]
                        .as_str()
                        .or_else(|| task["description"].as_str())
                        .map(str::to_owned);
                    self.record_report(
                        state,
                        task_id,
                        Report {
                            kind: WorkKind::Command,
                            label,
                            outcome,
                            child_thread_id: None,
                            exit_code: None,
                        },
                    );
                    return true;
                }
                if state.wakes.backgrounded.remove(task_id) {
                    let subagent = state.subagents.get(task_id);
                    let report = Report {
                        kind: WorkKind::Subagent,
                        label: subagent
                            .and_then(|subagent| subagent.task["title"].as_str())
                            .map(str::to_owned),
                        outcome,
                        child_thread_id: subagent.map(|subagent| subagent.child_thread_id.clone()),
                        exit_code: None,
                    };
                    self.record_report(state, task_id, report);
                }
                false
            }
            _ => false,
        }
    }

    /// `recordWakeReport`: work that finished while no turn ran is named by the wake it brings.
    /// A turn that runs reads the work's end itself.
    fn record_report(&self, state: &mut State, task_id: &str, report: Report) {
        if state.active_turn.is_some() {
            return;
        }
        state.wakes.reports.retain(|(id, _)| id != task_id);
        state.wakes.reports.push((task_id.to_owned(), report));
    }

    /// `claudePendingBackgroundTask` with `backgroundTaskLaunch`: a background command as the
    /// provider thread lists it, with the call that launched it.
    fn background_task(&self, state: &State, message: &Value) -> Value {
        let mut task = json!({
            "taskId": message["task_id"],
            "kind": "command",
        });
        if let Some(description) = message["description"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
        {
            task["description"] = json!(description);
        }
        let Some(tool_use_id) = message["tool_use_id"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            return task;
        };
        task["nativeItemId"] = json!(tool_use_id);
        let launch = state
            .active_turn
            .as_ref()
            .and_then(|turn| turn.tool_calls.get(tool_use_id))
            .or_else(|| state.subagent_tool_calls.get(tool_use_id));
        if let Some(launch) = launch
            && launch.classification.item_type == tool::ItemType::CommandExecution
            && let Some(command) = first_string_field(&launch.input, &["command"])
        {
            let source = match &launch.place {
                super::state::Place::Turn => state
                    .active_turn
                    .as_ref()
                    .map(|turn| turn.thread_id().to_owned()),
                super::state::Place::Child { thread_id, .. } => Some(thread_id.clone()),
            };
            task["command"] = json!(command);
            task["itemId"] = json!(ids::provider_item(DRIVER, &launch.native_item_id));
            if let Some(source) = source {
                task["sourceThreadId"] = json!(source);
            }
        }
        task
    }

    /// `emitRosterUpdate`: the provider thread with the work still running.
    pub(crate) fn emit_roster(&self, state: &mut State) {
        let (mut thread, status, native) = match state.active_turn.as_ref() {
            Some(turn) => {
                let thread = turn.input["providerThread"]
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                let status = match thread.get("status").and_then(Value::as_str) {
                    Some("idle") | None => "active".to_owned(),
                    Some(status) => status.to_owned(),
                };
                (thread, status, turn.native_thread_id.clone())
            }
            None => {
                let Some(native) = state.live_native_thread.clone() else {
                    return;
                };
                let Some(thread) = state.last_provider_thread.get(&native).cloned() else {
                    return;
                };
                (thread, "idle".to_owned(), native)
            }
        };
        thread.insert("providerSessionId".into(), json!(self.provider_session_id));
        thread.insert("status".into(), json!(status));
        thread.insert("pendingBackgroundTasks".into(), json!(state.wakes.roster));
        thread.insert("updatedAt".into(), json!(now()));
        state.last_provider_thread.insert(native, thread.clone());
        self.emit(ProviderEvent::ProviderThreadUpdated {
            driver: DRIVER.into(),
            provider_thread: schema::ordered(&thread, schema::PROVIDER_THREAD),
            pending_background_work: Some(!state.wakes.reports.is_empty()),
            session_scoped: None,
            retained_native_turn_ids: None,
        });
    }

    /// A frame of the live query while no turn runs: a subagent's goes to its child thread, and
    /// one that says Claude woke up is buffered for a continuation (`bufferWakeMessage`).
    pub(crate) fn read_idle_frame(&self, state: &mut State, message: &Value) {
        // A background subagent keeps working after its turn ended.
        if let Some(parent) = tool::parent_tool_use_id(message)
            && self.subagent_task_of(state, parent).is_some()
        {
            self.read_subagent_frame(state, message);
            return;
        }
        let kind = message["type"].as_str().unwrap_or_default();
        let subtype = message["subtype"].as_str().unwrap_or_default();
        let task_id = message["task_id"].as_str().unwrap_or_default();
        let notification = kind == "system" && subtype == "task_notification";
        let background_command = notification
            && state
                .wakes
                .roster
                .iter()
                .any(|task| task["taskId"] == task_id);
        let background_subagent = notification
            && !background_command
            && (state.wakes.backgrounded.contains(task_id)
                || state
                    .subagents
                    .get(task_id)
                    .is_some_and(|subagent| subagent.status() == "running"));
        if self.read_background_work(state, message) {
            self.emit_roster(state);
        }
        if notification {
            // The subagent's row ends now; the continuation tells the root.
            self.read_task_frame(state, message);
        }
        let subagent_started =
            kind == "system" && subtype == "task_started" && message["task_type"] != "local_bash";
        let evidence = background_command
            || background_subagent
            || subagent_started
            || is_turn_start(message)
            || matches!(kind, "assistant" | "user" | "result" | "rate_limit_event");
        if !evidence {
            return;
        }
        if notification
            && let Some(summary) = message["summary"].as_str().filter(|text| !text.is_empty())
        {
            state.wakes.detail = Some(summary.to_owned());
        }
        state.wakes.buffer.push(message.clone());
        // A continuation opens once a root frame or a result proves Claude woke up; a
        // background child's frames stream while the root is idle.
        let notified = state
            .wakes
            .buffer
            .iter()
            .any(|entry| entry["type"] == "system" && entry["subtype"] == "task_notification");
        let woke = background_subagent
            || is_turn_start(message)
            || (kind == "result" && !is_empty_task_result(message))
            || (notified
                && matches!(kind, "assistant" | "user")
                && tool::parent_tool_use_id(message).is_none());
        if woke {
            self.offer_wake(state);
        }
    }

    /// `offerWakeContinuation`: asks the server for a run to show what Claude did on its own.
    fn offer_wake(&self, state: &mut State) {
        if state.wakes.offered.is_some() {
            return;
        }
        let Some((thread_id, provider_thread_id)) = state.wakes.route.clone() else {
            tracing::warn!(
                provider_session_id = self.provider_session_id,
                "Claude woke up on a thread tern never ran a turn on"
            );
            return;
        };
        state.wakes.generation += 1;
        let generation = state.wakes.generation;
        state.wakes.offered = Some(generation);
        let reports: Vec<Report> = std::mem::take(&mut state.wakes.reports)
            .into_iter()
            .map(|(_, report)| report)
            .collect();
        let mut request = json!({
            "threadId": thread_id,
            "providerThreadId": provider_thread_id,
            "driver": DRIVER,
            "detail": state.wakes.detail,
        });
        if let Some(notification) = background_work_notification(&reports) {
            request["notification"] = notification;
        }
        tracing::info!(thread_id, provider_thread_id, "Claude woke up on its own");
        self.offer(
            request,
            OfferGuard(Arc::new(WakeGuard {
                session: self.this.clone(),
                generation,
            })),
        );
    }

    /// The continuation run started: it replays what Claude did since the last turn, and ends
    /// with the result Claude gave. With nothing buffered it completes at once; with no result
    /// yet it waits for the live frames, and completes if Claude never opens the turn.
    pub(crate) fn drain_wake(&self, state: &mut State, number: u64) {
        state.wakes.offered = None;
        let buffered = std::mem::take(&mut state.wakes.buffer);
        state.wakes.detail = None;
        if buffered.is_empty() {
            self.finalize_turn(state, TurnEnd::Completed, None, None, None);
            return;
        }
        // Results go last, so a later frame is not buffered again; a task's lifecycle result
        // ends nothing.
        let last_result = buffered
            .iter()
            .rposition(|entry| entry["type"] == "result" && !is_empty_task_result(entry));
        for (index, entry) in buffered.iter().enumerate() {
            if Some(index) == last_result || entry["type"] == "result" {
                continue;
            }
            self.route_frame(state, number, entry, None);
        }
        if let Some(index) = last_result {
            self.route_frame(state, number, &buffered[index], None);
            return;
        }
        let Some(provider_turn_id) = state
            .active_turn
            .as_ref()
            .map(|turn| turn.provider_turn_id.clone())
        else {
            return;
        };
        let session = self.this.clone();
        tokio::spawn(async move {
            tokio::time::sleep(WAKE_TURN_START_DEADLINE).await;
            let Some(session) = session.upgrade() else {
                return;
            };
            let mut state = session.lock();
            let open = state.active_turn.as_ref().is_some_and(|turn| {
                turn.provider_turn_id == provider_turn_id && !turn.wake_started && !turn.interrupted
            });
            if open {
                tracing::warn!(provider_turn_id, "Claude's wake never opened a turn");
                session.finalize_turn(&mut state, TurnEnd::Completed, None, None, None);
            }
        });
    }
}

/// An offer's callbacks (`clearIfCurrent`, `dispatchIfCurrent`), kept for the server.
struct WakeGuard {
    session: Weak<Session>,
    generation: u64,
}

impl WakeGuard {
    fn current(&self, session: &Session) -> bool {
        session.lock().wakes.offered == Some(self.generation)
    }

    fn clear(&self, session: &Session) {
        let mut state = session.lock();
        if state.wakes.offered == Some(self.generation) {
            state.wakes.offered = None;
        }
    }
}

impl ContinuationGuard for WakeGuard {
    fn clear_if_current(&self) {
        if let Some(session) = self.session.upgrade() {
            self.clear(&session);
        }
    }

    fn dispatch_if_current(
        &self,
        dispatch: Dispatch,
    ) -> BoxFuture<'static, Option<Result<(), String>>> {
        let guard = WakeGuard {
            session: self.session.clone(),
            generation: self.generation,
        };
        Box::pin(async move {
            let session = guard.session.upgrade()?;
            if !guard.current(&session) {
                return None;
            }
            // The offer stays out until the run starts, so later frames make no other.
            let dispatched = dispatch.await;
            if dispatched.is_err() {
                guard.clear(&session);
            }
            Some(dispatched)
        })
    }
}
