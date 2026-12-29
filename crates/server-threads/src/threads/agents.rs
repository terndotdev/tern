//! The server side of the thread tools agents call (`tern_thread_launch`, `tern_thread_send`,
//! `tern_thread_wait`, `tern_thread_organize`), ported from `ThreadManagementService.ts`
//! (`sendToThread`, `waitForThread`, `settleThread`, `settleAfterRun`). The tools run in the
//! bridge on upstream's toolkits; what they ask of the server comes here as the bridge's
//! `threads.*` requests (`own::mod`), and answers in upstream's shapes: a run, a delivery, or one
//! of `ThreadManagementService`'s tagged errors.
//!
//! An agent's launch is `launch::Threads::launch_agent`, and its other commands (an unsettle, a
//! queue edit) go through `Threads::dispatch_with`, both with the modes of the agent they are
//! sent for (`DispatchModeLimit`).
//!
//! What a send, a wait and a settle decide of what they read is `tern-server-threads-model`'s
//! `threads::agents`; the reads stay here, in the order they ran.

use std::collections::HashSet;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};
use tern_server_provider::failure::terminal_failure;
use tern_server_threads_model::threads::agents::{
    self as model, Decision, MAX_WAIT, Outcome, Send, Wait, latest_run, load_error, tagged,
};

use super::delegation::completion::{Record, awaits_restart, child_with_runs};
use super::{Answer, Threads, control, read_receipt, thread};
use crate::turns::BackgroundWaitError;
use crate::unwind::unfinished;

pub use tern_server_threads_model::threads::agents::limit;

fn text<'a>(record: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// A thread and its runs.
type ThreadRuns = (thread::Thread, Vec<Map<String, Value>>);

/// `getProjectThreadRecords`: the thread and its runs, when it is in the project and not deleted.
fn project_thread(
    transaction: &Transaction<'_>,
    project_id: &str,
    thread_id: &str,
) -> rusqlite::Result<Result<ThreadRuns, Value>> {
    let read = thread::read(transaction, thread_id)?;
    let thread = match model::project_thread(project_id, thread_id, read) {
        Ok(thread) => thread,
        Err(error) => return Ok(Err(error)),
    };
    let runs = control::runs(transaction, thread_id)?;
    Ok(Ok((thread, runs)))
}

/// `latestSteerableRun`: the latest run whose active attempt has a provider turn running.
fn latest_steerable_run(
    transaction: &Transaction<'_>,
    thread_id: &str,
    runs: &[Map<String, Value>],
) -> rusqlite::Result<Option<String>> {
    model::latest_steerable_run(runs, |attempt| {
        transaction
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_turns \
                 WHERE thread_id = ?1 AND run_attempt_id = ?2 AND status = 'running')",
            )?
            .query_row([thread_id, attempt], |row| row.get(0))
    })
}

/// `restartContinuationPending`: the run's restart continuation is still to run.
pub(super) fn continuation_pending(
    transaction: &Transaction<'_>,
    run_id: &str,
) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_effect_outbox \
             WHERE effect_id = ?1 AND status IN ('pending', 'running'))",
        )?
        .query_row([format!("effect:restart-continuation:{run_id}")], |row| {
            row.get(0)
        })
}

/// A completion wake can answer after the selected run. Use the same progress as the
/// parent observing this thread, including work delegated by its children.
fn delegated_work_result(
    transaction: &Transaction<'_>,
    thread: thread::Thread,
    runs: Vec<Record>,
) -> rusqlite::Result<Option<Record>> {
    let child = child_with_runs(transaction, thread, runs)?;
    let progress = child.progress(false);
    let Some(result) = progress.result_run else {
        return Ok(model::resultless(&child.runs).cloned());
    };
    if !progress.result_available {
        return Ok(None);
    }
    if awaits_restart(transaction, &child, &result)?
        || super::delegation::completion::owes_result(transaction, child.thread.id())?
    {
        return Ok(None);
    }
    Ok(Some(result))
}

