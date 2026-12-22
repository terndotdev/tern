//! The effects that reach a turn under way: `runtime-request.respond`
//! (`RuntimeRequestService.respond`) hands an answer to the session that asked, and
//! `provider-turn.interrupt` (`ProviderTurnControlService.interrupt`) stops the turn and waits up
//! to 2 s for its terminal to be ingested, and `provider-turn.steer`
//! (`ProviderTurnControlService.steer`) hands a steer to the running turn. What they decide of the
//! turn, the request and the message is `tern-server-threads-model`'s `turns::control`.

use std::collections::HashSet;
use std::time::Duration;

use rusqlite::OptionalExtension;
use serde_json::{Map, Value};
use tern_server_threads_model::turns::control::{
    self as model, Asked, INVALID_TARGET, Reference, Target, already_stopped, answer_input,
    answerable, interrupt_input, steer_failure, steer_input, steer_message, steerable,
};

use super::{Session, Turns, queue, schemas};
use tern_server_provider::Operation;
use tern_server_provider::error::STEER_DECLINED;

/// How long Stop waits for the stopped turn to settle (`awaitSettled`'s timeout).
const SETTLE_WAIT: Duration = Duration::from_secs(2);

pub use model::SteerFailed;

impl Turns {
    /// The `provider-turn.steer` effect: hands the steer's message to the running turn
    /// (`steerTurn`). A steer for a session no adapter holds any more is dropped, as upstream's.
    pub async fn steer(&self, thread_id: &str, request: &Value) -> Result<(), SteerFailed> {
        let reference = Reference::of(request);
        let target = self
            .control_target(thread_id, &reference)
            .await
            .map_err(SteerFailed::Other)?;
        let target = steerable(target, &reference.session_id)?;
        let Some(session) = self.live_session(&reference.session_id).await else {
            return Ok(());
        };
        let db = self.db.clone();
        let (thread, id) = (
            thread_id.to_owned(),
            request["messageId"].as_str().unwrap_or_default().to_owned(),
        );
        let message = tokio::task::spawn_blocking(move || {
            db.read(|transaction| crate::threads::control::message(transaction, &thread, &id))
        })
        .await
        .map_err(|error| SteerFailed::Other(error.to_string()))?
        .map_err(|error| SteerFailed::Other(error.to_string()))?;
        let message = steer_message(message)?;
        let input = steer_input(
            thread_id,
            request,
            &target,
            &message,
            &crate::composer_context::message_for_provider(&message),
        );
        let steered = session.runtime.run(Operation::SteerTurn, input).await;
        let Err(error) = steered else {
            return Ok(());
        };
        if error.tag() == Some(STEER_DECLINED) {
            return Err(SteerFailed::Declined);
        }
        let now = self
            .control_target(thread_id, &reference)
            .await
            .ok()
            .flatten();
        Err(steer_failure(now.as_ref(), error.to_string()))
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
                        Ok(Asked {
                            status: row.get(0)?,
                            capability: row.get(1)?,
                            session_id: row.get(2)?,
                        })
                    })
                    .optional()
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        answerable(stored.as_ref(), &session_id, &request_id, thread_id)?;
        let Some(session) = self.live_session(&session_id).await else {
            return Err(format!("Provider session {session_id} is not active."));
        };
        session
            .runtime
            .run(
                Operation::RespondToRuntimeRequest,
                answer_input(&request_id, request),
            )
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
        let reference = Reference::of(request);
        let Some(target) = self
            .control_target(thread_id, &reference)
            .await?
            .filter(|target| target.held_by(&reference.session_id))
        else {
            return Err(INVALID_TARGET.to_owned());
        };
        let run_scoped = request["expectedRunId"].is_string();
        if let Some(run_id) = request["expectedRunId"].as_str() {
            let db = self.db.clone();
            let (thread, run, attempt) = (
                thread_id.to_owned(),
                run_id.to_owned(),
                target.turn["runAttemptId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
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
        let Some(session) = self.live_session(&reference.session_id).await else {
            tracing::warn!(
                session = reference.session_id,
                "Provider interrupt found no live session; treating as already stopped"
            );
            return Ok(());
        };
        // Settled turns still reach the adapter, which alone knows whether background work is left.
        let input = interrupt_input(
            &target,
            &reference.provider_turn_id,
            restart_runtime,
            run_scoped,
        );
        let interrupted = session.runtime.run(Operation::InterruptTurn, input).await;
        if let Err(error) = interrupted {
            let error = error.to_string();
            if already_stopped(&error) {
                return Ok(());
            }
            return Err(error);
        }
        if target.running() {
            // Let the terminal be ingested before Stop's follow-up looks at the run.
            let deadline = tokio::time::Instant::now() + SETTLE_WAIT;
            while tokio::time::Instant::now() < deadline {
                match self.control_target(thread_id, &reference).await? {
                    Some(target) if !target.settled() => {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                    _ => break,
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
    /// attempt's status, when both are stored.
    async fn control_target(
        &self,
        thread_id: &str,
        reference: &Reference,
    ) -> Result<Option<Target>, String> {
        let db = self.db.clone();
        let (thread, provider_thread_id, provider_turn_id) = (
            thread_id.to_owned(),
            reference.provider_thread_id.clone(),
            reference.provider_turn_id.clone(),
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
                    (Some(provider_thread), Some((turn, attempt))) => {
                        decode(turn).map(|turn| Target {
                            provider_thread: schemas::provider_thread(&provider_thread)
                                .unwrap_or(provider_thread),
                            turn,
                            attempt_status: attempt,
                        })
                    }
                    _ => None,
                })
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
    }
}
