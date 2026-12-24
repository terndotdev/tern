//! What a delegated task decides from the records it reads, ported from
//! `finalizeAppOwnedSubagentTask`, `planDelegatedCompletionDelivery`,
//! `finalizeDelegatedCompletionDelivery`, `disposeDelegatedCompletionCohort`,
//! `releaseFinishedDelegateSessions` and `dispatchDelegatedTaskRequest` in `Orchestrator.ts`, and `delegatedTaskProgress`,
//! `subagentResultForRun` and `subagentThreadTitle` in `subagentProjection.ts`.
//!
//! - **Progress** (`Child`, `Progress`): which of a child thread's runs, messages and child work
//!   belong to a task (`Child::for_task`), whether the task is still working or its result is
//!   ready, the run whose result it takes (`Child::progress`, `Child::task_progress`), the earlier
//!   runs a silent run reports (`Child::report_runs`) and whether a cancel covers a run
//!   (`cancel_covers`).
//! - **Delivery** (`plan_delivery`, through `Reads`): how the parent learns of a task that ended:
//!   claimed for a wake, waiting for the wake under way, left to the turn that waits on it, or
//!   disposed. The wake's text (`wake_detail`, `completion_text`) and the cohort, delivery, task
//!   and run shapes are here too.
//! - **Result** (`result_for_run`, through `ResultReads`): the text a task's run reports, with the
//!   message and turn item it came from, an earlier run's when a completed run said nothing.
//! - **Wake end and disposal** (`finish_wake`, `dispose_queued_wake`, `dispose_cohorts`, through
//!   `Reads`, and `runs_after`): what a wake run's end delivers and whom it wakes next, what
//!   cancelling a queued wake disposes, what Stop, an interrupt, archive and delete dispose of
//!   each cohort, and the runs a command's events leave.
//! - **Finalize** (`subagent_parent`, `finalize_task`, through `FinalizeReads`): which parent a
//!   child's tasks belong to, and what a task whose work is done writes: its result and status,
//!   its node, the parent's turn item, its delivery and the result's transfer.
//! - **Release and notice** (`release_run`, `release_plans`, `wake_notification`): which finished
//!   delegate's sessions are let go and how, and the notice a wake's turn item shows.
//! - **Request** (`request`, through `RequestReads`, and `subagent_thread_title`,
//!   `source_point_order`): the run a thread's agent delegates from, whether a request may
//!   delegate from it and what it writes, how a retry and a refusal are answered, and what
//!   `delegated_task` answers of a task's child records; the child thread's title and the order a
//!   transfer's source point is written in.
//! - **Follow** (`sweeps`, and `follow`): whether an event may have ended a delegated thread's
//!   work, which events end a wake or touch a child's task or sweep every thread at once, what a
//!   restart left of a wake, which runs have a wake to offer and whether one is due, which run
//!   read a result, and which children Stop reaches.
//! - **Commands** (`commands`, `cancel`, `followup`): what acknowledging, disposing and a wake
//!   policy decide, whether the calling session still owns its thread, which task a cancel ends,
//!   whether a retry replays it, what it stops and under which commands, and what it marks, and
//!   which task a message to a child continues and what recording it writes.
//!
//! `tern-server-threads` reads the records through `Reads`, `ResultReads`, `FinalizeReads`,
//! `FollowReads`, `CommandReads`, `FollowUpReads`, `OwnerReads` and `RequestReads`, decides the child's first
//! message against the thread the request creates, allocates the wake's message id, cancels a
//! queued wake run, and commits what comes back.

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::parse_millis;

use super::decide::{detach_effect, detached_event};
use super::plan::{Event, Plan};
use super::work::BoundSession;
use crate::turns::schemas;

pub mod cancel;
pub mod commands;
pub mod follow;
pub mod followup;
pub mod request;

pub type Record = Map<String, Value>;

/// `OrchestrationV2Subagent`'s fields in order.
pub const SUBAGENT: &[&str] = &[
    "id",
    "threadId",
    "runId",
    "parentNodeId",
    "origin",
    "createdBy",
    "driver",
    "providerInstanceId",
    "providerThreadId",
    "childThreadId",
    "remoteChild",
    "nativeTaskRef",
    "prompt",
    "title",
    "model",
    "modelSelection",
    "executedModel",
    "completionWake",
    "completionDelivery",
    "cancelledRunId",
    "status",
    "progress",
    "workflow",
    "result",
    "startedAt",
    "completedAt",
    "updatedAt",
];

/// `DELEGATED_RESULT_INLINE_BYTES`.
pub const RESULT_INLINE_BYTES: usize = 16_000;

/// A record's field, `null` when it has none (indexing a map panics on a missing key).
pub fn at<'a>(record: &'a Record, key: &str) -> &'a Value {
    record.get(key).unwrap_or(&Value::Null)
}

pub fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

pub fn millis(record: &Record, key: &str) -> Option<i64> {
    text(record, key).and_then(parse_millis)
}

/// A run's or item's ordinal, `0` when it has none.
pub fn ordinal(run: &Record) -> i64 {
    run.get("ordinal").and_then(Value::as_i64).unwrap_or(0)
}

/// `runRanAfter`: `run` ended after `other`, a run still going last.
pub fn ran_after(run: &Record, other: &Record) -> bool {
    let end = |run: &Record| millis(run, "completedAt").unwrap_or(i64::MAX);
    if end(run) == end(other) {
        ordinal(run) > ordinal(other)
    } else {
        end(run) > end(other)
    }
}

fn run_terminal(status: &str) -> bool {
    matches!(
        status,
        "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back"
    )
}

/// `isLiveRun`.
pub fn live(run: &Record) -> bool {
    matches!(
        text(run, "status"),
        Some("preparing" | "starting" | "running")
    )
}

/// `isTerminalDelegatedTaskStatus`.
pub fn task_terminal(task: &Record) -> bool {
    matches!(
        text(task, "status"),
        Some("completed" | "failed" | "cancelled" | "interrupted")
    )
}

fn task_active(task: &Record) -> bool {
    matches!(
        text(task, "status"),
        Some("pending" | "running" | "waiting")
    )
}

pub fn delivery_state(task: &Record) -> Option<&str> {
    task.get("completionDelivery")
        .and_then(|delivery| delivery["state"].as_str())
}

/// The delivery is settled: the parent read the result, the wake reached it, or it was disposed.
pub fn delivery_settled(task: &Record) -> bool {
    matches!(
        delivery_state(task),
        Some("acknowledged" | "delivered" | "disposed")
    )
}

/// `delegatedTaskTerminalStatus`.
pub fn terminal_status(status: &str) -> Option<&'static str> {
    match status {
        "completed" => Some("completed"),
        "failed" => Some("failed"),
        "cancelled" | "rolled_back" => Some("cancelled"),
        "interrupted" => Some("interrupted"),
        _ => None,
    }
}

/// `runOutcome`: a run whose restart cancelled awaited background work ended interrupted.
pub fn run_outcome(run: &Record) -> String {
    let status = text(run, "status").unwrap_or_default();
    let awaited = run
        .get("restartCancelledBackgroundWork")
        .and_then(Value::as_array)
        .is_some_and(|work| {
            work.iter().any(|work| {
                work["awaited"] == true
                    || !matches!(work["kind"].as_str(), Some("shell" | "monitor"))
            })
        });
    if matches!(status, "completed" | "cancelled") && awaited {
        "interrupted".to_owned()
    } else {
        status.to_owned()
    }
}

