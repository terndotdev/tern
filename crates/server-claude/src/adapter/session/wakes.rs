//! Background work and the wakes it brings (`pendingBackgroundTasksByNativeThread`,
//! `wakeBuffers`, `offerWakeContinuation`).
//!
//! Commands Claude runs in the background and its background subagents show on the provider
//! thread as pending work (`pendingBackgroundTasks`) while they run. When one finishes after its
//! turn ended, Claude Code starts a turn of its own: its frames are buffered, and the session
//! offers the server a continuation run. That run sends no prompt; it replays the buffer and
//! settles with the result Claude gave, carrying a notice of the work that finished.
//!
//! A command that only sleeps is waited on (`awaited`), as a subagent is, and a command whose end
//! wakes Claude stays listed until the wake carries it. It leaves the list without one when the
//! server drops the offer (`retire_wake`), when the process that ran it is gone
//! (`end_process_work`), and when no wake comes in time (`watch_ended_work`), so a thread never
//! waits on work that nothing will report.
//!
//! Monitors, scheduled wakeups, workflows and wakes absorbed into a user's turn come with later
//! steps.

use std::collections::HashSet;
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tern_server_provider::event::{ContinuationGuard, Dispatch, OfferGuard};
use tern_server_provider::notification::{Report, WorkKind, background_work_notification};
use tern_server_provider::{ids, schema};
use tokio::task::AbortHandle;

use super::finalize::TurnEnd;
use super::state::State;
use super::{Session, now};
use crate::adapter::instance::DRIVER;
use crate::adapter::timer::is_sleep_timer;
use crate::adapter::tool::{self, first_string_field};

/// `CLAUDE_WAKE_TURN_START_DEADLINE`: a continuation whose wake never opened a turn completes
/// after this, and an idle thread stops listing a command that ended without a wake.
pub(crate) const WAKE_TURN_START_DEADLINE: Duration = Duration::from_secs(120);

/// Where the last turn ran, which a continuation continues.
#[derive(Debug, Clone)]
pub(crate) struct Route {
    pub thread_id: String,
    pub provider_thread_id: String,
    pub native_thread_id: String,
}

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
    /// What a continuation continues (`lastTurnRouteByNativeThread`).
    pub route: Option<Route>,
    /// Background commands still running, oldest first (`pendingBackgroundTasksByNativeThread`).
    pub roster: Vec<Value>,
    /// The live query that reported the roster.
    roster_query: Option<u64>,
    /// Subagents Claude runs in the background (`backgroundedSubagentTaskIds`).
    pub backgrounded: HashSet<String>,
    /// The call each command started from, oldest first, so one Claude moves to the background
    /// later still names it (`toolUseIdsByTaskId`).
    pub tool_use_ids: Vec<(String, String)>,
    /// Commands as last listed, oldest first, so a wake names one the roster dropped
    /// (`lastKnownOpaqueTasks`).
    pub known: Vec<Value>,
    /// Commands the agent waits on, such as a timer (`awaitedBackgroundTasksByNativeThread`).
    pub awaited: HashSet<String>,
    /// Commands whose end wakes Claude (`wakeEligibleBackgroundTasksByNativeThread`). It
    /// outlives a roster that empties before the command's notification comes.
    pub eligible: HashSet<String>,
    /// Commands whose end a buffered wake carries
    /// (`opaqueBackgroundTaskReplayTombstonesByNativeThread`).
    pub tombstones: HashSet<String>,
    /// The wait for the wakes the thread's ended commands are owed.
    ended_watch: Option<AbortHandle>,
}

/// How many commands the session remembers past the roster.
const REMEMBERED_TASKS: usize = 64;

/// Sets `key` in a list kept in insertion order, dropping the oldest past
/// [`REMEMBERED_TASKS`], as a bounded `Map` does.
fn remember<T>(list: &mut Vec<(String, T)>, key: &str, value: T) {
    match list.iter_mut().find(|(id, _)| id == key) {
        Some(entry) => entry.1 = value,
        None => list.push((key.to_owned(), value)),
    }
    if list.len() > REMEMBERED_TASKS {
        list.drain(..list.len() - REMEMBERED_TASKS);
    }
}

impl Wakes {
    /// Whether Claude works between turns: a subagent in the background, or on its own in a
    /// turn the server has not continued yet. A command left running is not Claude's work.
    pub(super) fn working(&self) -> bool {
        !self.backgrounded.is_empty() || self.offered.is_some()
    }

