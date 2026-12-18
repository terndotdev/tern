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
//!
//! What the task's progress, its delivery, a run's result, a wake's end and a disposal decide
//! from the records they read is `tern-server-threads-model`'s `threads::delegation`; this module
//! reads the records through `Store`, allocates the wake's message id, cancels a queued wake run
//! and commits what comes back.

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};
use tern_server_threads_model::threads::delegation::{
    self as decide, Reads, ResultReads, cancel_covers, run_outcome, terminal_status,
};

use crate::threads::decide::Event;
use crate::threads::thread::{self, Thread};
use crate::turns::{ids, schemas};

pub(crate) use tern_server_threads_model::threads::delegation::{
    Child, DeliveryPlan, Disposal, Progress, Record, at, completion_text, delivery_state,
    delivery_value, event, live, plan_events, run_event, run_with_cohort, task_event,
    task_terminal, task_with, text, wake_detail,
};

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

/// The child thread's records its task's progress reads, `None` when the thread is missing or
/// unreadable.
pub(crate) fn read_child(
    transaction: &Transaction<'_>,
    child_id: &str,
) -> rusqlite::Result<Option<Child>> {
    let Some(Ok(thread)) = thread::read(transaction, child_id)? else {
        return Ok(None);
    };
    child_with_runs(transaction, thread, runs_of(transaction, child_id)?).map(Some)
}

