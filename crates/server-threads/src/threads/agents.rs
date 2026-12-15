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

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};
use tern_server_provider::failure::terminal_failure;

use super::delegation::completion::{Child, Record, ran_after};
use super::{Answer, Threads, control, read_receipt, thread};
use crate::turns::{BackgroundWaitError, intake::Limit};
use tern_server_wire::schema::js_trim;

/// `MAX_WAIT_TIMEOUT_MS`'s bound, which the tool applies before it asks; the server waits at most
/// a day (`SETTLE_AFTER_RUN_WAIT_MS`).
const MAX_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

fn trimmed(object: &Map<String, Value>, key: &str) -> Option<String> {
    let text = js_trim(object.get(key)?.as_str()?);
    (!text.is_empty()).then(|| text.to_owned())
}

fn text<'a>(record: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// The modes an agent's request is limited to (`limit`), when it names them.
pub fn limit(input: &Value) -> Option<Limit> {
    let limit = input.get("limit")?.as_object()?;
    Some(Limit {
        runtime_mode: text(limit, "runtimeMode")?.to_owned(),
        interaction_mode: text(limit, "interactionMode")?.to_owned(),
    })
}

/// `isTerminalRunStatus`.
fn is_terminal(status: &str) -> bool {
    matches!(
        status,
        "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back"
    )
}

/// One of `ThreadManagementService`'s tagged errors, with its message.
fn tagged(tag: &str, message: String, fields: Value) -> Value {
    let mut error = json!({ "_tag": tag, "message": message });
    if let (Some(error), Value::Object(fields)) = (error.as_object_mut(), fields) {
        error.extend(fields);
    }
    error
}

fn not_found(project_id: &str, thread_id: &str) -> Value {
    tagged(
        "ThreadManagementThreadNotFoundError",
        format!("Thread {thread_id} was not found in project {project_id}."),
        json!({ "projectId": project_id, "threadId": thread_id }),
    )
}

fn load_error(project_id: &str, thread_id: &str, cause: String) -> Value {
    tagged(
        "ThreadManagementProjectionLoadError",
        format!("Unable to load thread {thread_id} in project {project_id}."),
        json!({ "projectId": project_id, "threadId": thread_id, "cause": cause }),
    )
}

/// A thread and its runs.
type ThreadRuns = (thread::Thread, Vec<Map<String, Value>>);

/// `getProjectThreadRecords`: the thread and its runs, when it is in the project and not deleted.
fn project_thread(
    transaction: &Transaction<'_>,
    project_id: &str,
    thread_id: &str,
) -> rusqlite::Result<Result<ThreadRuns, Value>> {
    let thread = match thread::read(transaction, thread_id)? {
        Some(Ok(thread)) => thread,
        Some(Err(_)) => {
            return Ok(Err(load_error(
                project_id,
                thread_id,
                "The thread's stored payload could not be read.".to_owned(),
            )));
        }
        None => {
            return Ok(Err(load_error(
                project_id,
                thread_id,
                format!("Thread {thread_id} was not found."),
            )));
        }
    };
    if thread.text("projectId") != Some(project_id) || thread.deleted() {
        return Ok(Err(not_found(project_id, thread_id)));
    }
    let runs = control::runs(transaction, thread_id)?;
    Ok(Ok((thread, runs)))
}

/// `latestSteerableRun`: the latest run whose active attempt has a provider turn running.
fn latest_steerable_run(
    transaction: &Transaction<'_>,
    thread_id: &str,
    runs: &[Map<String, Value>],
) -> rusqlite::Result<Option<String>> {
    let mut steerable = None;
    let mut best = i64::MIN;
    for run in runs {
        if text(run, "status") != Some("running") {
            continue;
        }
        let Some(attempt) = text(run, "activeAttemptId") else {
            continue;
        };
        let running: bool = transaction
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_turns \
                 WHERE thread_id = ?1 AND run_attempt_id = ?2 AND status = 'running')",
            )?
            .query_row([thread_id, attempt], |row| row.get(0))?;
        let ordinal = run.get("ordinal").and_then(Value::as_i64).unwrap_or(0);
        if running && ordinal > best {
            best = ordinal;
            steerable = text(run, "id").map(str::to_owned);
        }
    }
    Ok(steerable)
}

