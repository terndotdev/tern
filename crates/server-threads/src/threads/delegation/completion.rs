//! A delegated task's result and its delivery to the parent, ported from
//! `finalizeAppOwnedSubagentTask`, `planDelegatedCompletionDelivery`,
//! `finalizeDelegatedCompletionDelivery`, `dispatchDelegatedTaskCompletionDeliveryResolution`,
//! `disposeDelegatedCompletionCohort` and `dispatchDelegatedTaskWakePolicy` in `Orchestrator.ts`,
//! and `delegatedTaskProgress` and `subagentResultForRun` in `subagentProjection.ts`.
//!
//! When the child's work ends (no run under way, nothing it waits on), the task takes the result
//! of its latest run: the task, its node and the parent's turn item end with the run's status,
//! and a consumed `subagent_result` transfer records where the result came from. The parent run
//! that delegated keeps a cohort (`delegatedCompletion`) whose delivery names the wake message
//! that reports the tasks: a task waking with `always`, or one whose parent run has ended, is
//! claimed for it, and the wake is dispatched (`Threads::offer_delivery`). When the wake's run
//! ends, its tasks are delivered, and siblings that ended meanwhile get the next wake.
//! `task_status` acknowledges a result it reads; Stop, archive and delete dispose what is left.

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use crate::threads::decide::Event;
use crate::threads::thread::{self, Thread, parse_millis};
use crate::turns::{ids, schemas};

pub(crate) type Record = Map<String, Value>;

/// `OrchestrationV2Subagent`'s fields in order.
pub(crate) const SUBAGENT: &[&str] = &[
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
const RESULT_INLINE_BYTES: usize = 16_000;

/// A record's field, `null` when it has none (indexing a map panics on a missing key).
pub(crate) fn at<'a>(record: &'a Record, key: &str) -> &'a Value {
    record.get(key).unwrap_or(&Value::Null)
}

pub(crate) fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

pub(crate) fn rows(
    transaction: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Record>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_map(params, |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|stored| serde_json::from_str(&stored).ok())
        .collect())
}

