//! The effects that reach a turn under way: `runtime-request.respond`
//! (`RuntimeRequestService.respond`) hands an answer to the session that asked, and
//! `provider-turn.interrupt` (`ProviderTurnControlService.interrupt`) stops the turn and waits up
//! to 2 s for its terminal to be ingested, and `provider-turn.steer`
//! (`ProviderTurnControlService.steer`) hands a steer to the running turn.

use std::collections::HashSet;
use std::time::Duration;

use rusqlite::OptionalExtension;
use serde_json::{Map, Value, json};

use super::{Session, Turns, queue, schemas};
use tern_server_provider::Operation;
use tern_server_provider::error::STEER_DECLINED;

/// How long Stop waits for the stopped turn to settle (`awaitSettled`'s timeout).
const SETTLE_WAIT: Duration = Duration::from_secs(2);

/// Interrupt failures that mean the turn already stopped (`isNonRetryableProviderTurnControlFailure`).
fn already_stopped(error: &str) -> bool {
    let error = error.to_lowercase();
    error.contains("is not active")
        || error.contains("hard teardown is already in progress")
        || error.contains("treating as already interrupted")
        || error.contains("treating as already stopped")
}

/// Why a steer did not reach the running turn, as `ProviderTurnControlError` tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerFailed {
    /// The provider declined it (`steerDeclined`).
    Declined,
    /// The turn had completed before the steer reached it (`turnCompleted`).
    TurnCompleted,
    Other(String),
}

impl Turns {
    /// The `provider-turn.steer` effect: hands the steer's message to the running turn
    /// (`steerTurn`). A steer for a session no adapter holds any more is dropped, as upstream's.
    pub async fn steer(&self, thread_id: &str, request: &Value) -> Result<(), SteerFailed> {
        let text = |key: &str| request[key].as_str().unwrap_or_default().to_owned();
        let (session_id, provider_thread_id, provider_turn_id, message_id) = (
            text("providerSessionId"),
            text("providerThreadId"),
            text("providerTurnId"),
            text("messageId"),
        );
        let target = self
            .control_target(thread_id, &provider_thread_id, &provider_turn_id)
            .await
            .map_err(SteerFailed::Other)?;
        let invalid = || {
            SteerFailed::Other("The recorded provider execution target is no longer valid.".into())
        };
        let Some((provider_thread, turn, _)) = target else {
            return Err(invalid());
        };
        if provider_thread["providerSessionId"].as_str() != Some(session_id.as_str())
            || turn["providerThreadId"] != provider_thread["id"]
        {
            return Err(invalid());
        }
        if turn.get("status").and_then(Value::as_str) == Some("completed") {
            return Err(SteerFailed::TurnCompleted);
        }
        let Some(session) = self.live_session(&session_id).await else {
            return Ok(());
        };
        let db = self.db.clone();
        let (thread, id) = (thread_id.to_owned(), message_id.clone());
        let message = tokio::task::spawn_blocking(move || {
            db.read(|transaction| crate::threads::control::message(transaction, &thread, &id))
        })
        .await
        .map_err(|error| SteerFailed::Other(error.to_string()))?
        .map_err(|error| SteerFailed::Other(error.to_string()))?;
        let Some(message) =
            message.filter(|message| message.get("runId").is_some_and(Value::is_string))
        else {
            return Err(SteerFailed::Other(
                "The persisted steering message or target run is missing.".into(),
            ));
        };
        let scheduled_task_id = message
            .get("scheduledTaskId")
            .cloned()
            .unwrap_or(Value::Null);
        let mut sent = json!({
            "messageId": message_id,
            "text": super::start::with_sender_note(
                &message,
                &crate::composer_context::message_for_provider(&message),
            ),
            "attachments": message.get("attachments").cloned().unwrap_or(json!([])),
            "createdBy": message.get("createdBy").cloned().unwrap_or(Value::Null),
            "creationSource": message.get("creationSource").cloned().unwrap_or(Value::Null),
        });
        if scheduled_task_id.is_string() {
            sent["scheduledTaskId"] = scheduled_task_id;
        }
        if let Some(sender) = message
            .get("senderThreadId")
            .filter(|sender| sender.is_string())
        {
            sent["senderThreadId"] = sender.clone();
        }
        let mut input = json!({
            "threadId": thread_id,
            "runId": message["runId"],
            "providerThread": provider_thread,
            "providerTurnId": provider_turn_id,
            "message": sent,
        });
        if let Some(selection) = request.get("modelSelection") {
            input["modelSelection"] = selection.clone();
        }
        let steered = session.runtime.run(Operation::SteerTurn, input).await;
        let Err(error) = steered else {
            return Ok(());
        };
        if error.tag() == Some(STEER_DECLINED) {
            return Err(SteerFailed::Declined);
        }
        let now = self
            .control_target(thread_id, &provider_thread_id, &provider_turn_id)
            .await
            .ok()
            .flatten();
        if now.is_some_and(|(_, turn, _)| turn["status"] == "completed") {
            return Err(SteerFailed::TurnCompleted);
        }
        Err(SteerFailed::Other(error.to_string()))
    }