/// A thread wait already loaded and checked the thread and its runs in this transaction.
pub(crate) fn child_with_runs(
    transaction: &Transaction<'_>,
    thread: Thread,
    runs: Vec<Record>,
) -> rusqlite::Result<Child> {
    let child_id = thread.id();
    Ok(Child {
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

/// `Child::task_progress`, asking the store whether a run's restart continuation is pending.
pub(crate) fn task_progress(
    tx: &Transaction<'_>,
    child: &Child,
    unsettled: bool,
) -> rusqlite::Result<Progress> {
    child.task_progress(unsettled, |run_id| {
        super::super::agents::continuation_pending(tx, run_id)
    })
}

/// `Child::awaits_restart`, asking the store whether a run's restart continuation is pending.
pub(crate) fn awaits_restart(
    tx: &Transaction<'_>,
    child: &Child,
    result: &Record,
) -> rusqlite::Result<bool> {
    child.awaits_restart(result, |run_id| {
        super::super::agents::continuation_pending(tx, run_id)
    })
}

/// The records a delegated task's decisions read, in the caller's transaction.
struct Store<'a, 'b>(&'a Transaction<'b>);

impl Reads for Store<'_, '_> {
    type Error = rusqlite::Error;

    fn message(&mut self, thread_id: &str, message_id: &str) -> rusqlite::Result<Option<Record>> {
        message(self.0, thread_id, message_id)
    }

    fn run(&mut self, run_id: &str) -> rusqlite::Result<Option<Record>> {
        row(
            self.0,
            "SELECT payload_json FROM orchestration_v2_projection_runs WHERE run_id = ?1",
            [run_id],
        )
    }

    fn tasks(&mut self, thread_id: &str) -> rusqlite::Result<Vec<Record>> {
        tasks_of(self.0, thread_id)
    }

    fn message_count(&mut self, thread_id: &str) -> rusqlite::Result<i64> {
        message_count(self.0, thread_id)
    }

    fn thread_run(&mut self, thread_id: &str, run_id: &str) -> rusqlite::Result<Option<Record>> {
        row(
            self.0,
            "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 AND run_id = ?2",
            [thread_id, run_id],
        )
    }

    fn capturing(&mut self, run_id: &str) -> rusqlite::Result<bool> {
        self.0
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM orchestration_v2_effect_outbox \
                 WHERE effect_id = ?1 AND status IN ('pending', 'running'))",
            )?
            .query_row([format!("effect:checkpoint.capture:{run_id}")], |row| {
                row.get(0)
            })
    }

    fn thread(&mut self, thread_id: &str) -> rusqlite::Result<Option<Thread>> {
        Ok(thread::read(self.0, thread_id)?.and_then(Result::ok))
    }
}

impl ResultReads for Store<'_, '_> {
    type Error = rusqlite::Error;

    fn result_items(&mut self, thread_id: &str, run_id: &str) -> rusqlite::Result<Vec<Record>> {
        rows(
            self.0,
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 \
               AND type IN ('assistant_message', 'error', 'system_notice', 'run_interrupt_result') \
             ORDER BY ordinal ASC",
            [thread_id, run_id],
        )
    }

    fn assistant_messages(
        &mut self,
        thread_id: &str,
        run_id: &str,
    ) -> rusqlite::Result<Vec<Record>> {
        rows(
            self.0,
            "SELECT payload_json FROM orchestration_v2_projection_messages \
             WHERE thread_id = ?1 AND run_id = ?2 AND role = 'assistant'",
            [thread_id, run_id],
        )
    }

    fn stop_notice(&mut self, thread_id: &str, run_id: &str) -> rusqlite::Result<Option<Record>> {
        for signal in ["provider-stop-reason", "interrupt-result"] {
            let notice = row(
                self.0,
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

    fn executed_model(
        &mut self,
        thread_id: &str,
        attempt_id: &str,
    ) -> rusqlite::Result<Option<String>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT json_extract(payload_json, '$.model') FROM orchestration_v2_projection_provider_turns \
                 WHERE thread_id = ?1 AND run_attempt_id = ?2 ORDER BY ordinal DESC LIMIT 1",
            )?
            .query_row([thread_id, attempt_id], |row| row.get(0))
            .optional()?
            .flatten())
    }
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

/// `planDelegatedCompletionDelivery`: how the parent learns of `updated`, the task as it ends.
pub(crate) fn plan_delivery(
    transaction: &Transaction<'_>,
    parent: &Thread,
    parent_run: Option<&Record>,
    task: &Record,
    updated: Record,
    now: &str,
) -> rusqlite::Result<DeliveryPlan> {
    decide::plan_delivery(
        &mut Store(transaction),
        parent,
        parent_run,
        task,
        updated,
        now,
        ids::allocate_message,
    )
}

fn message_count(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "SELECT COUNT(*) FROM orchestration_v2_projection_messages WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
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
    let Some(child) = read_child(transaction, child_id)? else {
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
    let progress = task_progress(transaction, &child, cancelled_run.is_none())?;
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
    let result = decide::result_for_run(&mut Store(transaction), &child, &reported)?;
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
                Value::Object(decide::source_point_order(point)),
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
    let Some(child) = read_child(transaction, child_id)? else {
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

/// `finalizeDelegatedCompletionDelivery`: the wake run `run_id` ended, so its tasks were
/// delivered (or go back to pending when it was cancelled), and tasks that ended meanwhile get
/// the next wake. Answers the parent run whose wake to dispatch.
pub(crate) fn finish_wake(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    now: &str,
) -> rusqlite::Result<Option<Option<String>>> {
    let Some(end) = decide::finish_wake(
        &mut Store(transaction),
        thread_id,
        run_id,
        now,
        ids::allocate_message,
    )?
    else {
        return Ok(None);
    };
    let written: Vec<(&Event, Option<&str>)> =
        end.events.iter().map(|event| (event, None)).collect();
    crate::threads::append_events(transaction, None, &written)?;
    Ok(Some(end.offer))
}

/// `decide::dispose_queued_wake`, reading the parent's run and tasks in the cancellation's
/// transaction.
pub(crate) fn dispose_queued_wake(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Record,
    wake: &Record,
    now: &str,
) -> rusqlite::Result<Option<Vec<Event>>> {
    decide::dispose_queued_wake(&mut Store(transaction), thread_id, run, wake, now)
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

/// `decide::dispose_cohorts`, taking the queued wake a Stop or an interrupt disposes off the
/// queue with `control::cancellation`.
pub(crate) fn dispose_cohorts(
    transaction: &Transaction<'_>,
    thread_id: &str,
    runs: &[Record],
    disposal: Disposal<'_>,
    now: &str,
    events: &mut Vec<Event>,
) -> rusqlite::Result<()> {
    decide::dispose_cohorts(
        &mut Store(transaction),
        thread_id,
        runs,
        disposal,
        now,
        events,
        |wake_run| crate::threads::control::cancellation(transaction, thread_id, wake_run, now),
    )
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
                let thread = read_child(tx, &child)?.unwrap().thread;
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
            let mut state = read_child(tx, &child)?.unwrap();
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
            let progress = task_progress(tx, &next, true)?;
            assert!(progress.result_available);
            assert_eq!(progress.result_run.unwrap()["id"],"last");
            next.runs[1].insert("status".into(),json!("running"));
            next.runs[2].insert("status".into(),json!("queued"));
            let progress = task_progress(tx, &next, true)?;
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