/// What a wait reads each time something changes: `Err` with the error it answers.
fn wait_outcome(
    transaction: &Transaction<'_>,
    project_id: &str,
    thread_id: &str,
    run_id: &str,
    until_output: bool,
    until_delegated: bool,
) -> rusqlite::Result<Result<Outcome, Value>> {
    let (thread, runs) = match project_thread(transaction, project_id, thread_id)? {
        Ok(records) => records,
        Err(error) => return Ok(Err(error)),
    };
    let run = match model::waited_run(thread_id, &runs, run_id) {
        Ok(run) => run,
        Err(error) => return Ok(Err(error)),
    };
    let pending = model::may_continue(run)
        && continuation_pending(transaction, text(run, "id").unwrap_or_default())?;
    let failure = if model::reads_failure(run) {
        let failure = control::root_failure(transaction, run)?.map_or(Value::Null, Value::Object);
        Some(terminal_failure(&failure).into_owned())
    } else {
        None
    };
    let ended = model::wait_ended(run, pending, until_output);
    let run = run.clone();
    let result_run = if ended && until_delegated {
        delegated_work_result(transaction, thread, runs)?
    } else {
        None
    };
    Ok(Ok(Outcome::of(
        run,
        failure,
        ended,
        until_delegated,
        result_run,
    )))
}

/// The message, its run and its user message item, after a send.
type Sent = (
    Map<String, Value>,
    Map<String, Value>,
    Option<Map<String, Value>>,
);

fn sent_records(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message_id: &str,
) -> rusqlite::Result<Option<Sent>> {
    let Some(message) = control::message(transaction, thread_id, message_id)? else {
        return Ok(None);
    };
    let Some(run_id) = text(&message, "runId").map(str::to_owned) else {
        return Ok(None);
    };
    let Some(run) = control::runs(transaction, thread_id)?
        .into_iter()
        .find(|run| text(run, "id") == Some(&run_id))
    else {
        return Ok(None);
    };
    let item: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND type = 'user_message' \
               AND json_extract(payload_json, '$.messageId') = ?2",
        )?
        .query_row([thread_id, message_id], |row| row.get(0))
        .optional()?;
    let item = item.and_then(|item| serde_json::from_str(&item).ok());
    Ok(Some((message, run, item)))
}

/// Whether a restart stopped the turn it steered and runs as the next turn: the command
/// interrupted a run other than its own.
fn restarted_as_next_turn(
    transaction: &Transaction<'_>,
    command_id: &str,
    run_id: &str,
) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_events \
             WHERE command_id = ?1 AND event_type = 'turn-item.updated' \
               AND json_extract(payload_json, '$.type') = 'run_interrupt_request' \
               AND json_extract(payload_json, '$.runId') IS NOT ?2)",
        )?
        .query_row([command_id, run_id], |row| row.get(0))
}

impl Threads {
    pub async fn await_background_tasks(
        &self,
        caller: &crate::mcp::ThreadCaller,
        task_ids: &[&str],
        waiting: bool,
    ) -> Result<Vec<String>, BackgroundWaitError> {
        self.turns
            .await_background_tasks(caller, task_ids, waiting)
            .await
    }

    /// `ThreadManagementService.sendToThread`: an agent's message to a thread, which starts a
    /// turn, queues, steers the running turn or restarts it as `mode` says. Answers
    /// `{ run, message, turnItem, delivery, sequence }`.
    pub fn send<'a>(self: &'a Arc<Self>, input: &'a Value) -> BoxFuture<'a, Answer> {
        Box::pin(self.send_inner(input))
    }