    /// The ids of the sessions the adapters hold.
    pub async fn live_sessions(&self) -> HashSet<String> {
        self.sessions
            .lock()
            .await
            .values()
            .map(|session| session.id.clone())
            .collect()
    }

    pub(crate) async fn live_session(&self, id: &str) -> Option<std::sync::Arc<Session>> {
        self.sessions
            .lock()
            .await
            .values()
            .find(|session| session.id == id)
            .cloned()
    }

    /// Starts the thread's next queued run, if one can start, and runs its effects. It blocks.
    pub fn start_queued(&self, thread_id: &str, options: &queue::Options) {
        match self
            .db
            .write(|transaction| queue::start_next(transaction, thread_id, options))
        {
            Ok(queue::Started::Yes) => self.run_effects_later(thread_id),
            Ok(queue::Started::No) => {}
            // The next run changes the thread's model: plan it, then ask again with the plan.
            Ok(queue::Started::Prepare { run_id, target }) => {
                if options.selection.is_some() {
                    tracing::warn!(
                        thread = thread_id,
                        run = run_id,
                        "own mode leaves a queued run queued: its model changed while planned"
                    );
                    return;
                }
                let planned = tokio::runtime::Handle::current()
                    .block_on(self.plan_selection(thread_id, &target));
                match planned {
                    Ok(Some(plan)) => {
                        let mut options = options.clone();
                        options.selection = Some(queue::PreparedSelection {
                            run_id,
                            target,
                            plan,
                        });
                        self.start_queued(thread_id, &options);
                    }
                    Ok(None) => {}
                    Err(error) => tracing::warn!(
                        thread = thread_id,
                        run = run_id,
                        %error,
                        "own mode leaves a queued run queued: its model change was not planned"
                    ),
                }
            }
            Err(error) => {
                tracing::warn!(thread = thread_id, %error, "the next queued run did not start");
            }
        }
    }