/// `subagentHoldsCompletion`.
fn holds_completion(task: &Record) -> bool {
    task_active(task)
        || (text(task, "status") != Some("idle")
            && matches!(delivery_state(task), Some("pending" | "claimed")))
}

/// `backgroundWorkHoldsCompletion` over a provider thread's pending tasks.
fn background_holds(provider_thread: &Record) -> bool {
    provider_thread
        .get("pendingBackgroundTasks")
        .and_then(Value::as_array)
        .is_some_and(|tasks| {
            tasks.iter().any(|task| {
                task["awaited"] == true
                    || matches!(task["kind"].as_str(), Some("subagent" | "background_task"))
            })
        })
}

/// `monitorUpdateRunIds`.
fn monitor_runs(messages: &[Record], runs: &[&Record]) -> Vec<String> {
    let updates: Vec<&Value> = messages
        .iter()
        .filter(|message| {
            at(message, "notification")["source"]["kind"] == "monitor"
                && at(message, "notification")["outcome"] == "updated"
        })
        .filter_map(|message| message.get("runId"))
        .collect();
    runs.iter()
        .filter(|run| {
            matches!(text(run, "status"), Some("completed" | "queued"))
                && run.get("id").is_some_and(|id| updates.contains(&id))
        })
        .filter_map(|run| text(run, "id").map(str::to_owned))
        .collect()
}

/// `delegatedTaskProgress`.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub working: bool,
    pub result_available: bool,
    pub only_awaits_user_run: bool,
    pub result_run: Option<Record>,
}

/// What a child thread holds that its task's progress reads.
#[derive(Debug, Clone)]
pub struct Child {
    pub thread: Thread,
    pub runs: Vec<Record>,
    /// Its user messages.
    pub messages: Vec<Record>,
    pub subagents: Vec<Record>,
    pub provider_threads: Vec<Record>,
}

impl Child {
    /// `delegatedTaskRuns`: only the original fork owns untagged runs. A completion
    /// wake belongs to the run that requested it, including chains of untagged wakes.
    pub fn for_task(mut self, task: &str) -> Self {
        let original = self
            .thread
            .get("forkedFrom")
            .is_some_and(|fork| fork["type"] == "node" && fork["nodeId"] == task);
        let mut owners = std::collections::HashMap::new();
        for run in &self.runs {
            if let (Some(id), Some(owner)) = (text(run, "id"), text(run, "delegatedTaskId")) {
                owners.insert(id.to_owned(), owner.to_owned());
            }
        }
        loop {
            let before = owners.len();
            for message in &self.messages {
                if let Some(id) = text(message, "runId")
                    && !owners.contains_key(id)
                    && let Some(parent) = at(message, "delegatedCompletion")["parentRunId"].as_str()
                    && let Some(owner) = owners.get(parent).cloned()
                {
                    owners.insert(id.to_owned(), owner);
                }
            }
            if owners.len() == before {
                break;
            }
        }
        let belongs = |id: &str| owners.get(id).map_or(original, |owner| owner == task);
        self.runs.retain(|run| text(run, "id").is_some_and(belongs));
        let ids: std::collections::HashSet<_> =
            self.runs.iter().filter_map(|run| text(run, "id")).collect();
        let holds = |id: Option<&str>| id.map_or(original, |id| ids.contains(id));
        self.messages.retain(|m| holds(text(m, "runId")));
        self.subagents.retain(|t| holds(text(t, "runId")));
        for provider in &mut self.provider_threads {
            if let Some(tasks) = provider
                .get_mut("pendingBackgroundTasks")
                .and_then(Value::as_array_mut)
            {
                tasks.retain(|t| holds(t["runId"].as_str()));
            }
        }
        self
    }

    /// `delegatedTaskResultRun`: execution takes precedence over queue order.
    /// A restart effect may still replace the apparent terminal result: `pending` answers
    /// whether a run's restart continuation is still pending, asked as `awaits_restart` does.
    pub fn task_progress<E>(
        &self,
        unsettled: bool,
        pending: impl FnMut(&str) -> Result<bool, E>,
    ) -> Result<Progress, E> {
        let mut progress = self.progress(unsettled);
        if self
            .runs
            .iter()
            .any(|run| text(run, "delegatedTaskId").is_some())
        {
            let awaited = |run: &&Record| {
                !(text(run, "status") == Some("queued") && at(run, "queueHeld") == true
                    || text(run, "status") == Some("cancelled") && at(run, "startedAt").is_null())
            };
            let selected = self
                .runs
                .iter()
                .filter(awaited)
                .max_by_key(|run| {
                    let priority = match text(run, "status") {
                        Some("preparing" | "starting" | "running" | "waiting") => 2,
                        Some("queued") => 1,
                        _ => 0,
                    };
                    (priority, ordinal(run))
                })
                .or_else(|| self.runs.last());
            progress.result_run = selected.cloned();
            progress.working =
                selected.is_none_or(|run| !run_terminal(text(run, "status").unwrap_or_default()));
            progress.result_available = !progress.working
                && !self.subagents.iter().any(holds_completion)
                && !self.provider_threads.iter().any(background_holds);
            progress.only_awaits_user_run = false;
        }
        if let Some(result) = &progress.result_run
            && self.awaits_restart(result, pending)?
        {
            progress.working = true;
            progress.only_awaits_user_run = false;
            progress.result_available = false;
        }
        Ok(progress)
    }