    async fn send_inner(self: &Arc<Self>, input: &Value) -> Answer {
        let Some((object, send)) = input
            .as_object()
            .and_then(|object| Some((object, Send::read(object)?)))
        else {
            return Answer::Defect("The thread send payload does not match its schema.".to_owned());
        };
        let db = self.db.clone();
        let (project, thread) = (send.project_id.clone(), send.thread_id.clone());
        let command = send.command_id.clone();
        let read = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                let (thread_record, runs) = match project_thread(transaction, &project, &thread)? {
                    Ok(found) => found,
                    Err(error) => return Ok(Err(error)),
                };
                if thread_record.archived() {
                    return Ok(Err(tagged(
                        "ThreadManagementThreadArchivedError",
                        format!("Thread {thread} is archived and cannot receive messages."),
                        json!({ "threadId": thread }),
                    )));
                }
                let steerable = latest_steerable_run(transaction, &thread, &runs)?;
                let replay = read_receipt(transaction, &command)?.is_some();
                Ok::<_, rusqlite::Error>(Ok((steerable, replay)))
            })
        })
        .await;
        let (steerable, replay) = match read {
            Ok(Ok(Ok(read))) => read,
            Ok(Ok(Err(error))) => return Answer::Exit(Err(error)),
            Ok(Err(error)) => {
                return Answer::Exit(Err(load_error(
                    &send.project_id,
                    &send.thread_id,
                    error.to_string(),
                )));
            }
            Err(error) => {
                return Answer::Exit(Err(load_error(
                    &send.project_id,
                    &send.thread_id,
                    error.to_string(),
                )));
            }
        };
        if let Some(error) = send.refusal(steerable.as_deref(), replay) {
            return Answer::Exit(Err(error));
        }
        let command = send.command(object, steerable.as_deref());
        let dispatched = match self.dispatch_with(&command, limit(input)).await {
            Answer::Exit(Ok(dispatched)) => dispatched,
            other => return other,
        };
        let db = self.db.clone();
        let (thread, message, command) = (
            send.thread_id.clone(),
            send.message_id.clone(),
            send.command_id.clone(),
        );
        let sent = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                let Some((message_record, run, item)) =
                    sent_records(transaction, &thread, &message)?
                else {
                    return Ok(None);
                };
                let restarted = restarted_as_next_turn(
                    transaction,
                    &command,
                    text(&run, "id").unwrap_or_default(),
                )?;
                Ok::<_, rusqlite::Error>(Some((message_record, run, item, restarted)))
            })
        })
        .await;
        let Ok(Ok(Some((message, run, item, restarted)))) = sent else {
            return Answer::Exit(Err(send.not_durable()));
        };
        Answer::Exit(send.answer(&dispatched, message, run, item, restarted))
    }

    /// `ThreadManagementService.waitForThread`: waits until the run (the thread's latest when
    /// none is named), followed through restart continuations, ends, or `timeoutMs` passes.
    /// With `untilDelegatedWorkSettled`, also wait for the thread's work and report the
    /// run that answered as `resultRun`, keeping the selected run in `run`.
    pub fn wait<'a>(self: &'a Arc<Self>, input: &'a Value) -> BoxFuture<'a, Answer> {
        Box::pin(self.wait_inner(input))
    }

    async fn wait_inner(self: &Arc<Self>, input: &Value) -> Answer {
        let Some(wait) = input.as_object().and_then(Wait::read) else {
            return Answer::Defect("The thread wait payload does not match its schema.".to_owned());
        };
        let (project_id, thread_id) = (wait.project_id.clone(), wait.thread_id.clone());
        let (until_output, until_delegated) = (wait.until_output, wait.until_delegated);
        // Subscribed before the first read, so a change between them still wakes the wait.
        let mut changes = self.db.changes();
        let db = self.db.clone();
        let asked = wait.clone();
        let first = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                let runs = match project_thread(transaction, &asked.project_id, &asked.thread_id)? {
                    Ok((_, runs)) => runs,
                    Err(error) => return Ok(Err(error)),
                };
                Ok::<_, rusqlite::Error>(asked.selected(&runs).map(|run| run.cloned()))
            })
        })
        .await;
        let selected = match first {
            Ok(Ok(Ok(selected))) => selected,
            Ok(Ok(Err(error))) => return Answer::Exit(Err(error)),
            Ok(Err(error)) => {
                return Answer::Exit(Err(load_error(&project_id, &thread_id, error.to_string())));
            }
            Err(error) => {
                return Answer::Exit(Err(load_error(&project_id, &thread_id, error.to_string())));
            }
        };
        let Some(selected) = selected else {
            return Answer::Exit(Ok(wait.no_run()));
        };
        let run_id = text(&selected, "id").unwrap_or_default().to_owned();
        let evaluate = || {
            let db = self.db.clone();
            let (project, thread, run) = (project_id.clone(), thread_id.clone(), run_id.clone());
            async move {
                tokio::task::spawn_blocking(move || {
                    db.read(|transaction| {
                        wait_outcome(
                            transaction,
                            &project,
                            &thread,
                            &run,
                            until_output,
                            until_delegated,
                        )
                    })
                })
                .await
                .map_err(unfinished)?
                .map_err(|error| error.to_string())
            }
        };
        let answer = |outcome: Outcome| Answer::Exit(Ok(wait.answer(outcome)));
        let deadline = tokio::time::Instant::now() + wait.timeout;
        loop {
            match evaluate().await {
                Ok(Ok(outcome)) if outcome.settled => return answer(outcome),
                Ok(Ok(_)) => {}
                Ok(Err(error)) => return Answer::Exit(Err(error)),
                Err(error) => {
                    return Answer::Exit(Err(load_error(&project_id, &thread_id, error)));
                }
            }
            // An unrelated writer can keep changed() ready even past the deadline.
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Ok(Ok(())) => {}
                // Timed out, or the database closed: the last read decides.
                _ => break,
            }
        }
        match evaluate().await {
            Ok(Ok(outcome)) => answer(outcome),
            Ok(Err(error)) => Answer::Exit(Err(error)),
            Err(error) => Answer::Exit(Err(load_error(&project_id, &thread_id, error))),
        }
    }

    /// `ThreadManagementService.settleThread`: `thread.settle`, or, when the thread's own agent
    /// settles it while a run is under way, a settle once that run ends (`settleAfterRun`).
    pub async fn settle_thread(self: &Arc<Self>, input: &Value) -> Answer {
        let Some(object) = input.as_object() else {
            return Answer::Defect(
                "The thread settle payload does not match its schema.".to_owned(),
            );
        };
        let (Some(command_id), Some(thread_id)) = (
            model::trimmed(object, "commandId"),
            model::trimmed(object, "threadId"),
        ) else {
            return Answer::Defect(
                "The thread settle payload does not match its schema.".to_owned(),
            );
        };
        if object.get("byOwnAgent") == Some(&json!(true)) {
            let db = self.db.clone();
            let thread = thread_id.clone();
            let active =
                tokio::task::spawn_blocking(move || {
                    db.read(|transaction| {
                        let Some(Ok(record)) = thread::read(transaction, &thread)? else {
                            return Ok(None);
                        };
                        let runs = control::runs(transaction, &thread)?;
                        let active = model::active_run(&runs).map(str::to_owned);
                        Ok::<_, rusqlite::Error>(active.map(|run| {
                            (record.text("projectId").unwrap_or_default().to_owned(), run)
                        }))
                    })
                })
                .await
                .ok()
                .and_then(Result::ok)
                .flatten();
            if let Some((project_id, run_id)) = active {
                let this = self.clone();
                tokio::spawn(async move {
                    this.settle_after_run(&project_id, &thread_id, &run_id)
                        .await;
                });
                return Answer::Exit(Ok(json!({ "settlesWhenTurnEnds": true })));
            }
        }
        self.dispatch_with(
            &model::settle_command(&command_id, &thread_id),
            limit(input),
        )
        .await
    }

    /// `settleAfterRun`: once the run ends completed, settles the thread unless a message steered
    /// into the run after the request, a person's message follows it, or a later run is still
    /// going.
    async fn settle_after_run(self: &Arc<Self>, project_id: &str, thread_id: &str, run_id: &str) {
        let requested_at = jiff::Timestamp::now();
        let waited = self
            .wait(&model::settle_wait(project_id, thread_id, run_id))
            .await;
        let Answer::Exit(Ok(waited)) = waited else {
            return;
        };
        let Some(ended_run) = model::completed_run(&waited).map(str::to_owned) else {
            return;
        };
        let mut changes = self.db.changes();
        let deadline = tokio::time::Instant::now() + MAX_WAIT;
        loop {
            let db = self.db.clone();
            let (thread, ended) = (thread_id.to_owned(), ended_run.clone());
            let decided = tokio::task::spawn_blocking(move || {
                db.read(|transaction| settle_decision(transaction, &thread, &ended, requested_at))
            })
            .await
            .ok()
            .and_then(Result::ok);
            match decided {
                Some(Decision::Leave) | None => return,
                Some(Decision::Settle { latest, sequence }) => {
                    let command =
                        model::settle_after_run_command(run_id, sequence, thread_id, &latest);
                    // A notification can start between the read and the guarded settle.
                    if let Answer::Exit(Ok(_)) = self.dispatch(&command).await {
                        return;
                    }
                }
                Some(Decision::Wait) => {}
            }
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Ok(Ok(())) => {}
                _ => return,
            }
        }
    }
}

