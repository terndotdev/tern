//! What a delegated task decides from the records it reads, ported from
//! `finalizeAppOwnedSubagentTask`, `planDelegatedCompletionDelivery` and
//! `dispatchDelegatedTaskRequest` in `Orchestrator.ts`, and `delegatedTaskProgress` and
//! `subagentThreadTitle` in `subagentProjection.ts`.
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
//! - **Request** (`subagent_thread_title`, `source_point_order`): the child thread's title and
//!   the order a transfer's source point is written in.
//! - **Follow** (`sweeps`): whether an event may have ended a delegated thread's work.
//!
//! `tern-server-threads` reads the records through `Reads`, allocates the wake's message id, and
//! commits what comes back.

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::parse_millis;

use super::plan::Event;
use crate::turns::schemas;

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

/// What a delivery reads of the parent's records, asked only when the decision reaches it.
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