fn row(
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

pub(crate) fn runs_of(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Vec<Record>> {
    rows(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
         ORDER BY ordinal ASC",
        [thread_id],
    )
}

pub(crate) fn tasks_of(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Vec<Record>> {
    rows(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_subagents WHERE thread_id = ?1 \
         ORDER BY subagent_id",
        [thread_id],
    )
}

fn message(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message_id: &str,
) -> rusqlite::Result<Option<Record>> {
    row(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_messages \
         WHERE thread_id = ?1 AND message_id = ?2",
        [thread_id, message_id],
    )
}

fn millis(record: &Record, key: &str) -> Option<i64> {
    text(record, key).and_then(parse_millis)
}

fn ordinal(run: &Record) -> i64 {
    run.get("ordinal").and_then(Value::as_i64).unwrap_or(0)
}

/// `runRanAfter`: `run` ended after `other`, a run still going last.
pub(crate) fn ran_after(run: &Record, other: &Record) -> bool {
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
pub(crate) fn live(run: &Record) -> bool {
    matches!(
        text(run, "status"),
        Some("preparing" | "starting" | "running")
    )
}

/// `isTerminalDelegatedTaskStatus`.
pub(crate) fn task_terminal(task: &Record) -> bool {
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

pub(crate) fn delivery_state(task: &Record) -> Option<&str> {
    task.get("completionDelivery")
        .and_then(|delivery| delivery["state"].as_str())
}

/// The delivery is settled: the parent read the result, the wake reached it, or it was disposed.
fn delivery_settled(task: &Record) -> bool {
    matches!(
        delivery_state(task),
        Some("acknowledged" | "delivered" | "disposed")
    )
}

/// `delegatedTaskTerminalStatus`.
fn terminal_status(status: &str) -> Option<&'static str> {
    match status {
        "completed" => Some("completed"),
        "failed" => Some("failed"),
        "cancelled" | "rolled_back" => Some("cancelled"),
        "interrupted" => Some("interrupted"),
        _ => None,
    }
}

/// `runOutcome`: a run whose restart cancelled awaited background work ended interrupted.
fn run_outcome(run: &Record) -> String {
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
pub(crate) struct Progress {
    pub working: bool,
    pub result_available: bool,
    pub only_awaits_user_run: bool,
    pub result_run: Option<Record>,
}

/// A disposed delivery can still be waiting for its result. Recheck under
/// the writer too: the candidate snapshot may predate a new task.
pub(crate) fn owes_result(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<bool> {
    tx.prepare_cached(
        "SELECT 1 FROM orchestration_v2_projection_subagents task
        WHERE task.child_thread_id=?1 AND task.origin='app_owned'
        AND json_extract(task.payload_json,'$.result') IS NULL",
    )?
    .exists([id])
}

/// What a child thread holds that its task's progress reads.
#[derive(Clone)]
pub(crate) struct Child {
    pub thread: Thread,
    pub runs: Vec<Record>,
    /// Its user messages.
    pub messages: Vec<Record>,
    pub subagents: Vec<Record>,
    pub provider_threads: Vec<Record>,
}

impl Child {
    pub(crate) fn read(
        transaction: &Transaction<'_>,
        child_id: &str,
    ) -> rusqlite::Result<Option<Self>> {
        let Some(Ok(thread)) = thread::read(transaction, child_id)? else {
            return Ok(None);
        };
        Self::with_runs(transaction, thread, runs_of(transaction, child_id)?).map(Some)
    }

    /// A thread wait already loaded and checked the thread and its runs in this transaction.
    pub(crate) fn with_runs(
        transaction: &Transaction<'_>,
        thread: Thread,
        runs: Vec<Record>,
    ) -> rusqlite::Result<Self> {
        let child_id = thread.id();
        Ok(Self {
            runs,
            messages: rows(
                transaction,
                "SELECT payload_json FROM orchestration_v2_projection_messages \
                 WHERE thread_id = ?1 AND role = 'user'",
                [child_id],
            )?,
            subagents: tasks_of(transaction, child_id)?,
            provider_threads: rows(
                transaction,
                "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
                 WHERE thread_id = ?1",
                [child_id],
            )?,
            thread,
        })
    }

    /// `delegatedTaskRuns`: only the original fork owns untagged runs. A completion
    /// wake belongs to the run that requested it, including chains of untagged wakes.
    pub(crate) fn for_task(mut self, task: &str) -> Self {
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
    /// A restart effect may still replace the apparent terminal result.
    pub(crate) fn task_progress(
        &self,
        tx: &Transaction<'_>,
        unsettled: bool,
    ) -> rusqlite::Result<Progress> {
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
            && self.awaits_restart(tx, result)?
        {
            progress.working = true;
            progress.only_awaits_user_run = false;
            progress.result_available = false;
        }
        Ok(progress)
    }

    pub(crate) fn awaits_restart(
        &self,
        tx: &Transaction<'_>,
        result: &Record,
    ) -> rusqlite::Result<bool> {
        for run in &self.runs {
            if (run.get("id") == result.get("id") || ran_after(run, result))
                && super::super::agents::continuation_pending(
                    tx,
                    text(run, "id").unwrap_or_default(),
                )?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `delegatedTaskProgress`; `unsettled`: a monitor-woken run that completed is the task's
    /// work, not an acknowledgement after its report.
    pub(crate) fn progress(&self, unsettled: bool) -> Progress {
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

    /// `delegatedTaskReportRuns`: the same task's completed runs before `run`, latest first.
    fn report_runs(&self, run: &Record) -> Vec<Record> {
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
fn cancel_covers(child: &Child, cancelled_run_id: Option<&str>, run: &Record) -> bool {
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

/// A run's result: its text, and the message and turn item it came from.
struct RunResult {
    text: String,
    message_id: Option<String>,
    turn_item_id: Option<String>,
}

/// `subagentStopNotice`: the item that carries the provider's stop reason for a run.
fn stop_notice(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
) -> rusqlite::Result<Option<Record>> {
    for signal in ["provider-stop-reason", "interrupt-result"] {
        let notice = row(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND turn_item_id = ?2 \
               AND type IN ('system_notice', 'run_interrupt_result')",
            [thread_id, ids::run_signal_item(run_id, signal).as_str()],
        )?;
        if notice.is_some() {
            return Ok(notice);
        }
    }
    Ok(None)
}

/// `resultOfRun`.
fn result_of_run(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Record,
) -> rusqlite::Result<RunResult> {
    let run_id = text(run, "id").unwrap_or_default();
    let status = text(run, "status").unwrap_or_default();
    let items = rows(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ?1 AND run_id = ?2 \
           AND type IN ('assistant_message', 'error', 'system_notice', 'run_interrupt_result') \
         ORDER BY ordinal ASC",
        [thread_id, run_id],
    )?;
    let item = items.iter().rfind(|item| {
        text(item, "type") == Some("assistant_message")
            && text(item, "text").is_some_and(|text| !text.trim().is_empty())
    });
    let mut messages = rows(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_messages \
         WHERE thread_id = ?1 AND run_id = ?2 AND role = 'assistant'",
        [thread_id, run_id],
    )?;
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
            match stop_notice(transaction, thread_id, run_id)? {
                Some(notice) => {
                    format!("{body}\n\n{}", text(&notice, "message").unwrap_or_default())
                }
                None => body,
            }
        }
    };
    let executed: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.model') FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = ?1 AND run_attempt_id = ?2 ORDER BY ordinal DESC LIMIT 1",
        )?
        .query_row(
            [thread_id, text(run, "activeAttemptId").unwrap_or_default()],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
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
fn result_for_run(
    transaction: &Transaction<'_>,
    child: &Child,
    run: &Record,
) -> rusqlite::Result<RunResult> {
    let thread_id = child.thread.id();
    let result = result_of_run(transaction, thread_id, run)?;
    let run_id = text(run, "id").unwrap_or_default();
    let noticed = stop_notice(transaction, thread_id, run_id)?.is_some();
    if text(run, "status") != Some("completed")
        || result.message_id.is_some()
        || result.turn_item_id.is_some()
        || noticed
    {
        return Ok(result);
    }
    for earlier in child.report_runs(run) {
        let report = result_of_run(transaction, thread_id, &earlier)?;
        if report.message_id.is_some() || report.turn_item_id.is_some() {
            return Ok(report);
        }
    }
    Ok(result)
}

/// `notificationTasks` and `delegatedCompletionNotification`: the notice the wake's turn item
/// shows in place of its text, from the tasks of the run that delegated them.
pub(crate) fn wake_notification(
    transaction: &Transaction<'_>,
    thread_id: &str,
    completion: &Value,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let Some(parent_run_id) = completion["parentRunId"].as_str() else {
        return Ok(None);
    };
    let task_ids: Vec<String> = completion["taskIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect();
    let tasks: Vec<Record> = tasks_of(transaction, thread_id)?
        .into_iter()
        .filter(|task| text(task, "runId") == Some(parent_run_id))
        .collect();
    let notice = tern_server_provider::notification::delegated_completion_notification(
        &task_ids,
        parent_run_id,
        &tasks,
    );
    Ok(match notice {
        Value::Object(notice) => Some(notice),
        _ => None,
    })
}

/// `delegatedCompletionWakeDetail`: each task's result inline, while they fit.
pub(crate) fn wake_detail(task_ids: &[String], tasks: &[Record]) -> String {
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
pub(crate) fn completion_text(task_ids: &[String]) -> String {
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

pub(crate) fn delivery_value(state: &str) -> Value {
    json!({ "state": state, "observedByRunId": null })
}

/// The task with `changes`, in the schema's order.
pub(crate) fn task_with(task: &Record, changes: &[(&str, Value)]) -> Record {
    schemas::with(task, changes, SUBAGENT)
}

/// The run with its cohort, in the schema's order.
pub(crate) fn run_with_cohort(run: &Record, cohort: Value) -> Record {
    schemas::with(run, &[("delegatedCompletion", cohort)], schemas::RUN)
}

/// A cohort in the schema's order.
fn cohort(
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

fn delivery(generation: i64, message_id: &str, task_ids: &[String]) -> Value {
    json!({ "generation": generation, "messageId": message_id, "taskIds": task_ids })
}

fn task_ids_of(delivery: &Value) -> Vec<String> {
    delivery["taskIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn event(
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
pub(crate) fn task_event(thread_id: &str, task: Record, at: &str) -> Event {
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

pub(crate) fn run_event(thread_id: &str, run: Record, at: &str) -> Event {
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

/// `planDelegatedCompletionDelivery`'s outcome.
pub(crate) struct DeliveryPlan {
    pub task: Record,
    pub parent_run: Option<Record>,
    pub message: Option<Record>,
    pub offer: bool,
}

/// `planDelegatedCompletionDelivery`: how the parent learns of `updated`, the task as it ends.
pub(crate) fn plan_delivery(
    transaction: &Transaction<'_>,
    parent: &Thread,
    parent_run: Option<&Record>,
    task: &Record,
    updated: Record,
    now: &str,
) -> rusqlite::Result<DeliveryPlan> {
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
        let wake = message(transaction, parent_id, message_id)?;
        let wake_run = match wake.as_ref().and_then(|wake| text(wake, "runId")) {
            Some(run_id) => row(
                transaction,
                "SELECT payload_json FROM orchestration_v2_projection_runs WHERE run_id = ?1",
                [run_id],
            )?,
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
                let tasks = tasks_of(transaction, parent_id)?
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
    let message_id = ids::allocate_message(parent_id, message_count(transaction, parent_id)? + 1);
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

fn message_count(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "SELECT COUNT(*) FROM orchestration_v2_projection_messages WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
}

/// `delegatedCompletionPlanEvents`: the parent run and wake message a plan changed.
pub(crate) fn plan_events(parent: &Thread, plan: &DeliveryPlan, at: &str) -> Vec<Event> {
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

/// What finalizing a task leaves to do after its transaction.
pub(crate) struct Finalized {
    pub parent_id: String,
    /// The parent run whose wake to dispatch.
    pub offer: Option<String>,
}

/// Every task and its result transfer commit together. Keep each parent run's wake.
pub(crate) fn finalize(
    transaction: &Transaction<'_>,
    child_id: &str,
    now: &str,
) -> rusqlite::Result<Vec<Finalized>> {
    let Some(child) = Child::read(transaction, child_id)? else {
        return Ok(Vec::new());
    };
    let lineage = at(&child.thread.0, "lineage");
    let fork = at(&child.thread.0, "forkedFrom");
    let (Some(parent_id), Some(original)) =
        (lineage["parentThreadId"].as_str(), fork["nodeId"].as_str())
    else {
        return Ok(Vec::new());
    };
    if lineage["relationshipToParent"] != "subagent" || fork["type"] != "node" {
        return Ok(Vec::new());
    }
    let mut finalized = Vec::new();
    for task in rows(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_subagents
        WHERE thread_id=?1 AND child_thread_id=?2 AND origin='app_owned'
        AND json_extract(payload_json, '$.result') IS NULL ORDER BY subagent_id",
        [parent_id, child_id],
    )? {
        let Some(id) = text(&task, "id") else {
            continue;
        };
        let scoped = child.clone().for_task(id);
        if let Some(done) = finalize_task(
            transaction,
            scoped,
            task,
            parent_id.to_owned(),
            original,
            now,
        )? {
            finalized.push(done);
        }
    }
    Ok(finalized)
}

fn finalize_task(
    transaction: &Transaction<'_>,
    child: Child,
    task: Record,
    parent_id: String,
    original: &str,
    now: &str,
) -> rusqlite::Result<Option<Finalized>> {
    let child_id = child.thread.id();
    let task_id = text(&task, "id").unwrap_or_default().to_owned();
    let transfers = rows(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_context_transfers \
         WHERE source_thread_id = ?1 AND target_thread_id = ?2 \
           AND json_extract(payload_json, '$.type') = 'subagent_result'",
        [child_id, parent_id.as_str()],
    )?;
    let cancelled_run = text(&task, "cancelledRunId");
    let progress = child.task_progress(transaction, cancelled_run.is_none())?;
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
    let cancelled = cancel_covers(&child, cancelled_run, child_run);
    let stopped = delivery_state(&task) == Some("disposed")
        && transaction
            .prepare_cached(
                "SELECT 1 FROM orchestration_v2_projection_turn_items \
                 WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request' \
                   AND json_extract(payload_json, '$.providerTurnId') IS NOT NULL",
            )?
            .exists([child_id, child_run_id])?;
    if (cancelled || stopped) && status == "completed" {
        status = "interrupted";
        outcome = "interrupted".to_owned();
    }
    let already = transfers.iter().any(|transfer| {
        let source = &at(transfer, "sourcePoint")["runId"];
        source.as_str() == Some(child_run_id) || (task_id == original && source.is_null())
    });
    let Some(Ok(parent)) = thread::read(transaction, &parent_id)? else {
        return Ok(None);
    };
    let mut reported = child_run.clone();
    reported.insert("status".into(), json!(outcome));
    let result = result_for_run(transaction, &child, &reported)?;
    let parent_run = match text(&task, "runId") {
        Some(run_id) => row(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_runs WHERE run_id = ?1",
            [run_id],
        )?,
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
        transaction,
        &parent,
        parent_run.as_ref(),
        &task,
        updated,
        now,
    )?;

    let driver = text(&task, "driver");
    let mut events = vec![event(
        "subagent.updated",
        &parent_id,
        text(&task, "runId"),
        Some(&task_id),
        driver,
        None,
        now,
        plan.task.clone(),
    )];
    events.extend(plan_events(&parent, &plan, now));
    if let Some(mut node) = row(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_nodes WHERE thread_id = ?1 AND node_id = ?2",
        [parent_id.as_str(), task_id.as_str()],
    )? {
        node.insert("status".into(), json!(status));
        node.insert(
            "providerThreadId".into(),
            at(child_run, "providerThreadId").clone(),
        );
        node.insert("completedAt".into(), json!(now));
        events.push(event(
            "node.updated",
            &parent_id,
            text(&node, "runId"),
            Some(&task_id),
            driver,
            None,
            now,
            node.clone(),
        ));
    }
    if let Some(mut item) = row(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ?1 AND type = 'subagent' \
           AND json_extract(payload_json, '$.subagentId') = ?2",
        [parent_id.as_str(), task_id.as_str()],
    )? {
        item.insert("status".into(), json!(status));
        item.insert("result".into(), json!(result.text));
        item.insert("completedAt".into(), json!(now));
        item.insert("updatedAt".into(), json!(now));
        events.push(event(
            "turn-item.updated",
            &parent_id,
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
        let mut point = match crate::turns::switch::source_point(transaction, child_id, child_run)?
        {
            Value::Object(point) => point,
            _ => Map::new(),
        };
        if let Some(item) = &result.turn_item_id {
            point.insert("turnItemId".into(), json!(item));
        }
        let transfer = schemas::ordered(&[
            (
                "id",
                json!(ids::context_transfer(
                    "subagent_result",
                    child_id,
                    &parent_id
                )),
            ),
            ("type", json!("subagent_result")),
            ("sourceThreadId", json!(child_id)),
            ("targetThreadId", json!(parent_id)),
            (
                "sourcePoint",
                Value::Object(super::source_point_order(point)),
            ),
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
            &parent_id,
            parent_run.as_ref().and_then(|run| text(run, "id")),
            None,
            None,
            text(child_run, "providerInstanceId"),
            now,
            transfer,
        ));
    }
    let written: Vec<(&Event, Option<&str>)> = events.iter().map(|event| (event, None)).collect();
    crate::threads::append_events(transaction, None, &written)?;
    Ok(Some(Finalized {
        parent_id,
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

/// `releaseFinishedDelegateSessions`: a finished delegate's own provider session, detached so its
/// process does not wait out the idle timeout. Answers the command and its plan per session.
pub(crate) fn release_plans(
    transaction: &Transaction<'_>,
    child_id: &str,
) -> rusqlite::Result<Vec<(String, crate::threads::decide::Plan)>> {
    let Some(child) = Child::read(transaction, child_id)? else {
        return Ok(Vec::new());
    };
    if owes_result(transaction, child_id)? {
        return Ok(Vec::new());
    }
    let progress = child.progress(false);
    let pending_background = child.provider_threads.iter().any(|thread| {
        thread
            .get("pendingBackgroundTasks")
            .and_then(Value::as_array)
            .is_some_and(|tasks| !tasks.is_empty())
    });
    let Some(run_id) = progress
        .result_run
        .as_ref()
        .and_then(|run| text(run, "id"))
        .filter(|_| progress.result_available && !pending_background)
    else {
        return Ok(Vec::new());
    };
    let now = thread::iso(jiff::Timestamp::now().as_millisecond());
    let reason = "Delegated task finished.";
    Ok(
        crate::threads::records::bound_sessions(transaction, child_id)?
            .into_iter()
            .filter(|session| {
                session.status != "stopped"
                    && session.status != "error"
                    && !session.hosts_many_threads
            })
            .map(|session| {
                let command_id = format!(
                    "command:system:delegated-task-release:{run_id}:{}",
                    session.id
                );
                let plan = crate::threads::decide::Plan {
                    events: vec![crate::threads::decide::detached_event(
                        child_id, &session, &now, reason,
                    )],
                    effects: vec![crate::threads::decide::detach_effect(
                        &command_id,
                        &session,
                        reason,
                        false,
                    )],
                    ..Default::default()
                };
                (command_id, plan)
            })
            .collect(),
    )
}

/// `awaitsCheckpointCapture`: a completed run whose checkpoint is still being captured.
fn awaits_capture(transaction: &Transaction<'_>, run: &Record) -> rusqlite::Result<bool> {
    if text(run, "status") != Some("completed") || !at(run, "checkpointId").is_null() {
        return Ok(false);
    }
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_effect_outbox \
             WHERE effect_id = ?1 AND status IN ('pending', 'running'))",
        )?
        .query_row(
            [format!(
                "effect:checkpoint.capture:{}",
                text(run, "id").unwrap_or_default()
            )],
            |row| row.get(0),
        )
}

/// `finalizeDelegatedCompletionDelivery`: the wake run `run_id` ended, so its tasks were
/// delivered (or go back to pending when it was cancelled), and tasks that ended meanwhile get
/// the next wake. Answers the parent run whose wake to dispatch.
pub(crate) fn finish_wake(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    now: &str,
) -> rusqlite::Result<Option<Option<String>>> {
    let Some(wake_run) = row(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 AND run_id = ?2",
        [thread_id, run_id],
    )?
    else {
        return Ok(None);
    };
    // A completed run is done once its checkpoint is recorded; its next update finishes it.
    if awaits_capture(transaction, &wake_run)? {
        return Ok(None);
    }
    let Some(wake) = message(
        transaction,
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
    let Some(parent_run) = row(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 AND run_id = ?2",
        [thread_id, parent_run_id],
    )?
    else {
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
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(None);
    };
    let delivered = task_ids_of(current);
    let tasks: Vec<Record> = tasks_of(transaction, thread_id)?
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
        let message_id =
            ids::allocate_message(thread_id, message_count(transaction, thread_id)? + 1);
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
    let written: Vec<(&Event, Option<&str>)> = events.iter().map(|event| (event, None)).collect();
    crate::threads::append_events(transaction, None, &written)?;
    Ok(Some(reserve.then(|| parent_run_id.to_owned())))
}

/// Dismiss just the results carried by this queued wake. Clear the reservation in the
/// cancellation transaction so the follower cannot re-offer it as a cancelled turn.
/// A sibling finishing later still uses the open cohort's next generation.
pub(crate) fn dispose_queued_wake(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Record,
    wake: &Record,
    now: &str,
) -> rusqlite::Result<Option<Vec<Event>>> {
    let ownership = at(wake, "delegatedCompletion");
    let Some(parent_id) = ownership["parentRunId"].as_str() else {
        return Ok(None);
    };
    let Some(parent) = row(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 AND run_id = ?2",
        [thread_id, parent_id],
    )?
    else {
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
    for task in tasks_of(transaction, thread_id)? {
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

/// The thread's runs as `events` leave them, so a later event does not revive an earlier one's.
pub(crate) fn runs_after(
    transaction: &Transaction<'_>,
    thread_id: &str,
    events: &[Event],
) -> rusqlite::Result<Vec<Record>> {
    let mut runs = runs_of(transaction, thread_id)?;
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
    Ok(runs)
}

/// Which cohorts a command disposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Disposal<'a> {
    /// Stop (`holdStoppedThread`): the deliveries still owed, `stopped`.
    Stop,
    /// A run interrupt disposes only its own cohort and the one that woke it.
    Interrupt {
        run_id: &'a str,
        parent_run_id: Option<&'a str>,
    },
    /// Archive (`disposeAllDelegatedCompletionCohorts`): every cohort, and the runs of tasks not
    /// settled yet, `disposed`.
    Archive,
    /// Delete (`planThreadDeletion`): every cohort and every task's run, `disposed`.
    Delete,
}

/// `disposeDelegatedCompletionCohort` for the cohorts `disposal` ends. `runs` are the thread's
/// runs as the command leaves them.
pub(crate) fn dispose_cohorts(
    transaction: &Transaction<'_>,
    thread_id: &str,
    runs: &[Record],
    disposal: Disposal<'_>,
    now: &str,
    events: &mut Vec<Event>,
) -> rusqlite::Result<()> {
    let tasks: Vec<Record> = tasks_of(transaction, thread_id)?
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
            Disposal::Stop | Disposal::Interrupt { .. } => !delivery_settled(task),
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
    if let Disposal::Interrupt {
        run_id,
        parent_run_id,
    } = disposal
    {
        cohort_runs.retain(|id| id == run_id || Some(id.as_str()) == parent_run_id);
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
        // Stop takes the queued wake off the queue too; archive and delete cancel it with the
        // rest of the queue.
        if stopping
            && let Some(message_id) =
                previous.and_then(|cohort| cohort["delivery"]["messageId"].as_str())
            && let Some(wake) = message(transaction, thread_id, message_id)?
            && let Some(wake_run) = runs
                .iter()
                .find(|run| run.get("id").is_some() && run.get("id") == wake.get("runId"))
            && text(wake_run, "status") == Some("queued")
        {
            events.extend(crate::threads::control::cancellation(
                transaction,
                thread_id,
                wake_run,
                now,
            )?);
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

#[cfg(test)]
mod tests {
    use super::super::commands::{self, Resolution};
    use super::super::{Request, write};
    use super::*;
    use crate::db::Database;
    use crate::turns::intake::tests::{COORDINATOR, Claude, coordinator, steers};

    const NOW: &str = "2026-12-10T16:05:00.000Z";

    /// Delegates a task from the coordinator's run `r1`, waking with `wake`.
    fn delegate(db: &Database, command: &str, wake: &str) -> (String, String) {
        let request = Request::decode(&json!({
            "commandId": command, "parentThreadId": COORDINATOR, "parentRunId": "r1",
            "parentNodeId": "n1", "task": "Survey the repository", "title": "Survey",
            "modelSelection": { "instanceId": "claude", "model": "claude-opus" },
            "runtimeMode": "auto", "interactionMode": "plan", "completionWake": wake,
        }))
        .unwrap();
        let settings = json!({ "providerInstances": { "claude": { "driver": "claudeAgent", "enabled": true } } });
        let written = db
            .write(|transaction| write(transaction, &request, &settings, &Claude))
            .unwrap()
            .unwrap()
            .0;
        (written.delegated.task_id, written.delegated.child_thread_id)
    }

    fn set_run(db: &Database, thread_id: &str, changes: &[(&str, Value)]) -> Record {
        db.write(|transaction| {
            let run = runs_of(transaction, thread_id)?.pop().unwrap();
            let run = schemas::with(&run, changes, schemas::RUN);
            transaction.execute(
                "UPDATE orchestration_v2_projection_runs SET status = ?2, payload_json = ?3 WHERE run_id = ?1",
                rusqlite::params![text(&run, "id"), text(&run, "status"), Value::Object(run.clone()).to_string()],
            )?;
            Ok::<_, rusqlite::Error>(run)
        })
        .unwrap()
    }

    /// The child's run ends with `status`, having said `said`.
    fn end_child(db: &Database, child: &str, status: &str, said: &str) {
        let run = set_run(
            db,
            child,
            &[
                ("status", json!(status)),
                ("startedAt", json!(NOW)),
                ("completedAt", json!(NOW)),
            ],
        );
        db.write(|transaction| {
            let id = format!("said:{child}");
            let message = json!({ "id": id, "threadId": child, "runId": run["id"], "nodeId": null,
                "role": "assistant", "text": said, "attachments": [], "streaming": false,
                "createdAt": NOW, "updatedAt": NOW });
            transaction.execute(
                "INSERT INTO orchestration_v2_projection_messages \
                 (message_id, thread_id, run_id, role, streaming, created_at, updated_at, payload_json) \
                 VALUES (?5, ?1, ?2, 'assistant', 0, ?3, ?3, ?4)",
                rusqlite::params![child, text(&run, "id"), NOW, message.to_string(), id],
            )
        })
        .unwrap();
    }

    fn task(db: &Database, id: &str) -> Value {
        db.read(|transaction| tasks_of(transaction, COORDINATOR))
            .unwrap()
            .into_iter()
            .find(|task| text(task, "id") == Some(id))
            .map(Value::Object)
            .unwrap()
    }

    fn parent_run(db: &Database) -> Value {
        Value::Object(
            db.read(|transaction| runs_of(transaction, COORDINATOR))
                .unwrap()
                .remove(0),
        )
    }

    fn finalize_now(db: &Database, child: &str) -> Option<Finalized> {
        db.write(|transaction| finalize(transaction, child, NOW))
            .unwrap()
            .pop()
    }

    #[test]
    fn notification_ownership_checks_only_the_latest_tag_after_the_original_result() {
        use super::super::followup::{Owner, owner};
        let parent = coordinator(steers(), "running", "running");
        let (_, child) = delegate(&parent.db, "initial", "always");
        let mut notice =
            super::super::follow::wake_message("notice".into(), "previous", &json!(1), &[]);
        notice.delegated_completion = None;
        notice.notification = Some(json!({"source":{"kind":"command"},"outcome":"completed"}));
        parent
            .db
            .write(|tx| {
                let thread = Child::read(tx, &child)?.unwrap().thread;
                let original = tasks_of(tx, COORDINATOR)?.pop().unwrap();
                let save = |task| {
                    let update = task_event(COORDINATOR, task, NOW);
                    crate::threads::append_events(tx, None, &[(&update, None)]).map(|_| ())
                };
                let older = task_with(&original, &[("id", json!("older"))]);
                let latest = task_with(&original, &[("id", json!("latest"))]);
                save(older)?;
                save(latest.clone())?;
                let runs = ["older", "latest"]
                    .map(|id| schemas::ordered(&[("delegatedTaskId", json!(id))]));
                let choose = |source: Option<&Record>| owner(tx, &thread, &notice, &runs, source);
                assert!(matches!(choose(None)?, Some(Owner::Original)));
                save(task_with(
                    &original,
                    &[("status", json!("completed")), ("result", json!("Done"))],
                ))?;
                assert!(matches!(choose(None)?,Some(Owner::Continue(id)) if id=="latest"));
                for changes in [
                    vec![("cancelledRunId", json!("cancelled"))],
                    vec![
                        ("status", json!("completed")),
                        ("result", json!("Finished")),
                    ],
                ] {
                    save(task_with(&latest, &changes))?;
                    // A closed latest tag starts a new task even with an older task open.
                    assert!(matches!(choose(None)?, Some(Owner::New(_))));
                    assert!(choose(Some(&runs[1]))?.is_none());
                    assert!(
                        matches!(choose(Some(&runs[0]))?,Some(Owner::Continue(id)) if id=="older")
                    );
                }
                Ok::<_, rusqlite::Error>(())
            })
            .unwrap();
    }

    #[test]
    fn nested_wakes_and_pending_work_belong_to_the_requesting_task() {
        let parent = coordinator(steers(), "running", "running");
        let (original, child) = delegate(&parent.db, "nested", "always");
        parent.db.read(|tx| {
            let mut state = Child::read(tx, &child)?.unwrap();
            let record = |value: Value| value.as_object().unwrap().clone();
            state.runs.extend([
                record(json!({"id":"tag","delegatedTaskId":"next","status":"completed","ordinal":2})),
                record(json!({"id":"wake","status":"completed","ordinal":3})),
                record(json!({"id":"last","status":"completed","ordinal":4})),
                record(json!({"id":"held","delegatedTaskId":"next","status":"queued","queueHeld":true,"ordinal":5})),
                record(json!({"id":"cut","delegatedTaskId":"next","status":"cancelled","ordinal":6})),
            ]);
            for (id, source) in [("last","wake"),("wake","tag")] {
                state.messages.push(record(json!({"runId":id,"delegatedCompletion":{"parentRunId":source}})));
            }
            let first = state.runs[0]["id"].clone();
            state.subagents.push(record(json!({"runId":first,"status":"running"})));
            state.provider_threads.push(record(json!({"pendingBackgroundTasks":[{"runId":first,"awaited":true}]})));
            assert_eq!(state.clone().for_task(&original).runs.len(),1);
            let mut next = state.for_task("next");
            let progress = next.task_progress(tx,true)?;
            assert!(progress.result_available);
            assert_eq!(progress.result_run.unwrap()["id"],"last");
            next.runs[1].insert("status".into(),json!("running"));
            next.runs[2].insert("status".into(),json!("queued"));
            let progress = next.task_progress(tx,true)?;
            assert!(progress.working);
            assert_eq!(progress.result_run.unwrap()["id"],"wake");
            Ok::<_,rusqlite::Error>(())
        }).unwrap();
    }

    #[test]
    fn restart_keeps_the_source_task_without_admitting_an_ordinary_follow_up() {
        let parent = coordinator(steers(), "running", "running");
        let (task, child) = delegate(&parent.db, "resume", "always");
        end_child(&parent.db, &child, "interrupted", "Partial");
        let source = set_run(&parent.db, &child, &[("delegatedTaskId", json!(task))]);
        let mut msg = super::super::follow::wake_message(
            "resume-msg".into(),
            "r1",
            &json!(1),
            std::slice::from_ref(&task),
        );
        msg.delegated_completion = None;
        msg.queue = false;
        msg.text = "Resume".into();
        parent
            .db
            .read(|tx| {
                let plan = |m: &crate::turns::intake::Message| {
                    crate::turns::intake::message(tx, &child, "restart", m, &Claude, 1800000000000)
                };
                assert!(plan(&msg)?.is_err());
                msg.restart_continuation_of = Some(text(&source, "id").unwrap().into());
                let events = plan(&msg)?.unwrap().events;
                assert_eq!(
                    events
                        .iter()
                        .find(|e| e.kind == "run.created")
                        .unwrap()
                        .payload["delegatedTaskId"],
                    task
                );
                Ok::<_, rusqlite::Error>(())
            })
            .unwrap();
    }

    #[test]
    fn a_restart_effect_holds_the_result_until_its_outcome_is_known() {
        let parent = coordinator(steers(), "running", "running");
        let (task_id, child) = delegate(&parent.db, "restart", "always");
        end_child(&parent.db, &child, "interrupted", "Partial");
        let effect = parent.db.write(|tx| {
            let run = runs_of(tx, &child)?.pop().unwrap();
            let id = format!("effect:restart-continuation:{}", text(&run, "id").unwrap());
            crate::threads::effects::enqueue(tx, "recover", &child, &[crate::threads::decide::Effect {
                id: id.clone(),
                request: json!({"type":"provider-runtime.continue","sourceRunId":run["id"]}),
            }])?;
            Ok::<_, rusqlite::Error>(id)
        }).unwrap();
        assert!(finalize_now(&parent.db, &child).is_none());
        assert!(task(&parent.db, &task_id)["result"].is_null());
        assert!(parent.db.read(|tx| owes_result(tx, &child)).unwrap());
        let mark = |state: &str| {
            parent
                .db
                .write(|tx| {
                    tx.execute(
                        "UPDATE orchestration_v2_effect_outbox SET status=?1 WHERE effect_id=?2",
                        [state, &effect],
                    )
                })
                .unwrap()
        };
        mark("running");
        assert!(finalize_now(&parent.db, &child).is_none());
        mark("succeeded");
        assert!(finalize_now(&parent.db, &child).is_some());
        assert_eq!(task(&parent.db, &task_id)["result"], "Partial");
        assert!(!parent.db.read(|tx| owes_result(tx, &child)).unwrap());
        assert!(finalize_now(&parent.db, &child).is_none());
    }

    #[test]
    fn recovery_fills_a_missing_result_without_repeating_its_transfer() {
        let parent = coordinator(steers(), "running", "running");
        let (task_id, child) = delegate(&parent.db, "repair", "settled_only");
        end_child(&parent.db, &child, "completed", "Saved");
        assert!(finalize_now(&parent.db, &child).is_some());
        parent
            .db
            .write(|tx| {
                tx.execute(
                    "UPDATE orchestration_v2_projection_subagents
             SET payload_json=json_remove(payload_json, '$.result') WHERE subagent_id=?1",
                    [&task_id],
                )
            })
            .unwrap();
        assert!(finalize_now(&parent.db, &child).is_some());
        assert_eq!(task(&parent.db, &task_id)["result"], "Saved");
        let count: i64 = parent
            .db
            .read(|tx| {
                tx.query_row(
                    "SELECT count(*) FROM orchestration_v2_projection_context_transfers
             WHERE type='subagent_result' AND source_thread_id=?1",
                    [&child],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn a_finished_child_gives_its_task_the_result_and_claims_the_parents_wake() {
        let parent = coordinator(steers(), "running", "running");
        let (task_id, child) = delegate(&parent.db, "c1", "always");
        // Nothing changes while the child works.
        assert!(finalize_now(&parent.db, &child).is_none());
        end_child(&parent.db, &child, "completed", "Found three files.");
        let finalized = finalize_now(&parent.db, &child).unwrap();
        assert_eq!(finalized.offer.as_deref(), Some("r1"));
        let task = task(&parent.db, &task_id);
        assert_eq!(
            (
                &task["status"],
                &task["result"],
                &task["completionDelivery"]["state"]
            ),
            (
                &json!("completed"),
                &json!("Found three files."),
                &json!("claimed")
            )
        );
        let cohort = &parent_run(&parent.db)["delegatedCompletion"];
        assert_eq!(cohort["disposition"], "open");
        assert_eq!(cohort["nextGeneration"], 2);
        assert_eq!(cohort["delivery"]["taskIds"], json!([task_id]));
        // The result was sent once.
        assert!(finalize_now(&parent.db, &child).is_none());
    }

    #[test]
    fn a_settled_only_task_is_read_by_the_turn_that_waits_on_it() {
        let parent = coordinator(steers(), "running", "running");
        let (task_id, child) = delegate(&parent.db, "c2", "settled_only");
        end_child(&parent.db, &child, "failed", "Half done.");
        let finalized = finalize_now(&parent.db, &child).unwrap();
        assert!(finalized.offer.is_none());
        let task = task(&parent.db, &task_id);
        assert_eq!(task["status"], "failed");
        assert!(task.get("completionDelivery").is_none());
        assert!(parent_run(&parent.db).get("delegatedCompletion").is_none());
        // A wait that ends without it hands the result to a wake, held while the run lives.
        let decided = parent
            .db
            .write(|transaction| {
                commands::wake_policy(transaction, COORDINATOR, &task_id, "always", NOW)
            })
            .unwrap()
            .unwrap();
        assert_eq!(
            at(&decided.plan.events[0].payload, "completionDelivery")["state"],
            "claimed"
        );
        assert_eq!(decided.plan.events[1].kind, "run.updated");
    }

    #[test]
    fn the_wake_reports_its_tasks_and_delivers_them_when_it_ends() {
        let parent = coordinator(steers(), "running", "running");
        let (task_id, child) = delegate(&parent.db, "c3", "always");
        end_child(&parent.db, &child, "completed", "Found three files.");
        finalize_now(&parent.db, &child).unwrap();
        let delivery = parent_run(&parent.db)["delegatedCompletion"]["delivery"].clone();
        let mut wake = crate::turns::intake::decode_message(
            json!({
                "type": "message.dispatch", "commandId": "w", "threadId": COORDINATOR,
                "messageId": delivery["messageId"], "text": "ignored", "attachments": [],
                "createdBy": "agent", "creationSource": "server",
                "dispatchMode": { "type": "queue_after_active" },
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        wake.delegated_completion =
            Some(json!({ "parentRunId": "r1", "generation": 1, "taskIds": [task_id] }));
        let plan = parent
            .db
            .write(|transaction| {
                let plan = crate::turns::intake::message(
                    transaction,
                    COORDINATOR,
                    "w",
                    &wake,
                    &Claude,
                    0,
                )?;
                Ok::<_, rusqlite::Error>(plan)
            })
            .unwrap()
            .unwrap();
        let stored = plan
            .events
            .iter()
            .find(|event| event.kind == "message.updated")
            .unwrap();
        assert!(
            text(&stored.payload, "text")
                .unwrap()
                .ends_with("[completed]:\nFound three files."),
            "{:?}",
            stored.payload
        );
        assert_eq!(
            at(&stored.payload, "delegatedCompletion")["taskIds"],
            json!([task_id])
        );
        // A wake whose delivery moved on is not dispatched.
        wake.delegated_completion =
            Some(json!({ "parentRunId": "r1", "generation": 2, "taskIds": [] }));
        let stale = parent
            .db
            .read(|transaction| {
                crate::turns::intake::message(transaction, COORDINATOR, "w2", &wake, &Claude, 0)
            })
            .unwrap();
        assert!(stale.is_err());
    }

    #[test]
    fn reading_a_result_acknowledges_it_and_a_stop_disposes_what_is_owed() {
        let parent = coordinator(steers(), "running", "running");
        let (read_id, read_child) = delegate(&parent.db, "c4", "always");
        let (owed_id, owed_child) = delegate(&parent.db, "c5", "always");
        for child in [&read_child, &owed_child] {
            end_child(&parent.db, child, "completed", "Done.");
            finalize_now(&parent.db, child).unwrap();
        }
        let resolution = Resolution::Acknowledge {
            observed_by: Some("r1".to_owned()),
        };
        let decided = parent
            .db
            .write(|transaction| {
                commands::resolve(transaction, COORDINATOR, &read_id, &resolution, NOW)
            })
            .unwrap()
            .unwrap();
        assert_eq!(
            *at(&decided.plan.events[0].payload, "completionDelivery"),
            json!({ "state": "acknowledged", "observedByRunId": "r1" })
        );
        // The wake was not dispatched yet, so it now reports only the other task.
        assert_eq!(
            at(&decided.plan.events[1].payload, "delegatedCompletion")["delivery"]["taskIds"],
            json!([owed_id])
        );
        let mut events = Vec::new();
        parent
            .db
            .read(|transaction| {
                let runs = runs_of(transaction, COORDINATOR)?;
                dispose_cohorts(
                    transaction,
                    COORDINATOR,
                    &runs,
                    Disposal::Stop,
                    NOW,
                    &mut events,
                )
            })
            .unwrap();
        assert_eq!(
            *at(&events[0].payload, "delegatedCompletion"),
            json!({ "disposition": "stopped", "nextGeneration": 2, "delivery": null })
        );
        let disposed: Vec<&str> = events[1..]
            .iter()
            .filter(|event| at(&event.payload, "completionDelivery")["state"] == "disposed")
            .filter_map(|event| text(&event.payload, "id"))
            .collect();
        // Both are still owed in the store: the acknowledgement above was not committed.
        assert!(disposed.contains(&owed_id.as_str()));
    }

    #[test]
    fn a_cancelled_task_ends_with_the_run_it_stopped_and_wakes_no_one() {
        let parent = coordinator(steers(), "running", "running");
        let (task_id, child) = delegate(&parent.db, "c6", "always");
        set_run(
            &parent.db,
            &child,
            &[("status", json!("running")), ("startedAt", json!(NOW))],
        );
        let marker = parent
            .db
            .read(|transaction| {
                commands::cancel_marker(transaction, COORDINATOR, &task_id, &child, NOW)
            })
            .unwrap()
            .unwrap();
        let child_run = Value::Object(
            parent
                .db
                .read(|transaction| runs_of(transaction, &child))
                .unwrap()
                .remove(0),
        );
        assert_eq!(*at(&marker.payload, "cancelledRunId"), child_run["id"]);
        parent
            .db
            .write(|transaction| {
                crate::threads::append_events(transaction, None, &[(&marker, None)]).map(|_| ())
            })
            .unwrap();
        // The child's turn finished before the interrupt reached it.
        end_child(&parent.db, &child, "completed", "Done anyway.");
        let finalized = finalize_now(&parent.db, &child).unwrap();
        assert!(finalized.offer.is_none());
        let task = task(&parent.db, &task_id);
        assert_eq!(
            (&task["status"], &task["completionDelivery"]["state"]),
            (&json!("interrupted"), &json!("disposed"))
        );
    }
}