    /// The `runtime-request.respond` effect: the answer the command recorded, to the session
    /// whose turn asked.
    pub async fn respond(&self, thread_id: &str, request: &Value) -> Result<(), String> {
        let request_id = request["requestId"].as_str().unwrap_or_default().to_owned();
        let session_id = request["providerSessionId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let db = self.db.clone();
        let (thread, id) = (thread_id.to_owned(), request_id.clone());
        let stored = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                transaction
                    .prepare_cached(
                        "SELECT status, json_extract(payload_json, '$.responseCapability.type'), \
                         json_extract(payload_json, '$.responseCapability.providerSessionId') \
                         FROM orchestration_v2_projection_runtime_requests \
                         WHERE thread_id = ?1 AND runtime_request_id = ?2",
                    )?
                    .query_row([&thread, &id], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    })
                    .optional()
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        let ready = stored.is_some_and(|(status, capability, live)| {
            status == "resolved"
                && capability.as_deref() == Some("live")
                && live.as_deref() == Some(session_id.as_str())
        });
        if !ready {
            return Err(format!(
                "Runtime request {request_id} on thread {thread_id} is not ready for response execution."
            ));
        }
        let Some(session) = self.live_session(&session_id).await else {
            return Err(format!("Provider session {session_id} is not active."));
        };
        let mut input = json!({ "requestId": request_id });
        for key in ["decision", "answers"] {
            if let Some(value) = request.get(key) {
                input[key] = value.clone();
            }
        }
        session
            .runtime
            .run(Operation::RespondToRuntimeRequest, input)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// The `provider-turn.interrupt` effect, and the interrupt of `provider-turn.restart`
    /// (`interruptAndAwaitTerminal`), which asks for no runtime restart.
    pub async fn interrupt(
        &self,
        thread_id: &str,
        request: &Value,
        restart_runtime: bool,
    ) -> Result<(), String> {
        let session_id = request["providerSessionId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let provider_thread_id = request["providerThreadId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let provider_turn_id = request["providerTurnId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let target = self
            .control_target(thread_id, &provider_thread_id, &provider_turn_id)
            .await?;
        let invalid = || "The recorded provider execution target is no longer valid.".to_owned();
        let Some((provider_thread, turn, _)) = target else {
            return Err(invalid());
        };
        if provider_thread["providerSessionId"].as_str() != Some(session_id.as_str())
            || turn["providerThreadId"] != provider_thread["id"]
        {
            return Err(invalid());
        }
        let run_scoped = request["expectedRunId"].is_string();
        if let Some(run_id) = request["expectedRunId"].as_str() {
            let db = self.db.clone();
            let (thread, run, attempt) = (
                thread_id.to_owned(),
                run_id.to_owned(),
                turn["runAttemptId"].as_str().unwrap_or_default().to_owned(),
            );
            let active = tokio::task::spawn_blocking(move || {
                db.read(|transaction| {
                    transaction.query_row(
                        "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
                         WHERE thread_id = ?1 AND run_id = ?2 \
                           AND json_extract(payload_json, '$.activeAttemptId') = ?3 \
                           AND status IN ('starting', 'running', 'waiting'))",
                        [&thread, &run, &attempt],
                        |row| row.get::<_, bool>(0),
                    )
                })
            })
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error: rusqlite::Error| error.to_string())?;
            if !active {
                return Ok(());
            }
        }
        let Some(session) = self.live_session(&session_id).await else {
            tracing::warn!(
                session = session_id,
                "Provider interrupt found no live session; treating as already stopped"
            );
            return Ok(());
        };
        // Settled turns still reach the adapter, which alone knows whether background work is left.
        let mut input = json!({
            "providerThread": provider_thread,
            "providerTurnId": provider_turn_id,
        });
        if restart_runtime {
            input["requestRuntimeRestart"] = json!(true);
        }
        if run_scoped {
            input["requireActiveTurn"] = json!(true);
        }
        let interrupted = session.runtime.run(Operation::InterruptTurn, input).await;
        if let Err(error) = interrupted {
            let error = error.to_string();
            if already_stopped(&error) {
                return Ok(());
            }
            return Err(error);
        }
        if turn["status"] == "running" {
            // Let the terminal be ingested before Stop's follow-up looks at the run.
            let deadline = tokio::time::Instant::now() + SETTLE_WAIT;
            while tokio::time::Instant::now() < deadline {
                match self
                    .control_target(thread_id, &provider_thread_id, &provider_turn_id)
                    .await?
                {
                    Some((_, turn, attempt_status))
                        if turn["status"] != "running"
                            && attempt_status.as_deref() != Some("running") =>
                    {
                        break;
                    }
                    None => break,
                    Some(_) => tokio::time::sleep(Duration::from_millis(25)).await,
                }
            }
        }
        Ok(())
    }

    /// Waits until the turn under way on the thread's live session has been read to its end:
    /// each run reading the session's events reads them until it has settled.
    pub async fn await_turn_end(&self, thread_id: &str) {
        let held: Vec<_> = self
            .sessions
            .lock()
            .await
            .values()
            .filter(|session| session.thread_id == thread_id)
            .cloned()
            .collect();
        for session in held {
            while session.consumers.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
    }

    /// `getProviderControlContext`: the provider thread (decoded), the provider turn and its
    /// attempt's status.
    async fn control_target(
        &self,
        thread_id: &str,
        provider_thread_id: &str,
        provider_turn_id: &str,
    ) -> Result<Option<(Map<String, Value>, Map<String, Value>, Option<String>)>, String> {
        let db = self.db.clone();
        let (thread, provider_thread_id, provider_turn_id) = (
            thread_id.to_owned(),
            provider_thread_id.to_owned(),
            provider_turn_id.to_owned(),
        );
        tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                let provider_thread: Option<String> = transaction
                    .prepare_cached(
                        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
                         WHERE thread_id = ?1 AND provider_thread_id = ?2",
                    )?
                    .query_row([&thread, &provider_thread_id], |row| row.get(0))
                    .optional()?;
                let turn: Option<(String, Option<String>)> = transaction
                    .prepare_cached(
                        "SELECT turn.payload_json, attempt.status \
                         FROM orchestration_v2_projection_provider_turns AS turn \
                         LEFT JOIN orchestration_v2_projection_run_attempts AS attempt \
                           ON attempt.attempt_id = turn.run_attempt_id \
                         WHERE turn.thread_id = ?1 AND turn.provider_turn_id = ?2",
                    )?
                    .query_row([&thread, &provider_turn_id], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .optional()?;
                let decode =
                    |stored: String| serde_json::from_str::<Map<String, Value>>(&stored).ok();
                Ok::<_, rusqlite::Error>(match (provider_thread.and_then(decode), turn) {
                    (Some(provider_thread), Some((turn, attempt))) => decode(turn).map(|turn| {
                        (
                            schemas::provider_thread(&provider_thread).unwrap_or(provider_thread),
                            turn,
                            attempt,
                        )
                    }),
                    _ => None,
                })
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
    }
}