/// `settleAfterRun`'s `trySettle`: the reads, each after the decision before it left the settle
/// open, for `threads::agents`.
fn settle_decision(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    requested_at: jiff::Timestamp,
) -> rusqlite::Result<Decision> {
    let after_request = |at: Option<&str>| {
        at.and_then(|at| at.parse::<jiff::Timestamp>().ok())
            .is_some_and(|at| at >= requested_at)
    };
    let steered: Vec<Option<String>> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.completedAt') \
             FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 AND type = 'user_message' \
               AND json_extract(payload_json, '$.inputIntent') IN ('steer', 'promoted_queued_to_steer')",
        )?
        .query_map([thread_id, run_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if model::steered_after(&steered, after_request) {
        return Ok(Decision::Leave);
    }
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(Decision::Leave);
    };
    if model::watched_after(&thread, after_request) {
        return Ok(Decision::Leave);
    }
    let runs = control::runs(transaction, thread_id)?;
    let Some(later) = model::later_runs(&runs, run_id) else {
        return Ok(Decision::Leave);
    };
    // Send cancels a queued run and moves its message into the running turn.
    let mut following = Vec::new();
    for run in later {
        if let Some(id) = model::moved_message(run)
            && model::moved_into(
                control::message(transaction, thread_id, id)?.as_ref(),
                run_id,
            )
        {
            continue;
        }
        following.push(run);
    }
    let mut automatic = HashSet::new();
    let mut person = false;
    for run in &following {
        let messages = transaction
            .prepare_cached(
                "SELECT message_id, payload_json FROM orchestration_v2_projection_messages \
                 WHERE thread_id = ?1 AND json_extract(payload_json, '$.runId') = ?2 \
                   AND json_extract(payload_json, '$.role') = 'user'",
            )?
            .query_map([thread_id, text(run, "id").unwrap_or_default()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, payload) in messages {
            let message: Map<String, Value> = serde_json::from_str(&payload).unwrap_or_default();
            if model::automatic(&message) {
                automatic.insert(id);
            } else {
                person = true;
            }
        }
    }
    if let Some(decided) = model::following(&following, &automatic, person) {
        return Ok(decided);
    }
    let Some(latest) = latest_run(&runs).and_then(|run| text(run, "id")) else {
        return Ok(Decision::Leave);
    };
    let sequence = crate::threads::records::latest_sequence(transaction, thread_id)?;
    Ok(Decision::Settle {
        latest: latest.to_owned(),
        sequence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turns::intake::Limit;

    fn run(id: &str, ordinal: i64, continues: Option<&str>) -> Map<String, Value> {
        let mut run = json!({ "id": id, "ordinal": ordinal, "status": "completed" });
        if let Some(source) = continues {
            run["restartContinuationOfRunId"] = json!(source);
        }
        run.as_object().cloned().unwrap()
    }

    #[test]
    fn terminal_waits_keep_failures_cancellations_and_rollbacks() {
        use crate::turns::intake::tests::{COORDINATOR, coordinator, steers};

        for status in ["failed", "cancelled", "rolled_back"] {
            let fixture = coordinator(steers(), status, status);
            fixture
                .db
                .read(|tx| {
                    let outcome = wait_outcome(tx, "p", COORDINATOR, "r1", false, true)?.unwrap();
                    assert!(outcome.settled);
                    assert_eq!(outcome.run["status"], status);
                    assert_eq!(outcome.result_run.unwrap()["status"], status);
                    if status == "failed" {
                        assert!(outcome.run["failure"].is_object());
                    }
                    let wrong = wait_outcome(tx, "other", COORDINATOR, "r1", false, true)?
                        .err()
                        .unwrap();
                    assert_eq!(wrong["_tag"], "ThreadManagementThreadNotFoundError");
                    Ok::<_, rusqlite::Error>(())
                })
                .unwrap();
        }
    }

    #[test]
    fn a_later_result_waits_for_its_restart_even_when_the_selected_run_ended() {
        use crate::threads::{decide::Effect, effects};
        use crate::turns::intake::tests::{COORDINATOR, coordinator, steers};

        let fixture = coordinator(steers(), "completed", "completed");
        fixture.db.write(|tx| {
            let (thread, mut runs) = project_thread(tx, "p", COORDINATOR)?.unwrap();
            let mut later = run("wake", 2, None);
            later.insert("startedAt".into(), json!("2026-12-10T16:01:00.000Z"));
            runs.push(later);
            let id = "effect:restart-continuation:wake";
            effects::enqueue(tx, "restart", COORDINATOR, &[Effect {
                id: id.into(),
                request: json!({"type": "restart-continuation"}),
            }])?;
            assert!(delegated_work_result(tx, thread.clone(), runs.clone())?.is_none());
            tx.execute(
                "UPDATE orchestration_v2_effect_outbox SET status = 'succeeded' WHERE effect_id = ?1",
                [id],
            )?;
            assert_eq!(delegated_work_result(tx, thread, runs)?.unwrap()["id"], "wake");
            Ok::<_, rusqlite::Error>(())
        }).unwrap();
    }

    #[test]
    fn a_limit_refuses_a_thread_above_the_callers_modes() {
        let limit = Limit {
            runtime_mode: "auto-accept-edits".into(),
            interaction_mode: "plan".into(),
        };
        assert_eq!(limit.exceeded("full-access", "plan"), Some("runtime"));
        assert_eq!(
            limit.exceeded("approval-required", "default"),
            Some("interaction")
        );
        assert_eq!(limit.exceeded("auto-accept-edits", "plan"), None);
        assert!(limit.forbids_parked_steer());
        let full = Limit {
            runtime_mode: "full-access".into(),
            interaction_mode: "default".into(),
        };
        assert!(!full.forbids_parked_steer());
    }
}