    /// Whether the result run, or a run that ended after it, waits on its restart continuation:
    /// `pending` is asked of each such run in order, until one is pending.
    pub fn awaits_restart<E>(
        &self,
        result: &Record,
        mut pending: impl FnMut(&str) -> Result<bool, E>,
    ) -> Result<bool, E> {
        for run in &self.runs {
            if (run.get("id") == result.get("id") || ran_after(run, result))
                && pending(text(run, "id").unwrap_or_default())?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `delegatedTaskProgress`; `unsettled`: a monitor-woken run that completed is the task's
    /// work, not an acknowledgement after its report.
    pub fn progress(&self, unsettled: bool) -> Progress {
        let candidates: Vec<&Record> = if unsettled {
            self.runs
                .iter()
                .filter(|run| text(run, "status") == Some("queued"))
                .collect()
        } else {
            self.runs.iter().collect()
        };
        let monitors = monitor_runs(&self.messages, &candidates);
        let work: Vec<&Record> = self
            .runs
            .iter()
            .filter(|run| {
                !text(run, "id").is_some_and(|id| monitors.iter().any(|monitor| monitor == id))
                    && text(run, "status") != Some("rolled_back")
            })
            .collect();
        let held =
            |run: &Record| text(run, "status") == Some("queued") && at(run, "queueHeld") == true;
        let active = work
            .iter()
            .any(|run| !run_terminal(text(run, "status").unwrap_or_default()) && !held(run));
        let user_runs: Vec<&Value> = self
            .messages
            .iter()
            .filter(|message| {
                at(message, "createdBy") == "user" && message.get("notification").is_none()
            })
            .filter_map(|message| message.get("runId").filter(|id| !id.is_null()))
            .collect();
        let awaits_user_run = work
            .iter()
            .any(|run| held(run) && run.get("id").is_some_and(|id| user_runs.contains(&id)));
        let children = self.subagents.iter().any(holds_completion)
            || self.provider_threads.iter().any(background_holds);
        let result_run = work
            .iter()
            .filter(|run| {
                run_terminal(text(run, "status").unwrap_or_default())
                    && (!at(run, "startedAt").is_null() || ordinal(run) == 1)
            })
            .copied()
            .reduce(|latest, run| if ran_after(run, latest) { run } else { latest })
            .cloned();
        let working = active || awaits_user_run || result_run.is_none();
        Progress {
            working,
            result_available: !working && !children,
            only_awaits_user_run: awaits_user_run && !active && result_run.is_some(),
            result_run,
        }
    }

    /// `progressAfterTurn`: a waiting run has ended its turn, so its task waits only on the work
    /// it left.
    pub fn progress_after_turn(&mut self) -> Progress {
        for run in &mut self.runs {
            if text(run, "status") == Some("waiting") {
                run.insert("status".into(), json!("completed"));
            }
        }
        self.progress(false)
    }

    /// `delegatedTaskReportRuns`: the same task's completed runs before `run`, latest first.
    pub fn report_runs(&self, run: &Record) -> Vec<Record> {
        if text(run, "status") != Some("completed") {
            return Vec::new();
        }
        let all: Vec<&Record> = self.runs.iter().collect();
        let monitors = monitor_runs(&self.messages, &all);
        let mut earlier: Vec<&Record> = self
            .runs
            .iter()
            .filter(|candidate| {
                candidate.get("id") != run.get("id")
                    && !at(candidate, "startedAt").is_null()
                    && text(candidate, "status") != Some("rolled_back")
                    && !text(candidate, "id").is_some_and(|id| monitors.iter().any(|m| m == id))
                    && ran_after(run, candidate)
            })
            .collect();
        earlier.sort_by(|a, b| {
            if ran_after(a, b) {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        });
        earlier
            .into_iter()
            .take_while(|candidate| {
                text(candidate, "status") == Some("completed")
                    && candidate.get("delegatedTaskId") == run.get("delegatedTaskId")
            })
            .cloned()
            .collect()
    }
}

/// `cancelCoversRun`: the cancel stopped this run, or a run after it that could never be a result.
pub fn cancel_covers(child: &Child, cancelled_run_id: Option<&str>, run: &Record) -> bool {
    let Some(cancelled_id) = cancelled_run_id else {
        return false;
    };
    if text(run, "id") == Some(cancelled_id) {
        return true;
    }
    let Some(cancelled) = child
        .runs
        .iter()
        .find(|candidate| text(candidate, "id") == Some(cancelled_id))
    else {
        return false;
    };
    if at(cancelled, "completedAt").is_null() {
        return false;
    }
    let never_result = at(cancelled, "startedAt").is_null()
        || (text(cancelled, "status") == Some("completed")
            && !monitor_runs(&child.messages, &[cancelled]).is_empty());
    never_result && ran_after(cancelled, run)
}

/// `delegatedCompletionWakeDetail`: each task's result inline, while they fit.
pub fn wake_detail(task_ids: &[String], tasks: &[Record]) -> String {
    let mut remaining = RESULT_INLINE_BYTES;
    task_ids
        .iter()
        .map(|task_id| {
            let task = tasks.iter().find(|task| text(task, "id") == Some(task_id));
            let thread = task
                .and_then(|task| text(task, "childThreadId"))
                .map(|child| format!(" in child thread {child}"))
                .unwrap_or_default();
            let title = task
                .and_then(|task| text(task, "title"))
                .map(|title| format!(" ({title})"))
                .unwrap_or_default();
            let state = match task {
                None => " reached a terminal state".to_owned(),
                Some(task) => format!(" [{}]", text(task, "status").unwrap_or_default()),
            };
            let label = format!("Delegated task {task_id}{title}{thread}{state}");
            if let Some(result) = task.and_then(|task| text(task, "result")) {
                let detail = format!("{label}:\n{result}");
                if detail.len() <= remaining {
                    remaining -= detail.len();
                    return detail;
                }
            }
            format!("{label}. Use task_status with taskId {task_id} to read the result.")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `delegatedCompletionText`: the wake's text as the continuation offers it.
pub fn completion_text(task_ids: &[String]) -> String {
    let list = task_ids.join(", ");
    if task_ids.len() == 1 {
        format!(
            "Delegated task {list} reached a terminal state. Use task_status with taskId {list} to read the result."
        )
    } else {
        format!(
            "Delegated tasks {list} reached terminal states. Use task_status with each taskId to read the results."
        )
    }
}

pub fn delivery_value(state: &str) -> Value {
    json!({ "state": state, "observedByRunId": null })
}

/// The task with `changes`, in the schema's order.
pub fn task_with(task: &Record, changes: &[(&str, Value)]) -> Record {
    schemas::with(task, changes, SUBAGENT)
}

/// The run with its cohort, in the schema's order.
pub fn run_with_cohort(run: &Record, cohort: Value) -> Record {
    schemas::with(run, &[("delegatedCompletion", cohort)], schemas::RUN)
}

/// A cohort in the schema's order.
pub fn cohort(
    disposition: &str,
    reopened: Option<&Value>,
    next_generation: i64,
    delivery: Value,
) -> Value {
    let mut cohort = Map::new();
    cohort.insert("disposition".into(), json!(disposition));
    if let Some(reopened) = reopened {
        cohort.insert("reopenedAfterStop".into(), reopened.clone());
    }
    cohort.insert("nextGeneration".into(), json!(next_generation));
    cohort.insert("delivery".into(), delivery);
    Value::Object(cohort)
}

pub fn delivery(generation: i64, message_id: &str, task_ids: &[String]) -> Value {
    json!({ "generation": generation, "messageId": message_id, "taskIds": task_ids })
}

pub fn task_ids_of(delivery: &Value) -> Vec<String> {
    delivery["taskIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn event(
    kind: &'static str,
    thread_id: &str,
    run_id: Option<&str>,
    node_id: Option<&str>,
    driver: Option<&str>,
    instance: Option<&str>,
    at: &str,
    payload: Record,
) -> Event {
    Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: run_id.map(str::to_owned),
        node_id: node_id.map(str::to_owned),
        driver: driver.map(str::to_owned),
        provider_instance_id: instance.map(str::to_owned),
        occurred_at: at.to_owned(),
        payload,
        ..Event::default()
    }
}

/// `subagent.updated` for a task, as the delivery code writes it (with its instance).
pub fn task_event(thread_id: &str, task: Record, at: &str) -> Event {
    event(
        "subagent.updated",
        thread_id,
        text(&task, "runId"),
        text(&task, "id"),
        text(&task, "driver"),
        text(&task, "providerInstanceId"),
        at,
        task.clone(),
    )
}

pub fn run_event(thread_id: &str, run: Record, at: &str) -> Event {
    event(
        "run.updated",
        thread_id,
        text(&run, "id"),
        text(&run, "rootNodeId"),
        None,
        text(&run, "providerInstanceId"),
        at,
        run.clone(),
    )
}

/// What a delivery, a wake's end and a disposal read of the parent's records, asked only when
/// the decision reaches it.
pub trait Reads {
    type Error;
    /// A thread's message.
    fn message(&mut self, thread_id: &str, message_id: &str)
    -> Result<Option<Record>, Self::Error>;
    /// A run by its id alone.
    fn run(&mut self, run_id: &str) -> Result<Option<Record>, Self::Error>;
    /// The thread's tasks, by id.
    fn tasks(&mut self, thread_id: &str) -> Result<Vec<Record>, Self::Error>;
    /// How many messages the thread has.
    fn message_count(&mut self, thread_id: &str) -> Result<i64, Self::Error>;
    /// A run of the thread.
    fn thread_run(&mut self, thread_id: &str, run_id: &str) -> Result<Option<Record>, Self::Error>;
    /// Whether the run's checkpoint capture is still pending or running.
    fn capturing(&mut self, run_id: &str) -> Result<bool, Self::Error>;
    /// The thread, `None` when it is missing or unreadable.
    fn thread(&mut self, thread_id: &str) -> Result<Option<Thread>, Self::Error>;
}

/// `planDelegatedCompletionDelivery`'s outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct DeliveryPlan {
    pub task: Record,
    pub parent_run: Option<Record>,
    pub message: Option<Record>,
    pub offer: bool,
}

/// `planDelegatedCompletionDelivery`: how the parent learns of `updated`, the task as it ends.
/// `allocate` names a new wake message from the thread and the message's ordinal.
pub fn plan_delivery<R: Reads>(
    reads: &mut R,
    parent: &Thread,
    parent_run: Option<&Record>,
    task: &Record,
    updated: Record,
    now: &str,
    allocate: impl FnOnce(&str, i64) -> String,
) -> Result<DeliveryPlan, R::Error> {
    let unchanged = |task: Record| DeliveryPlan {
        task,
        parent_run: None,
        message: None,
        offer: false,
    };
    if delivery_settled(&updated) {
        return Ok(unchanged(updated));
    }
    let current = parent_run
        .and_then(|run| run.get("delegatedCompletion"))
        .filter(|c| c.is_object());
    let Some(parent_run) = parent_run.filter(|_| {
        !parent.archived()
            && !parent.deleted()
            && current.is_none_or(|cohort| cohort["disposition"] == "open")
    }) else {
        return Ok(unchanged(task_with(
            &updated,
            &[("completionDelivery", delivery_value("disposed"))],
        )));
    };
    // A `settled_only` task is read by the wait that ends with its spawning turn.
    if text(task, "completionWake").unwrap_or("settled_only") == "settled_only" && live(parent_run)
    {
        return Ok(unchanged(updated));
    }
    let parent_id = parent.id();
    let task_id = text(task, "id").unwrap_or_default().to_owned();
    let claimed = task_with(
        &updated,
        &[("completionDelivery", delivery_value("claimed"))],
    );
    let current_delivery = current
        .map(|cohort| &cohort["delivery"])
        .filter(|d| d.is_object());
    if let (Some(cohort_now), Some(delivery_now)) = (current, current_delivery) {
        let message_id = delivery_now["messageId"].as_str().unwrap_or_default();
        let wake = reads.message(parent_id, message_id)?;
        let wake_run = match wake.as_ref().and_then(|wake| text(wake, "runId")) {
            Some(run_id) => reads.run(run_id)?,
            None => None,
        };
        let mut task_ids = task_ids_of(delivery_now);
        if !task_ids.contains(&task_id) {
            task_ids.push(task_id.clone());
        }
        let with_tasks = |task_ids: &[String]| {
            let mut next = cohort_now.clone();
            next["delivery"]["taskIds"] = json!(task_ids);
            run_with_cohort(parent_run, next)
        };
        return Ok(match wake_run {
            Some(wake_run)
                if text(&wake_run, "status") == Some("queued")
                    && text(&wake_run, "userMessageId") == Some(message_id) =>
            {
                let tasks = reads
                    .tasks(parent_id)?
                    .into_iter()
                    .map(|candidate| {
                        if text(&candidate, "id") == Some(&task_id) {
                            updated.clone()
                        } else {
                            candidate
                        }
                    })
                    .collect::<Vec<_>>();
                let message = wake.map(|mut wake| {
                    wake.insert("text".into(), json!(wake_detail(&task_ids, &tasks)));
                    wake.insert(
                        "delegatedCompletion".into(),
                        json!({
                            "parentRunId": at(parent_run, "id"),
                            "generation": delivery_now["generation"],
                            "taskIds": task_ids,
                        }),
                    );
                    wake.insert("updatedAt".into(), json!(now));
                    wake
                });
                DeliveryPlan {
                    task: claimed,
                    parent_run: Some(with_tasks(&task_ids)),
                    message,
                    offer: false,
                }
            }
            // The wake under way reserves the next one when it ends.
            Some(_) => unchanged(task_with(
                &updated,
                &[("completionDelivery", delivery_value("pending"))],
            )),
            None => DeliveryPlan {
                task: claimed,
                parent_run: Some(with_tasks(&task_ids)),
                message: None,
                offer: true,
            },
        });
    }
    let generation = current
        .and_then(|cohort| cohort["nextGeneration"].as_i64())
        .unwrap_or(1);
    let message_id = allocate(parent_id, reads.message_count(parent_id)? + 1);
    let next = cohort(
        "open",
        current.and_then(|cohort| cohort.get("reopenedAfterStop")),
        generation + 1,
        delivery(generation, &message_id, &[task_id]),
    );
    Ok(DeliveryPlan {
        task: claimed,
        parent_run: Some(run_with_cohort(parent_run, next)),
        message: None,
        offer: true,
    })
}

/// `delegatedCompletionPlanEvents`: the parent run and wake message a plan changed.
pub fn plan_events(parent: &Thread, plan: &DeliveryPlan, at: &str) -> Vec<Event> {
    let mut events = Vec::new();
    if let Some(run) = &plan.parent_run {
        events.push(run_event(parent.id(), run.clone(), at));
    }
    if let Some(message) = &plan.message {
        events.push(event(
            "message.updated",
            parent.id(),
            text(message, "runId"),
            text(message, "nodeId"),
            None,
            plan.parent_run
                .as_ref()
                .and_then(|run| text(run, "providerInstanceId"))
                .or(parent.provider_instance_id()),
            at,
            message.clone(),
        ));
    }
    events
}

/// What a run's result reads of the child thread's records, asked only when the result reaches
/// it.
pub trait ResultReads {
    type Error;
    /// The run's assistant messages, errors, notices and interrupt results, by ordinal.
    fn result_items(&mut self, thread_id: &str, run_id: &str) -> Result<Vec<Record>, Self::Error>;
    /// The run's assistant messages.
    fn assistant_messages(
        &mut self,
        thread_id: &str,
        run_id: &str,
    ) -> Result<Vec<Record>, Self::Error>;
    /// `subagentStopNotice`: the item that carries the provider's stop reason for a run.
    fn stop_notice(&mut self, thread_id: &str, run_id: &str)
    -> Result<Option<Record>, Self::Error>;
    /// The model the provider reported running for the attempt, from its latest provider turn.
    fn executed_model(
        &mut self,
        thread_id: &str,
        attempt_id: &str,
    ) -> Result<Option<String>, Self::Error>;
}

/// A run's result: its text, and the message and turn item it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    pub text: String,
    pub message_id: Option<String>,
    pub turn_item_id: Option<String>,
}

/// `resultOfRun`.
pub fn result_of_run<R: ResultReads>(
    reads: &mut R,
    thread_id: &str,
    run: &Record,
) -> Result<RunResult, R::Error> {
    let run_id = text(run, "id").unwrap_or_default();
    let status = text(run, "status").unwrap_or_default();
    let items = reads.result_items(thread_id, run_id)?;
    let item = items.iter().rfind(|item| {
        text(item, "type") == Some("assistant_message")
            && text(item, "text").is_some_and(|text| !text.trim().is_empty())
    });
    let mut messages = reads.assistant_messages(thread_id, run_id)?;
    messages.retain(|message| text(message, "text").is_some_and(|text| !text.trim().is_empty()));
    messages.sort_by_key(|message| {
        std::cmp::Reverse((
            millis(message, "updatedAt").unwrap_or(0),
            millis(message, "createdAt").unwrap_or(0),
        ))
    });
    let message = item
        .and_then(|item| {
            messages
                .iter()
                .find(|message| message.get("id") == item.get("messageId"))
        })
        .or(messages.first());
    let failure = (status == "failed")
        .then(|| {
            items
                .iter()
                .rfind(|item| text(item, "type") == Some("error"))
        })
        .flatten();
    let report = message
        .and_then(|message| text(message, "text"))
        .or_else(|| item.and_then(|item| text(item, "text")));
    let before_failure = match (failure, item) {
        (Some(failure), Some(item)) if ordinal(item) < ordinal(failure) => report,
        _ => None,
    };
    let body = match failure {
        Some(failure) => {
            let message = at(failure, "failure")["message"]
                .as_str()
                .unwrap_or_default();
            match before_failure {
                None => message.to_owned(),
                Some(report) => format!(
                    "{message}\n\nLast assistant message before the run failed:\n\n{report}"
                ),
            }
        }
        None => {
            let body = report.map(str::to_owned).unwrap_or_else(|| {
                if status == "completed" {
                    "Child task completed without an assistant result.".to_owned()
                } else {
                    format!("Child task ended with status {status}.")
                }
            });
            // `subagentStopNotice`: the provider's stop reason ends the result.
            match reads.stop_notice(thread_id, run_id)? {
                Some(notice) => {
                    format!("{body}\n\n{}", text(&notice, "message").unwrap_or_default())
                }
                None => body,
            }
        }
    };
    let executed =
        reads.executed_model(thread_id, text(run, "activeAttemptId").unwrap_or_default())?;
    let requested = at(run, "modelSelection")["model"]
        .as_str()
        .unwrap_or_default();
    let body = match executed {
        Some(executed) if executed != requested => format!(
            "Requested model {requested}; the provider reported running {executed}.\n\n{body}"
        ),
        _ => body,
    };
    Ok(RunResult {
        text: body,
        message_id: if failure.is_none() {
            message
                .and_then(|message| text(message, "id"))
                .or_else(|| item.and_then(|item| text(item, "messageId")))
                .map(str::to_owned)
        } else {
            None
        },
        turn_item_id: failure
            .or(item)
            .and_then(|item| text(item, "id"))
            .map(str::to_owned),
    })
}

/// `subagentResultForRun`: a completed run that said nothing reports what an earlier run of the
/// same task said.
pub fn result_for_run<R: ResultReads>(
    reads: &mut R,
    child: &Child,
    run: &Record,
) -> Result<RunResult, R::Error> {
    let thread_id = child.thread.id();
    let result = result_of_run(reads, thread_id, run)?;
    let run_id = text(run, "id").unwrap_or_default();
    let noticed = reads.stop_notice(thread_id, run_id)?.is_some();
    if text(run, "status") != Some("completed")
        || result.message_id.is_some()
        || result.turn_item_id.is_some()
        || noticed
    {
        return Ok(result);
    }
    for earlier in child.report_runs(run) {
        let report = result_of_run(reads, thread_id, &earlier)?;
        if report.message_id.is_some() || report.turn_item_id.is_some() {
            return Ok(report);
        }
    }
    Ok(result)
}

/// What the end of a wake run writes, and the parent run whose next wake to dispatch.
#[derive(Debug, Clone)]
pub struct WakeEnd {
    pub events: Vec<Event>,
    pub offer: Option<String>,
}

/// `finalizeDelegatedCompletionDelivery`: the wake run `run_id` ended, so its tasks were
/// delivered (or go back to pending when it was cancelled), and tasks that ended meanwhile get
/// the next wake. `None` when the run is not the cohort's current wake, or its checkpoint is
/// still being captured. `allocate` names the next wake's message from the thread and the
/// message's ordinal.
pub fn finish_wake<R: Reads>(
    reads: &mut R,
    thread_id: &str,
    run_id: &str,
    now: &str,
    allocate: impl FnOnce(&str, i64) -> String,
) -> Result<Option<WakeEnd>, R::Error> {
    let Some(wake_run) = reads.thread_run(thread_id, run_id)? else {
        return Ok(None);
    };
    // `awaitsCheckpointCapture`: a completed run is done once its checkpoint is recorded; its
    // next update finishes it.
    if text(&wake_run, "status") == Some("completed")
        && at(&wake_run, "checkpointId").is_null()
        && reads.capturing(text(&wake_run, "id").unwrap_or_default())?
    {
        return Ok(None);
    }
    let Some(wake) = reads.message(
        thread_id,
        text(&wake_run, "userMessageId").unwrap_or_default(),
    )?
    else {
        return Ok(None);
    };
    let Some(ownership) = wake
        .get("delegatedCompletion")
        .filter(|value| value.is_object())
    else {
        return Ok(None);
    };
    let parent_run_id = ownership["parentRunId"].as_str().unwrap_or_default();
    let Some(parent_run) = reads.thread_run(thread_id, parent_run_id)? else {
        return Ok(None);
    };
    let Some(cohort_now) = parent_run
        .get("delegatedCompletion")
        .filter(|c| c.is_object())
    else {
        return Ok(None);
    };
    let current = &cohort_now["delivery"];
    if !current.is_object()
        || current["messageId"] != *at(&wake, "id")
        || current["generation"] != ownership["generation"]
    {
        return Ok(None);
    }
    let Some(thread) = reads.thread(thread_id)? else {
        return Ok(None);
    };
    let delivered = task_ids_of(current);
    let tasks: Vec<Record> = reads
        .tasks(thread_id)?
        .into_iter()
        .filter(|task| {
            text(task, "origin") == Some("app_owned") && text(task, "runId") == Some(parent_run_id)
        })
        .collect();
    let mut next_states: Vec<(String, &str)> = Vec::new();
    for task in &tasks {
        let id = text(task, "id").unwrap_or_default();
        if delivered.iter().any(|delivered| delivered == id)
            && delivery_state(task) == Some("claimed")
        {
            let state = if text(&wake_run, "status") == Some("cancelled") {
                "pending"
            } else {
                "delivered"
            };
            next_states.push((id.to_owned(), state));
        }
    }
    let pending: Vec<String> = tasks
        .iter()
        .filter(|task| {
            let id = text(task, "id").unwrap_or_default();
            task_terminal(task)
                && (delivery_state(task) == Some("pending")
                    || next_states
                        .iter()
                        .any(|(next, state)| next == id && *state == "pending"))
        })
        .filter_map(|task| text(task, "id").map(str::to_owned))
        .collect();
    let next_generation = cohort_now["nextGeneration"].as_i64().unwrap_or(1);
    let reserve = cohort_now["disposition"] == "open"
        && !thread.archived()
        && !thread.deleted()
        && !pending.is_empty();
    let next_delivery = if reserve {
        let message_id = allocate(thread_id, reads.message_count(thread_id)? + 1);
        for id in &pending {
            next_states.retain(|(next, _)| next != id);
            next_states.push((id.clone(), "claimed"));
        }
        delivery(next_generation, &message_id, &pending)
    } else {
        Value::Null
    };
    let mut next_cohort = cohort_now.clone();
    next_cohort["nextGeneration"] = json!(if reserve {
        next_generation + 1
    } else {
        next_generation
    });
    next_cohort["delivery"] = next_delivery;
    let mut events: Vec<Event> = tasks
        .iter()
        .filter_map(|task| {
            let id = text(task, "id")?;
            let (_, state) = next_states.iter().find(|(next, _)| next == id)?;
            Some(task_event(
                thread_id,
                task_with(
                    task,
                    &[
                        ("completionDelivery", delivery_value(state)),
                        ("updatedAt", json!(now)),
                    ],
                ),
                now,
            ))
        })
        .collect();
    events.push(run_event(
        thread_id,
        run_with_cohort(&parent_run, next_cohort),
        now,
    ));
    Ok(Some(WakeEnd {
        events,
        offer: reserve.then(|| parent_run_id.to_owned()),
    }))
}

/// Dismiss just the results carried by this queued wake. Clear the reservation in the
/// cancellation transaction so the follower cannot re-offer it as a cancelled turn.
/// A sibling finishing later still uses the open cohort's next generation. `None` when the wake
/// is not the open cohort's current one, or a task it carries is no longer claimed.
pub fn dispose_queued_wake<R: Reads>(
    reads: &mut R,
    thread_id: &str,
    run: &Record,
    wake: &Record,
    now: &str,
) -> Result<Option<Vec<Event>>, R::Error> {
    let ownership = at(wake, "delegatedCompletion");
    let Some(parent_id) = ownership["parentRunId"].as_str() else {
        return Ok(None);
    };
    let Some(parent) = reads.thread_run(thread_id, parent_id)? else {
        return Ok(None);
    };
    let mut cohort = at(&parent, "delegatedCompletion").clone();
    let current = &cohort["delivery"];
    if text(run, "threadId") != Some(thread_id)
        || text(wake, "threadId") != Some(thread_id)
        || text(wake, "runId") != text(run, "id")
        || text(wake, "id") != text(run, "userMessageId")
        || text(&parent, "threadId") != Some(thread_id)
        || text(&parent, "id") != Some(parent_id)
        || text(run, "id") == Some(parent_id)
        || cohort["disposition"] != "open"
        || current["messageId"] != *at(wake, "id")
        || !matches!(current["generation"].as_u64(), Some(1..))
        || current["generation"] != ownership["generation"]
        || current["taskIds"] != ownership["taskIds"]
    {
        return Ok(None);
    }
    let Some(ids) = current["taskIds"].as_array().filter(|ids| !ids.is_empty()) else {
        return Ok(None);
    };
    let mut events = Vec::new();
    for task in reads.tasks(thread_id)? {
        if text(&task, "origin") == Some("app_owned")
            && text(&task, "threadId") == Some(thread_id)
            && text(&task, "runId") == Some(parent_id)
            && task_terminal(&task)
            && delivery_state(&task) == Some("claimed")
            && text(&task, "id").is_some_and(|id| ids.iter().any(|candidate| candidate == id))
        {
            events.push(task_event(
                thread_id,
                task_with(
                    &task,
                    &[
                        ("completionDelivery", delivery_value("disposed")),
                        ("updatedAt", json!(now)),
                    ],
                ),
                now,
            ));
        }
    }
    if events.len() != ids.len() {
        return Ok(None);
    }
    cohort["delivery"] = Value::Null;
    events.push(run_event(thread_id, run_with_cohort(&parent, cohort), now));
    Ok(Some(events))
}

/// Which cohorts a command disposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposal<'a> {
    /// Stop (`holdStoppedThread`): the deliveries still owed, `stopped`.
    Stop,
    /// A run interrupt disposes only its own cohort and the one that woke it.
    Interrupt {
        run_id: &'a str,
        parent_run_id: Option<&'a str>,
    },
    /// Settle (`dispatchQueuedRunCancel` with `"cohort"`): the whole cohort of `parent_run_id`,
    /// whose queued wake the settle cancels, `disposed`, so a sibling's late result cannot
    /// unsettle the thread.
    Settle { parent_run_id: &'a str },
    /// Archive (`disposeAllDelegatedCompletionCohorts`): every cohort, and the runs of tasks not
    /// settled yet, `disposed`.
    Archive,
    /// Delete (`planThreadDeletion`): every cohort and every task's run, `disposed`.
    Delete,
}

/// The thread's `runs` as `events` leave them: each `run.updated` of the thread replaces the run
/// it names, in place, so a later event does not revive an earlier one's.
pub fn runs_after(mut runs: Vec<Record>, thread_id: &str, events: &[Event]) -> Vec<Record> {
    for event in events
        .iter()
        .filter(|event| event.kind == "run.updated" && event.thread_id == thread_id)
    {
        if let Some(run) = runs
            .iter_mut()
            .find(|run| run.get("id") == event.payload.get("id"))
        {
            *run = event.payload.clone();
        }
    }
    runs
}

/// `disposeDelegatedCompletionCohort` for the cohorts `disposal` ends. `runs` are the thread's
/// runs as the command leaves them. `cancel` answers the events that take a queued wake run off
/// the queue, asked only when a Stop or an interrupt disposes the cohort that reserved it.
pub fn dispose_cohorts<R: Reads>(
    reads: &mut R,
    thread_id: &str,
    runs: &[Record],
    disposal: Disposal<'_>,
    now: &str,
    events: &mut Vec<Event>,
    mut cancel: impl FnMut(&Record) -> Result<Vec<Event>, R::Error>,
) -> Result<(), R::Error> {
    let tasks: Vec<Record> = reads
        .tasks(thread_id)?
        .into_iter()
        .filter(|task| text(task, "origin") == Some("app_owned"))
        .collect();
    let stopping = matches!(disposal, Disposal::Stop | Disposal::Interrupt { .. });
    let run_active = |run_id: &str| {
        runs.iter().any(|run| {
            text(run, "id") == Some(run_id)
                && matches!(
                    text(run, "status"),
                    Some("preparing" | "queued" | "starting" | "running" | "waiting")
                )
        })
    };
    let mut cohort_runs: Vec<String> = runs
        .iter()
        .filter(|run| {
            run.get("delegatedCompletion").is_some_and(|cohort| {
                cohort.is_object() && (!stopping || cohort["delivery"].is_object())
            })
        })
        .filter_map(|run| text(run, "id").map(str::to_owned))
        .collect();
    for task in &tasks {
        let counts = match disposal {
            Disposal::Stop | Disposal::Interrupt { .. } | Disposal::Settle { .. } => {
                !delivery_settled(task)
            }
            // `settledSubagent`: ended, delivered, and its run done.
            Disposal::Archive => {
                !(task_terminal(task)
                    && delivery_settled(task)
                    && !text(task, "runId").is_some_and(run_active))
            }
            Disposal::Delete => true,
        };
        if let Some(run_id) = text(task, "runId")
            && counts
            && !cohort_runs.iter().any(|known| known == run_id)
        {
            cohort_runs.push(run_id.to_owned());
        }
    }
    match disposal {
        Disposal::Interrupt {
            run_id,
            parent_run_id,
        } => cohort_runs.retain(|id| id == run_id || Some(id.as_str()) == parent_run_id),
        Disposal::Settle { parent_run_id } => cohort_runs.retain(|id| id == parent_run_id),
        Disposal::Stop | Disposal::Archive | Disposal::Delete => {}
    }
    let disposition = if stopping { "stopped" } else { "disposed" };
    for run_id in cohort_runs {
        let Some(run) = runs.iter().find(|run| text(run, "id") == Some(&run_id)) else {
            continue;
        };
        let previous = run.get("delegatedCompletion").filter(|c| c.is_object());
        let disposition = if previous.is_some_and(|cohort| cohort["disposition"] == "disposed") {
            "disposed"
        } else {
            disposition
        };
        let next = cohort(
            disposition,
            None,
            previous
                .and_then(|cohort| cohort["nextGeneration"].as_i64())
                .unwrap_or(1),
            Value::Null,
        );
        events.push(run_event(thread_id, run_with_cohort(run, next), now));
        // Stop takes the queued wake off the queue too; settle, archive and delete cancel it
        // with the rest of the queue.
        if stopping
            && let Some(message_id) =
                previous.and_then(|cohort| cohort["delivery"]["messageId"].as_str())
            && let Some(wake) = reads.message(thread_id, message_id)?
            && let Some(wake_run) = runs
                .iter()
                .find(|run| run.get("id").is_some() && run.get("id") == wake.get("runId"))
            && text(wake_run, "status") == Some("queued")
        {
            events.extend(cancel(wake_run)?);
        }
        for task in tasks
            .iter()
            .filter(|task| text(task, "runId") == Some(&run_id) && !delivery_settled(task))
        {
            events.push(task_event(
                thread_id,
                task_with(
                    task,
                    &[
                        ("completionDelivery", delivery_value("disposed")),
                        ("updatedAt", json!(now)),
                    ],
                ),
                now,
            ));
        }
    }
    Ok(())
}

/// The parent thread and the original task of a delegated child thread: a subagent forked from
/// the parent's node. `None` for any other thread.
pub fn subagent_parent(child: &Thread) -> Option<(&str, &str)> {
    let lineage = at(&child.0, "lineage");
    let fork = at(&child.0, "forkedFrom");
    let (Some(parent_id), Some(original)) =
        (lineage["parentThreadId"].as_str(), fork["nodeId"].as_str())
    else {
        return None;
    };
    if lineage["relationshipToParent"] != "subagent" || fork["type"] != "node" {
        return None;
    }
    Some((parent_id, original))
}

/// What finalizing a task reads beyond `Reads` and `ResultReads`, asked only when the decision
/// reaches it.
pub trait FinalizeReads: Reads + ResultReads<Error = <Self as Reads>::Error> {
    /// The child's `subagent_result` transfers to the parent.
    fn result_transfers(
        &mut self,
        child_id: &str,
        parent_id: &str,
    ) -> Result<Vec<Record>, <Self as Reads>::Error>;
    /// Whether the run's restart continuation is still pending.
    fn continuation_pending(&mut self, run_id: &str) -> Result<bool, <Self as Reads>::Error>;
    /// Whether the child's run asked its provider turn to stop (a `run_interrupt_request` item
    /// with a provider turn).
    fn interrupt_requested(
        &mut self,
        child_id: &str,
        run_id: &str,
    ) -> Result<bool, <Self as Reads>::Error>;
    /// The parent's node.
    fn node(
        &mut self,
        thread_id: &str,
        node_id: &str,
    ) -> Result<Option<Record>, <Self as Reads>::Error>;
    /// The parent's `subagent` turn item for the task.
    fn task_item(
        &mut self,
        thread_id: &str,
        task_id: &str,
    ) -> Result<Option<Record>, <Self as Reads>::Error>;
    /// `contextSourcePointForRun`: the point the child's run is cited by.
    fn source_point(
        &mut self,
        thread_id: &str,
        run: &Record,
    ) -> Result<Value, <Self as Reads>::Error>;
}

/// What finalizing a task writes, and the parent run whose wake to dispatch.
#[derive(Debug, Clone)]
pub struct Finalized {
    pub events: Vec<Event>,
    pub offer: Option<String>,
}

/// `finalizeAppOwnedSubagentTask`: `task`, owed a result by `child` (its records scoped to the
/// task), takes the result of its latest run once its work is done. The task, its node and the
/// parent's turn item end with the run's status, interrupted when a cancel covers a completed
/// run or the parent's Stop interrupted it, and a consumed `subagent_result` transfer records
/// where the result came from unless one already does. `None` while the work goes on, when the
/// run has not ended or when the parent is missing. `original` is the task the child was forked
/// for; `allocate` names a new wake message from the thread and the message's ordinal, and
/// `transfer_id` names the transfer from its kind, source and target threads.
#[allow(clippy::too_many_arguments)]
pub fn finalize_task<R: FinalizeReads>(
    reads: &mut R,
    child: &Child,
    task: Record,
    parent_id: &str,
    original: &str,
    now: &str,
    allocate: impl FnOnce(&str, i64) -> String,
    transfer_id: impl FnOnce(&str, &str, &str) -> String,
) -> Result<Option<Finalized>, <R as Reads>::Error> {
    let child_id = child.thread.id();
    let task_id = text(&task, "id").unwrap_or_default().to_owned();
    let transfers = reads.result_transfers(child_id, parent_id)?;
    let cancelled_run = text(&task, "cancelledRunId");
    let progress = child.task_progress(cancelled_run.is_none(), |run_id| {
        reads.continuation_pending(run_id)
    })?;
    let cancel_awaits_work = progress.working && !progress.only_awaits_user_run;
    if if cancelled_run.is_some() {
        cancel_awaits_work
    } else {
        !progress.result_available
    } {
        return Ok(None);
    }
    let Some(child_run) = progress.result_run.as_ref() else {
        return Ok(None);
    };
    let mut outcome = run_outcome(child_run);
    let Some(mut status) = terminal_status(&outcome) else {
        return Ok(None);
    };
    let child_run_id = text(child_run, "id").unwrap_or_default();
    // A cancelled task's completed run ends it interrupted, as does a run its parent's Stop
    // interrupted to end background work.
    let cancelled = cancel_covers(child, cancelled_run, child_run);
    let stopped = delivery_state(&task) == Some("disposed")
        && reads.interrupt_requested(child_id, child_run_id)?;
    if (cancelled || stopped) && status == "completed" {
        status = "interrupted";
        outcome = "interrupted".to_owned();
    }
    let already = transfers.iter().any(|transfer| {
        let source = &at(transfer, "sourcePoint")["runId"];
        source.as_str() == Some(child_run_id) || (task_id == original && source.is_null())
    });
    let Some(parent) = reads.thread(parent_id)? else {
        return Ok(None);
    };
    let mut reported = child_run.clone();
    reported.insert("status".into(), json!(outcome));
    let result = result_for_run(reads, child, &reported)?;
    let parent_run = match text(&task, "runId") {
        Some(run_id) => reads.run(run_id)?,
        None => None,
    };
    let mut changes = vec![
        (
            "providerThreadId",
            at(child_run, "providerThreadId").clone(),
        ),
        ("status", json!(status)),
        ("result", json!(result.text)),
        ("completedAt", json!(now)),
        ("updatedAt", json!(now)),
    ];
    // The cancelling parent gets no wake.
    if cancelled {
        changes.push(("cancelledRunId", json!(child_run_id)));
        changes.push(("completionDelivery", delivery_value("disposed")));
    }
    let updated = task_with(&task, &changes);
    let plan = plan_delivery(
        reads,
        &parent,
        parent_run.as_ref(),
        &task,
        updated,
        now,
        allocate,
    )?;

    let driver = text(&task, "driver");
    let mut events = vec![event(
        "subagent.updated",
        parent_id,
        text(&task, "runId"),
        Some(&task_id),
        driver,
        None,
        now,
        plan.task.clone(),
    )];
    events.extend(plan_events(&parent, &plan, now));
    if let Some(mut node) = reads.node(parent_id, &task_id)? {
        node.insert("status".into(), json!(status));
        node.insert(
            "providerThreadId".into(),
            at(child_run, "providerThreadId").clone(),
        );
        node.insert("completedAt".into(), json!(now));
        events.push(event(
            "node.updated",
            parent_id,
            text(&node, "runId"),
            Some(&task_id),
            driver,
            None,
            now,
            node.clone(),
        ));
    }
    if let Some(mut item) = reads.task_item(parent_id, &task_id)? {
        item.insert("status".into(), json!(status));
        item.insert("result".into(), json!(result.text));
        item.insert("completedAt".into(), json!(now));
        item.insert("updatedAt".into(), json!(now));
        events.push(event(
            "turn-item.updated",
            parent_id,
            text(&item, "runId"),
            text(&item, "nodeId"),
            driver,
            None,
            now,
            item.clone(),
        ));
    }
    // An imported projection may already have the transfer but lack the
    // task result. Repair the task without sending the transfer again.
    if !already {
        let mut point = match reads.source_point(child_id, child_run)? {
            Value::Object(point) => point,
            _ => Map::new(),
        };
        if let Some(item) = &result.turn_item_id {
            point.insert("turnItemId".into(), json!(item));
        }
        let transfer = schemas::ordered(&[
            (
                "id",
                json!(transfer_id("subagent_result", child_id, parent_id)),
            ),
            ("type", json!("subagent_result")),
            ("sourceThreadId", json!(child_id)),
            ("targetThreadId", json!(parent_id)),
            ("sourcePoint", Value::Object(source_point_order(point))),
            ("basePoint", Value::Null),
            (
                "sourceProviderInstanceId",
                at(child_run, "providerInstanceId").clone(),
            ),
            (
                "targetProviderInstanceId",
                parent_run
                    .as_ref()
                    .and_then(|run| run.get("providerInstanceId").cloned())
                    .or_else(|| parent.provider_instance_id().map(|id| json!(id)))
                    .unwrap_or_default(),
            ),
            (
                "targetRunId",
                parent_run
                    .as_ref()
                    .map_or(Value::Null, |run| at(run, "id").clone()),
            ),
            ("status", json!("consumed")),
            ("resolution", Value::Null),
            ("createdBy", json!("system")),
            ("error", Value::Null),
            ("createdAt", json!(now)),
            ("updatedAt", json!(now)),
            ("consumedAt", json!(now)),
        ]);
        events.push(event(
            "context-transfer.created",
            parent_id,
            parent_run.as_ref().and_then(|run| text(run, "id")),
            None,
            None,
            text(child_run, "providerInstanceId"),
            now,
            transfer,
        ));
    }
    Ok(Some(Finalized {
        events,
        offer: plan
            .offer
            .then(|| {
                plan.parent_run
                    .as_ref()
                    .and_then(|run| text(run, "id"))
                    .map(str::to_owned)
            })
            .flatten(),
    }))
}

/// `releaseFinishedDelegateSessions`: the run whose result lets a finished delegate's own provider
/// sessions go, once the child's work is done and no background task of a provider thread is
/// still pending. `None` otherwise.
pub fn release_run(child: &Child) -> Option<String> {
    let progress = child.progress(false);
    let pending_background = child.provider_threads.iter().any(|thread| {
        thread
            .get("pendingBackgroundTasks")
            .and_then(Value::as_array)
            .is_some_and(|tasks| !tasks.is_empty())
    });
    progress
        .result_run
        .as_ref()
        .and_then(|run| text(run, "id"))
        .filter(|_| progress.result_available && !pending_background)
        .map(str::to_owned)
}

/// The detach of each of the child's `sessions` that is still live and hosts only its thread,
/// with the command that answers it, once `run_id` released the delegate.
pub fn release_plans(
    child_id: &str,
    run_id: &str,
    sessions: &[BoundSession],
    now: &str,
) -> Vec<(String, Plan)> {
    let reason = "Delegated task finished.";
    sessions
        .iter()
        .filter(|session| {
            session.status != "stopped" && session.status != "error" && !session.hosts_many_threads
        })
        .map(|session| {
            let command_id = format!(
                "command:system:delegated-task-release:{run_id}:{}",
                session.id
            );
            let plan = Plan {
                events: vec![detached_event(child_id, session, now, reason)],
                effects: vec![detach_effect(&command_id, session, reason, false)],
                ..Default::default()
            };
            (command_id, plan)
        })
        .collect()
}

/// `notificationTasks` and `delegatedCompletionNotification`: the notice the wake's turn item
/// shows in place of its text, from the tasks of the run that delegated them. `notify` builds the
/// notice from the wake's task ids, the parent run's id and that run's tasks; the tasks are read
/// only when the wake names its parent run.
pub fn wake_notification<R: Reads>(
    reads: &mut R,
    thread_id: &str,
    completion: &Value,
    notify: impl FnOnce(&[String], &str, &[Record]) -> Value,
) -> Result<Option<Map<String, Value>>, R::Error> {
    let Some(parent_run_id) = completion["parentRunId"].as_str() else {
        return Ok(None);
    };
    let task_ids: Vec<String> = completion["taskIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect();
    let tasks: Vec<Record> = reads
        .tasks(thread_id)?
        .into_iter()
        .filter(|task| text(task, "runId") == Some(parent_run_id))
        .collect();
    Ok(match notify(&task_ids, parent_run_id, &tasks) {
        Value::Object(notice) => Some(notice),
        _ => None,
    })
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

/// `OrchestrationV2ContextSourcePoint` encodes its fields in the schema's order.
pub fn source_point_order(point: Map<String, Value>) -> Map<String, Value> {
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

/// `ThreadSettlementService.processEvent` for the threads of delegated tasks: whether the event
/// may have ended its thread's work, so the thread is swept at once. Upstream sweeps the event's
/// own thread only: a finished task sweeps its parent, and a child is swept on its own run,
/// session and provider thread, so it settles once the events of its last run are in, the
/// checkpoint's among them. Other threads keep the minute's sweep, which a thread that settles,
/// is archived or is deleted runs at once.
pub fn sweeps(
    kind: &str,
    child: bool,
    id: Option<&str>,
    status: Option<&str>,
    holds: bool,
) -> bool {
    let active = matches!(status, Some("pending" | "running" | "waiting"));
    match kind {
        "subagent.updated" => {
            !active && id.is_some_and(|id| id.starts_with("node:delegated-task:"))
        }
        _ if !child => false,
        "run.updated" => matches!(
            status,
            Some("completed" | "interrupted" | "failed" | "cancelled" | "rolled_back")
        ),
        "provider-session.updated" => !matches!(status, Some("starting" | "running")),
        "provider-thread.updated" => !holds,
        "provider-session.detached" | "run.background-work-cancelled" => true,
        _ => false,
    }
}