    fn tool_use_id(&self, task_id: &str) -> Option<&str> {
        self.tool_use_ids
            .iter()
            .find(|(id, _)| id == task_id)
            .map(|(_, tool_use_id)| tool_use_id.as_str())
    }

    /// `rememberOpaqueTasks`.
    fn remember_tasks(&mut self, tasks: &[Value]) {
        for task in tasks {
            let Some(task_id) = task["taskId"].as_str() else {
                continue;
            };
            match self
                .known
                .iter_mut()
                .find(|known| known["taskId"] == task_id)
            {
                Some(known) => *known = task.clone(),
                None => self.known.push(task.clone()),
            }
        }
        if self.known.len() > REMEMBERED_TASKS {
            self.known.drain(..self.known.len() - REMEMBERED_TASKS);
        }
    }

    /// `isKnownOpaqueBackgroundTaskOnNativeThread`.
    pub(crate) fn is_known(&self, task_id: &str) -> bool {
        self.roster.iter().any(|task| task["taskId"] == task_id)
            || self.eligible.contains(task_id)
            || self.tombstones.contains(task_id)
    }

    /// `claudePendingBackgroundTasksFromRoster`: the roster, with the work the agent waits on
    /// marked.
    fn published(&self) -> Vec<Value> {
        self.roster
            .iter()
            .map(|task| {
                let mut task = task.clone();
                if task["taskId"]
                    .as_str()
                    .is_some_and(|id| self.awaited.contains(id))
                {
                    task["awaited"] = json!(true);
                }
                task
            })
            .collect()
    }

    /// `clearPendingBackgroundTasksForNativeThread` with the wake marks: a turn that ends
    /// without completing takes its background work with it.
    pub(crate) fn forget_background_work(&mut self) {
        self.roster.clear();
        self.roster_query = None;
        self.awaited.clear();
        self.eligible.clear();
        self.tombstones.clear();
    }