/// `latestRun`: the run with the highest ordinal.
fn latest_run(runs: &[Map<String, Value>]) -> Option<&Map<String, Value>> {
    runs.iter()
        .max_by_key(|run| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0))
}

/// `latestRestartContinuation`: a run a restart cut, followed to the run that continues it.
fn latest_restart_continuation<'a>(
    runs: &'a [Map<String, Value>],
    run: &'a Map<String, Value>,
) -> &'a Map<String, Value> {
    let mut current = run;
    for _ in 0..runs.len() {
        let Some(next) = runs
            .iter()
            .find(|candidate| text(candidate, "restartContinuationOfRunId") == text(current, "id"))
        else {
            break;
        };
        current = next;
    }
    current
}

/// `restartContinuationPending`: the run's restart continuation is still to run.
fn continuation_pending(transaction: &Transaction<'_>, run_id: &str) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_effect_outbox \
             WHERE effect_id = ?1 AND status IN ('pending', 'running'))",
        )?
        .query_row([format!("effect:restart-continuation:{run_id}")], |row| {
            row.get(0)
        })
}

/// Where a wait stands (`waitForThread`'s `outcome`).
struct Outcome {
    run: Record,
    settled: bool,
    result_run: Option<Record>,
}

/// A completion wake can answer after the selected run. Use the same progress as the
/// parent observing this thread, including work delegated by its children.
fn delegated_work_result(
    transaction: &Transaction<'_>,
    thread: thread::Thread,
    runs: Vec<Record>,
) -> rusqlite::Result<Option<Record>> {
    let child = Child::with_runs(transaction, thread, runs)?;
    let progress = child.progress(false);
    let Some(result) = progress.result_run else {
        // Rolling back every run leaves no answer and nothing that can produce one.
        if child
            .runs
            .iter()
            .all(|run| is_terminal(text(run, "status").unwrap_or_default()))
        {
            return Ok(latest_run(&child.runs).cloned());
        }
        return Ok(None);
    };
    if !progress.result_available {
        return Ok(None);
    }
    for run in &child.runs {
        if (run.get("id") == result.get("id") || ran_after(run, &result))
            && continuation_pending(transaction, text(run, "id").unwrap_or_default())?
        {
            return Ok(None);
        }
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
    let Some(current) = runs.iter().find(|run| text(run, "id") == Some(run_id)) else {
        return Ok(Err(run_not_found(thread_id, run_id)));
    };
    let run = latest_restart_continuation(&runs, current);
    let status = text(run, "status").unwrap_or_default();
    let pending = is_terminal(status)
        && continuation_pending(transaction, text(run, "id").unwrap_or_default())?;
    let owes_output = until_output
        && status == "completed"
        && run.contains_key("outputSchema")
        && !run.contains_key("output");
    let mut result = run.clone();
    if status == "failed" && !run.contains_key("failure") {
        // Runs saved before this field was written may still have a diagnostic in their timeline.
        let failure = control::root_failure(transaction, run)?.map_or(Value::Null, Value::Object);
        result.insert("failure".into(), terminal_failure(&failure).into_owned());
    }
    let ended = is_terminal(status) && !pending && !owes_output;
    let result_run = if ended && until_delegated {
        delegated_work_result(transaction, thread, runs)?
    } else {
        None
    };
    Ok(Ok(Outcome {
        run: result,
        settled: ended && (!until_delegated || result_run.is_some()),
        result_run,
    }))
}

fn run_not_found(thread_id: &str, run_id: &str) -> Value {
    tagged(
        "ThreadManagementRunNotFoundError",
        format!("Run {run_id} does not belong to thread {thread_id}."),
        json!({ "threadId": thread_id, "runId": run_id }),
    )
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
        let Some(object) = input.as_object() else {
            return Answer::Defect("The thread send payload does not match its schema.".to_owned());
        };
        let fields = (
            trimmed(object, "projectId"),
            trimmed(object, "commandId"),
            trimmed(object, "threadId"),
            trimmed(object, "messageId"),
        );
        let (Some(project_id), Some(command_id), Some(thread_id), Some(message_id)) = fields else {
            return Answer::Defect("The thread send payload does not match its schema.".to_owned());
        };
        let mode = text(object, "mode").unwrap_or("auto").to_owned();
        if !matches!(mode.as_str(), "auto" | "queue" | "steer" | "restart") {
            return Answer::Defect("The thread send payload does not match its schema.".to_owned());
        }
        let fresh = object.get("freshContext") == Some(&json!(true));
        let db = self.db.clone();
        let (project, thread) = (project_id.clone(), thread_id.clone());
        let command = command_id.clone();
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
                return Answer::Exit(Err(load_error(&project_id, &thread_id, error.to_string())));
            }
            Err(error) => {
                return Answer::Exit(Err(load_error(&project_id, &thread_id, error.to_string())));
            }
        };
        // A fresh send never joins a running turn.
        let mode = if fresh && matches!(mode.as_str(), "steer" | "restart") {
            "queue".to_owned()
        } else {
            mode
        };
        let explicit = matches!(mode.as_str(), "steer" | "restart");
        // A receipt outlives its target turn; dispatching it replays the answer.
        if explicit && steerable.is_none() && !replay {
            let verb = if mode == "steer" {
                "steered"
            } else {
                "restarted"
            };
            return Answer::Exit(Err(tagged(
                "ThreadManagementNoSteerableRunError",
                format!("Thread {thread_id} has no running turn that can be {verb}."),
                json!({ "threadId": thread_id, "mode": mode }),
            )));
        }
        let dispatch_mode = match (&steerable, mode.as_str()) {
            (Some(run), "restart") => json!({ "type": "restart_active", "targetRunId": run }),
            (Some(run), "steer" | "auto") => json!({ "type": "steer_active", "targetRunId": run }),
            (_, "queue") => json!({ "type": "queue_after_active" }),
            _ => json!({ "type": "start_immediately" }),
        };
        let mut command = Map::new();
        command.insert("type".into(), json!("message.dispatch"));
        command.insert("commandId".into(), json!(command_id));
        command.insert("threadId".into(), json!(thread_id));
        command.insert("messageId".into(), json!(message_id));
        for key in ["scheduledTaskId", "senderThreadId", "linkedSender"] {
            if let Some(value) = object.get(key) {
                command.insert(key.into(), value.clone());
            }
        }
        command.insert(
            "text".into(),
            object.get("text").cloned().unwrap_or(json!("")),
        );
        command.insert(
            "attachments".into(),
            object.get("attachments").cloned().unwrap_or(json!([])),
        );
        for key in ["modelSelection", "outputSchema"] {
            if let Some(value) = object.get(key) {
                command.insert(key.into(), value.clone());
            }
        }
        if fresh {
            command.insert("freshContext".into(), json!(true));
        }
        command.insert("dispatchMode".into(), dispatch_mode);
        match mode.as_str() {
            "auto" => {
                command.insert("deliveryIntent".into(), json!("auto"));
            }
            "queue" => {
                command.insert("explicitQueue".into(), json!(true));
            }
            _ => {}
        }
        for key in ["createdBy", "creationSource"] {
            command.insert(key.into(), object.get(key).cloned().unwrap_or(Value::Null));
        }
        let dispatched = match self
            .dispatch_with(&Value::Object(command), limit(input))
            .await
        {
            Answer::Exit(Ok(dispatched)) => dispatched,
            other => return other,
        };
        let db = self.db.clone();
        let (thread, message, command) =
            (thread_id.clone(), message_id.clone(), command_id.clone());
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
        let durable = |thread_id: &str, message_id: &str| {
            tagged(
                "ThreadManagementDurableRunProjectionError",
                format!(
                    "Message {message_id} was accepted on thread {thread_id} without a durable run projection."
                ),
                json!({ "threadId": thread_id, "messageId": message_id }),
            )
        };
        let Ok(Ok(Some((message, run, item, restarted)))) = sent else {
            return Answer::Exit(Err(durable(&thread_id, &message_id)));
        };
        if item.is_none() && text(&run, "status") != Some("queued") {
            return Answer::Exit(Err(durable(&thread_id, &message_id)));
        }
        let intent = item
            .as_ref()
            .and_then(|item| text(item, "inputIntent"))
            .map(str::to_owned);
        let delivery = if mode == "restart" && restarted {
            "restarted"
        } else {
            match intent.as_deref() {
                None | Some("queued_turn") => "queued",
                Some("turn_start") => "started",
                _ if mode == "restart" => "restarted",
                _ => "steered",
            }
        };
        Answer::Exit(Ok(json!({
            "sequence": dispatched["sequence"],
            "message": message,
            "run": run,
            "turnItem": item,
            "delivery": delivery,
        })))
    }

    /// `ThreadManagementService.waitForThread`: waits until the run (the thread's latest when
    /// none is named), followed through restart continuations, ends, or `timeoutMs` passes.
    /// With `untilDelegatedWorkSettled`, also wait for the thread's work and report the
    /// run that answered as `resultRun`, keeping the selected run in `run`.
    pub fn wait<'a>(self: &'a Arc<Self>, input: &'a Value) -> BoxFuture<'a, Answer> {
        Box::pin(self.wait_inner(input))
    }

    async fn wait_inner(self: &Arc<Self>, input: &Value) -> Answer {
        let Some(object) = input.as_object() else {
            return Answer::Defect("The thread wait payload does not match its schema.".to_owned());
        };
        let (Some(project_id), Some(thread_id)) =
            (trimmed(object, "projectId"), trimmed(object, "threadId"))
        else {
            return Answer::Defect("The thread wait payload does not match its schema.".to_owned());
        };
        let until_delegated = object.get("untilDelegatedWorkSettled") == Some(&json!(true));
        let until_output = object.get("untilOutput") == Some(&json!(true));
        let timeout = object
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .map_or(MAX_WAIT, |ms| Duration::from_millis(ms.max(1)))
            .min(MAX_WAIT);
        let named = trimmed(object, "runId");
        // Subscribed before the first read, so a change between them still wakes the wait.
        let mut changes = self.db.changes();
        let db = self.db.clone();
        let (project, thread) = (project_id.clone(), thread_id.clone());
        let first = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                let runs = match project_thread(transaction, &project, &thread)? {
                    Ok((_, runs)) => runs,
                    Err(error) => return Ok(Err(error)),
                };
                let selected = match &named {
                    Some(id) => match runs.iter().find(|run| text(run, "id") == Some(id)) {
                        Some(run) => Some(run.clone()),
                        None => return Ok(Err(run_not_found(&thread, id))),
                    },
                    None => latest_run(&runs).cloned(),
                };
                Ok::<_, rusqlite::Error>(Ok(selected))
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
            return Answer::Exit(Ok(
                json!({ "threadId": thread_id, "run": null, "timedOut": false }),
            ));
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
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())
            }
        };
        let answer = |outcome: Outcome| {
            let mut response = json!({
                "threadId": thread_id,
                "run": outcome.run,
                "timedOut": !outcome.settled,
            });
            if let Some(run) = outcome.result_run {
                response["resultRun"] = Value::Object(run);
            }
            Answer::Exit(Ok(response))
        };
        let deadline = tokio::time::Instant::now() + timeout;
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
        let (Some(command_id), Some(thread_id)) =
            (trimmed(object, "commandId"), trimmed(object, "threadId"))
        else {
            return Answer::Defect(
                "The thread settle payload does not match its schema.".to_owned(),
            );
        };
        if object.get("byOwnAgent") == Some(&json!(true)) {
            let db = self.db.clone();
            let thread = thread_id.clone();
            let active = tokio::task::spawn_blocking(move || {
                db.read(|transaction| {
                    let Some(Ok(record)) = thread::read(transaction, &thread)? else {
                        return Ok(None);
                    };
                    let runs = control::runs(transaction, &thread)?;
                    let active = runs
                        .iter()
                        .filter(|run| control::is_active(run))
                        .max_by_key(|run| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0))
                        .and_then(|run| text(run, "id").map(str::to_owned));
                    Ok::<_, rusqlite::Error>(
                        active.map(|run| {
                            (record.text("projectId").unwrap_or_default().to_owned(), run)
                        }),
                    )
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
            &json!({ "type": "thread.settle", "commandId": command_id, "threadId": thread_id }),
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
            .wait(&json!({
                "projectId": project_id,
                "threadId": thread_id,
                "runId": run_id,
                "timeoutMs": MAX_WAIT.as_millis() as u64,
            }))
            .await;
        let Answer::Exit(Ok(waited)) = waited else {
            return;
        };
        let Some(run) = waited["run"].as_object().cloned() else {
            return;
        };
        if text(&run, "status") != Some("completed") {
            return;
        }
        let ended_run = text(&run, "id").unwrap_or_default().to_owned();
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
                    let command = json!({
                        "type": "thread.settle",
                        "commandId": format!("server:settle-after-run:{run_id}:{sequence}"),
                        "threadId": thread_id,
                        "expectedLatestRunId": latest,
                    });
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

/// What `settleAfterRun`'s `trySettle` decides.
enum Decision {
    /// Done without settling.
    Leave,
    /// Not yet: a later automatic run is still going.
    Wait,
    Settle {
        latest: String,
        sequence: i64,
    },
}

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
    // A message steered into this run and read after the request supersedes it.
    let steered: Vec<Option<String>> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.completedAt') \
             FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 AND type = 'user_message' \
               AND json_extract(payload_json, '$.inputIntent') IN ('steer', 'promoted_queued_to_steer')",
        )?
        .query_map([thread_id, run_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if steered.iter().any(|at| after_request(at.as_deref())) {
        return Ok(Decision::Leave);
    }
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(Decision::Leave);
    };
    // Settling ends every watch; one the agent started after asking to settle outlives it.
    let watched = thread
        .get("pullRequests")
        .and_then(Value::as_array)
        .is_some_and(|links| {
            links
                .iter()
                .any(|link| after_request(link["watch"]["startedAt"].as_str()))
        });
    if watched {
        return Ok(Decision::Leave);
    }
    let runs = control::runs(transaction, thread_id)?;
    let ordinal =
        |run: &Map<String, Value>| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0);
    let Some(ended) = runs.iter().find(|run| text(run, "id") == Some(run_id)) else {
        return Ok(Decision::Leave);
    };
    let later: Vec<&Map<String, Value>> = runs
        .iter()
        .filter(|run| ordinal(run) > ordinal(ended))
        .collect();
    // Send cancels a queued run and moves its message into the running turn.
    let mut following = Vec::new();
    for run in later {
        if text(run, "status") == Some("cancelled")
            && let Some(id) = text(run, "userMessageId")
            && control::message(transaction, thread_id, id)?
                .is_some_and(|message| text(&message, "runId") == Some(run_id))
        {
            continue;
        }
        following.push(run);
    }
    if !following.is_empty() {
        let mut automatic = std::collections::HashSet::new();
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
                let message: Map<String, Value> =
                    serde_json::from_str(&payload).unwrap_or_default();
                if message.contains_key("notification")
                    || message.contains_key("delegatedCompletion")
                {
                    automatic.insert(id);
                } else {
                    person = true;
                }
            }
        }
        if person
            || following
                .iter()
                .any(|run| !text(run, "userMessageId").is_some_and(|id| automatic.contains(id)))
        {
            return Ok(Decision::Leave);
        }
        if following.iter().any(|run| {
            let status = text(run, "status").unwrap_or_default();
            status != "queued" && !is_terminal(status)
        }) {
            return Ok(Decision::Wait);
        }
        // A wake cancelled before it started did nothing.
        if following.iter().any(|run| {
            let status = text(run, "status").unwrap_or_default();
            status != "queued"
                && status != "completed"
                && !(status == "cancelled" && run.get("startedAt").is_none_or(Value::is_null))
        }) {
            return Ok(Decision::Leave);
        }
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

    fn run(id: &str, ordinal: i64, continues: Option<&str>) -> Map<String, Value> {
        let mut run = json!({ "id": id, "ordinal": ordinal, "status": "completed" });
        if let Some(source) = continues {
            run["restartContinuationOfRunId"] = json!(source);
        }
        run.as_object().cloned().unwrap()
    }

    #[test]
    fn a_wait_follows_a_cut_run_to_the_run_that_continues_it() {
        let runs = vec![
            run("a", 1, None),
            run("b", 2, Some("a")),
            run("c", 3, Some("b")),
        ];
        assert_eq!(
            text(latest_restart_continuation(&runs, &runs[0]), "id"),
            Some("c")
        );
        assert_eq!(text(latest_run(&runs).unwrap(), "id"), Some("c"));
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