    fn own_roster(&mut self, query: Option<u64>) {
        if self.roster_query != query {
            self.forget_background_work();
            self.roster_query = query;
        }
    }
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
    /// `awaitBackgroundTasks`: update the live query's task marks and publish the resulting
    /// roster under the same lock that reads Claude's task frames.
    pub(crate) fn await_background_tasks(&self, input: &Value) -> Value {
        let thread = &input["providerThread"];
        let native = thread["nativeThreadRef"]["nativeId"].as_str();
        let waiting = input["awaited"] == true;
        let mut state = self.lock();
        let Some(query) = native
            .and_then(|native| state.live_query_for(native))
            .filter(|query| Some(query.number) == state.wakes.roster_query)
        else {
            return json!({ "matched": [] });
        };
        let native = &query.native_thread_id;
        let provider_thread_id = thread["id"].as_str();
        let owns_thread = state.active_turn.as_ref().map_or_else(
            || {
                state
                    .last_provider_thread
                    .get(native)
                    .and_then(|last| last.get("id"))
                    .and_then(Value::as_str)
                    .is_some_and(|id| Some(id) == provider_thread_id)
            },
            |turn| {
                &turn.native_thread_id == native
                    && Some(turn.provider_thread_id()) == provider_thread_id
            },
        );
        if !owns_thread {
            return json!({ "matched": [] });
        }
        let mut seen = HashSet::new();
        let matched = input["taskIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|id| {
                seen.insert(*id) && state.wakes.roster.iter().any(|task| task["taskId"] == *id)
            })
            .collect::<Vec<_>>();
        for id in &matched {
            if waiting {
                state.wakes.awaited.insert((*id).to_owned());
            } else {
                state.wakes.awaited.remove(*id);
            }
        }
        if !matched.is_empty() {
            self.emit_roster(&mut state);
        }
        json!({ "matched": matched })
    }

    /// `applyBackgroundTaskRosterMessage`: background work a frame starts or ends, on the
    /// roster and in the reports. Returns whether the roster is to be published again.
    pub(crate) fn read_background_work(&self, state: &mut State, message: &Value) -> bool {
        if message["type"] != "system" {
            return false;
        }
        let task_id = message["task_id"].as_str().unwrap_or_default();
        match message["subtype"].as_str() {
            Some("background_tasks_changed") => {
                let Some(listed) = message["tasks"].as_array() else {
                    return false;
                };
                state
                    .wakes
                    .own_roster(state.live.as_ref().map(|query| query.number));
                let tasks: Vec<Value> = listed
                    .iter()
                    .filter_map(|entry| self.listed_task(state, entry))
                    .collect();
                Self::replace_roster(state, tasks);
                true
            }
            Some("task_started") if message["task_type"] == "local_bash" => {
                let tool_use_id = message["tool_use_id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|id| !id.is_empty());
                // A foreground command can move to the background later, so every call counts.
                if let Some(tool_use_id) = tool_use_id {
                    remember(
                        &mut state.wakes.tool_use_ids,
                        task_id,
                        tool_use_id.to_owned(),
                    );
                }
                if message["is_backgrounded"] == false {
                    return false;
                }
                state
                    .wakes
                    .own_roster(state.live.as_ref().map(|query| query.number));
                let task = self.background_task(state, task_id, message, tool_use_id);
                Self::upsert_roster(state, task);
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
            Some("task_notification") => {
                state.wakes.tool_use_ids.retain(|(id, _)| id != task_id);
                let outcome = report_outcome(message["status"].as_str());
                if state.wakes.eligible.contains(task_id) {
                    // Read before the notification clears the task (`opaqueTaskWakeReport`).
                    let label = state
                        .wakes
                        .roster
                        .iter()
                        .chain(&state.wakes.known)
                        .find(|task| task["taskId"] == task_id)
                        .and_then(|task| task["description"].as_str())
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
                } else if state.wakes.backgrounded.remove(task_id) {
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
                state.wakes.known.retain(|task| task["taskId"] != task_id);
                // A turn that runs carries the command's end itself.
                if state.active_turn.is_some() {
                    state.wakes.tombstones.remove(task_id);
                }
                state.wakes.eligible.remove(task_id);
                state.wakes.awaited.remove(task_id);
                let before = state.wakes.roster.len();
                state.wakes.roster.retain(|task| task["taskId"] != task_id);
                before != state.wakes.roster.len()
            }
            _ => false,
        }
    }

    /// `parseClaudeBackgroundTaskEntry` with its launch: an entry of `background_tasks_changed`.
    /// A command Claude moved to the background first shows here.
    fn listed_task(&self, state: &State, entry: &Value) -> Option<Value> {
        let task_id = entry["task_id"].as_str().filter(|id| !id.is_empty())?;
        if entry["task_type"] != "local_bash" {
            return None;
        }
        // A live task keeps its call after the bounded list forgets it.
        let tool_use_id = state.wakes.tool_use_id(task_id).or_else(|| {
            state
                .wakes
                .roster
                .iter()
                .find(|task| task["taskId"] == task_id)
                .and_then(|task| task["nativeItemId"].as_str())
        });
        Some(self.background_task(state, task_id, entry, tool_use_id))
    }

    /// `replacePendingBackgroundTasks`: the roster becomes the listed commands, each over what
    /// the session knew of it.
    fn replace_roster(state: &mut State, tasks: Vec<Value>) {
        let roster: Vec<Value> = tasks
            .into_iter()
            .map(|task| {
                let previous = state
                    .wakes
                    .roster
                    .iter()
                    .find(|previous| previous["taskId"] == task["taskId"]);
                match (previous.cloned(), task) {
                    (Some(Value::Object(mut merged)), Value::Object(task)) => {
                        merged.extend(task);
                        Value::Object(merged)
                    }
                    (_, task) => task,
                }
            })
            .collect();
        state.wakes.remember_tasks(&roster);
        let listed: HashSet<String> = roster
            .iter()
            .filter_map(|task| task["taskId"].as_str().map(str::to_owned))
            .collect();
        state.wakes.eligible.extend(listed.iter().cloned());
        state
            .wakes
            .awaited
            .retain(|task_id| listed.contains(task_id));
        state.wakes.roster = roster;
    }

    /// `upsertPendingBackgroundTask`: a command that started in the background. A timer the
    /// agent sleeps on is waited on, as a subagent is.
    fn upsert_roster(state: &mut State, task: Value) {
        let task_id = task["taskId"].as_str().unwrap_or_default().to_owned();
        let previous = state
            .wakes
            .roster
            .iter()
            .position(|previous| previous["taskId"] == task_id.as_str());
        let had_command = previous.is_some_and(|index| {
            state.wakes.roster[index]
                .get("command")
                .is_some_and(|command| !command.is_null())
        });
        if !had_command && task["command"].as_str().is_some_and(is_sleep_timer) {
            state.wakes.awaited.insert(task_id.clone());
        }
        state.wakes.remember_tasks(std::slice::from_ref(&task));
        match previous {
            Some(index) => state.wakes.roster[index] = task,
            None => state.wakes.roster.push(task),
        }
        state.wakes.eligible.insert(task_id);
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
    /// provider thread lists it, with the call that launched it. `frame` is the `task_started`
    /// frame or the roster's entry.
    fn background_task(
        &self,
        state: &State,
        task_id: &str,
        frame: &Value,
        tool_use_id: Option<&str>,
    ) -> Value {
        let mut task = serde_json::Map::new();
        if let Some(tool_use_id) = tool_use_id {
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
                task.insert("command".into(), json!(command));
                task.insert(
                    "itemId".into(),
                    json!(ids::provider_item(DRIVER, &launch.native_item_id)),
                );
                if let Some(source) = source {
                    task.insert("sourceThreadId".into(), json!(source));
                }
            }
        }
        task.insert("taskId".into(), json!(task_id));
        task.insert("kind".into(), json!("command"));
        if let Some(description) = frame["description"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
        {
            task.insert("description".into(), json!(description));
        }
        if let Some(parent) = frame["parent_task_id"]
            .as_str()
            .filter(|id| !id.trim().is_empty())
        {
            task.insert("parentTaskId".into(), json!(parent));
        }
        if let Some(tool_use_id) = tool_use_id {
            task.insert("nativeItemId".into(), json!(tool_use_id));
        }
        Value::Object(task)
    }

    /// `owedWakeTasksForNativeThread`: work the provider thread listed that ended into a wake
    /// not run yet. The thread keeps listing it until the wake carries it.
    fn owed_wake_tasks(state: &State, native_thread_id: &str) -> Vec<Value> {
        let mut owed: Vec<Value> = Vec::new();
        let previous = state
            .last_provider_thread
            .get(native_thread_id)
            .and_then(|thread| thread.get("pendingBackgroundTasks"))
            .and_then(Value::as_array);
        for task in previous.into_iter().flatten() {
            let Some(task_id) = task["taskId"].as_str() else {
                continue;
            };
            let listed = owed.iter().any(|owed| owed["taskId"] == task_id)
                || state
                    .wakes
                    .roster
                    .iter()
                    .any(|task| task["taskId"] == task_id);
            if !listed && state.wakes.is_known(task_id) {
                owed.push(task.clone());
            }
        }
        owed
    }

    /// The provider thread's `pendingBackgroundTasks`: the roster, then the work owed a wake.
    /// The flag says whether any is owed (`pendingBackgroundWork`).
    pub(crate) fn pending_background_tasks(
        state: &State,
        native_thread_id: &str,
    ) -> (Vec<Value>, bool) {
        let owed = Self::owed_wake_tasks(state, native_thread_id);
        let pending = !owed.is_empty();
        let tasks = state
            .wakes
            .published()
            .into_iter()
            .chain(owed)
            .map(|task| schema::pending_background_task(&task))
            .collect();
        (tasks, pending)
    }

    /// `emitRosterUpdate`: the provider thread with the work still running.
    pub(crate) fn emit_roster(&self, state: &mut State) {
        let (thread, native) = match state.active_turn.as_ref() {
            Some(turn) => {
                let thread = turn.input["providerThread"]
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                (thread, turn.native_thread_id.clone())
            }
            None => {
                // A wake dropped after its process exited still leaves the last turn's thread.
                let last_turn = state.wakes.route.as_ref();
                let native = state
                    .live_native_thread
                    .clone()
                    .or_else(|| last_turn.map(|route| route.native_thread_id.clone()));
                let Some(native) = native else {
                    return;
                };
                let Some(thread) = state.last_provider_thread.get(&native).cloned() else {
                    return;
                };
                (thread, native)
            }
        };
        let status = match thread.get("status").and_then(Value::as_str) {
            Some(status) if state.active_turn.is_some() && status != "idle" => status.to_owned(),
            _ if state.active_turn.is_some() => "active".to_owned(),
            _ => "idle".to_owned(),
        };
        self.emit_tasks(state, thread, native, &status);
    }

    /// Publishes `thread`, the provider thread on `native`, as `status` with the work it has now.
    fn emit_tasks(
        &self,
        state: &mut State,
        mut thread: Map<String, Value>,
        native: String,
        status: &str,
    ) {
        thread.insert("providerSessionId".into(), json!(self.provider_session_id));
        thread.insert("status".into(), json!(status));
        let (tasks, pending) = Self::pending_background_tasks(state, &native);
        thread.insert("pendingBackgroundTasks".into(), json!(tasks));
        Self::insert_goal(state, &mut thread, &native);
        thread.insert("updatedAt".into(), json!(now()));
        state
            .last_provider_thread
            .insert(native.clone(), thread.clone());
        self.emit_provider_thread(state, thread, Some(pending));
        self.watch_ended_work(state, native);
    }

    /// `resetBackgroundTaskStateForNativeThreadProcess`: the process that ran the commands of
    /// `native` is gone and can report none of them, so the thread stops listing them. Only what
    /// a wake on offer carries stays listed, until its run shows it.
    pub(crate) fn end_process_work(&self, state: &mut State, native: &str, status: &str) {
        let mut carried = std::mem::take(&mut state.wakes.tombstones);
        if state.wakes.offered.is_none() {
            carried.clear();
        }
        state.wakes.forget_background_work();
        state.wakes.tombstones = carried;
        let Some(thread) = state.last_provider_thread.get(native).cloned() else {
            return;
        };
        let listed = thread
            .get("pendingBackgroundTasks")
            .and_then(Value::as_array)
            .is_some_and(|tasks| !tasks.is_empty());
        if listed {
            self.emit_tasks(state, thread, native.to_owned(), status);
        }
    }

    /// Ended work stays listed for the wake that carries it, but Claude can end a command without
    /// telling the agent, tell it without a turn of its own, or tell it to a run that never
    /// starts. Once the thread sat idle for [`WAKE_TURN_START_DEADLINE`] it lists such work no
    /// more. A turn that runs then decides again as it ends.
    pub(crate) fn watch_ended_work(&self, state: &mut State, native: String) {
        if let Some(previous) = state.wakes.ended_watch.take() {
            previous.abort();
        }
        if state.active_turn.is_some() || Self::owed_wake_tasks(state, &native).is_empty() {
            return;
        }
        let session = self.this.clone();
        let watch = tokio::spawn(async move {
            tokio::time::sleep(WAKE_TURN_START_DEADLINE).await;
            let Some(session) = session.upgrade() else {
                return;
            };
            let mut state = session.lock();
            if state.active_turn.is_some() {
                return;
            }
            let Some(thread) = state.last_provider_thread.get(&native).cloned() else {
                return;
            };
            let ended: Vec<String> = Self::owed_wake_tasks(&state, &native)
                .iter()
                .filter_map(|task| task["taskId"].as_str().map(str::to_owned))
                .collect();
            tracing::warn!(?ended, "No wake came for background commands that ended");
            for task_id in &ended {
                state.wakes.eligible.remove(task_id);
                state.wakes.tombstones.remove(task_id);
            }
            session.emit_tasks(&mut state, thread, native, "idle");
        });
        state.wakes.ended_watch = Some(watch.abort_handle());
    }

    /// `retireOfferedWake`: the server takes no run for the offer, or the run ended before it
    /// started, so the thread stops listing the commands it would have shown. What Claude did
    /// stays buffered for a later wake.
    fn retire_wake(&self, state: &mut State) {
        state.wakes.offered = None;
        if !state.wakes.tombstones.is_empty() {
            state.wakes.tombstones.clear();
            self.emit_roster(state);
        }
        self.hold_home(state);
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
        let background_command = notification && state.wakes.eligible.contains(task_id);
        let background_subagent = notification
            && !background_command
            && (state.wakes.backgrounded.contains(task_id)
                || state
                    .subagents
                    .get(task_id)
                    .is_some_and(|subagent| subagent.status() == "running"));
        // The wake carries the command's end from here, so the thread lists the command until
        // the wake runs, and a repeated notification buffers nothing
        // (`consumeWakeEligibilityForBufferedNotification`). Reading the frame drops its
        // eligibility.
        if background_command {
            state.wakes.tombstones.insert(task_id.to_owned());
        }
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
            self.hold_home(state);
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
        self.hold_home(state);
    }

    /// `offerWakeContinuation`: asks the server for a run to show what Claude did on its own.
    fn offer_wake(&self, state: &mut State) {
        if state.wakes.offered.is_some() {
            return;
        }
        let Some(Route {
            thread_id,
            provider_thread_id,
            ..
        }) = state.wakes.route.clone()
        else {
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
        // The run carries every end the buffer holds, whatever Claude says of them in it.
        state.wakes.tombstones.clear();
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

/// An offer's callbacks (`clearIfCurrent`, `dispatchIfCurrent`, `onRunEndedWithoutStarting`),
/// kept for the server.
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
            session.retire_wake(&mut state);
        }
    }
}

impl ContinuationGuard for WakeGuard {
    fn clear_if_current(&self) {
        if let Some(session) = self.session.upgrade() {
            self.clear(&session);
        }
    }

    fn run_ended_without_starting(&self) {
        self.clear_if_current();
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
