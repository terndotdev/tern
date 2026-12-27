//! A turn's Stop (`interruptTurn`): Codex is asked to interrupt the turn and gets a while to end
//! it. A turn it does not end is ended without it, where upstream leaves the turn open, so the run
//! never waits on an app-server that hangs and the thread's next turn starts.

use super::*;
use crate::Error;
use crate::methods::TurnInterrupt;

/// How long a Stop waits for Codex.
#[derive(Debug, Clone, Copy)]
pub(in crate::adapter) struct StopLimits {
    /// For it to end the turn.
    pub turn: Duration,
    /// Then for it to close the thread.
    pub close: Duration,
}

impl Default for StopLimits {
    /// `CODEX_STOP_CONFIRM_TIMEOUT_MS` for each.
    fn default() -> Self {
        let confirm = Duration::from_secs(10);
        Self {
            turn: confirm,
            close: confirm,
        }
    }
}

/// How long after Codex refused an interrupt it is asked again.
const ASK_AGAIN: Duration = Duration::from_secs(1);
/// How long the session gets to report an end the Stop made itself.
const REPORT_TIMEOUT: Duration = Duration::from_secs(2);

impl RuntimeState {
    pub(super) async fn interrupt(&self, input: &Value) -> Result<Value, AdapterError> {
        let native = required(&input["providerThread"]["nativeThreadRef"], "nativeId")?;
        let provider_turn = required(input, "providerTurnId")?;
        let turn = {
            let state = self.state.lock().await;
            if state.native_thread.as_deref() != Some(native) {
                return Err(failure(
                    "The operation does not match the loaded Codex thread.",
                ));
            }
            let turn = state
                .turn
                .as_ref()
                .and_then(|turn| turn.active_native_id(provider_turn));
            match turn {
                Some(turn) => turn.to_owned(),
                None => return Ok(Value::Null),
            }
        };
        let asking = self.ask_to_stop(native, &turn);
        match tokio::time::timeout(self.inputs.stop_limits.turn, asking).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(native_error(error)),
            Err(_) => self.abandon_turn(native, &turn).await,
        }
        Ok(Value::Null)
    }

    /// Asks Codex to interrupt the turn until it ends. Fails once the app-server is gone, whose
    /// end settles the turn.
    async fn ask_to_stop(&self, native: &str, turn: &str) -> Result<(), Error> {
        self.state
            .lock()
            .await
            .requests
            .cancel(&self.process.session)
            .await;
        loop {
            let asked = self.process.session.client().call(TurnInterrupt {
                thread_id: native.to_owned(),
                turn_id: turn.to_owned(),
            });
            let answer = tokio::select! {
                answer = asked => answer,
                () = self.turn_ended(turn) => return Ok(()),
            };
            match answer {
                Ok(_) => {
                    self.turn_ended(turn).await;
                    return Ok(());
                }
                Err(Error::Closed) => return Err(Error::Closed),
                // Codex cannot interrupt a turn that has yet to begin, as while the thread's MCP
                // servers start.
                Err(error) => {
                    tracing::debug!(%error, "Codex did not take the interrupt");
                    let ended = tokio::time::timeout(ASK_AGAIN, self.turn_ended(turn)).await;
                    if ended.is_ok() {
                        return Ok(());
                    }
                }
            }
        }
    }

    /// Resolves once the native turn no longer runs.
    async fn turn_ended(&self, turn: &str) {
        loop {
            let ended = self.turn_end.notified();
            let mut ended = std::pin::pin!(ended);
            ended.as_mut().enable();
            let runs = self
                .state
                .lock()
                .await
                .turn
                .as_ref()
                .is_some_and(|held| held.owns_request(Some(turn)));
            if !runs {
                return;
            }
            ended.await;
        }
    }

    /// Ends a turn Codex did not. Its run settles as interrupted first. Then Codex closes the
    /// thread, and the turn with it, which the next turn resumes. An app-server that does not
    /// confirm that either is stopped, with every other thread it serves: the turn would work on
    /// after its Stop, and an app-server that hangs answers none of them.
    async fn abandon_turn(&self, native: &str, turn: &str) {
        tracing::warn!(turn, "Codex did not confirm the Stop in time");
        let _ = self.local.send(Event::Notification {
            method: "turn/completed".into(),
            params: json!({
                "threadId": native,
                "turn": { "id": turn, "status": "interrupted" },
            }),
        });
        if tokio::time::timeout(REPORT_TIMEOUT, self.turn_ended(turn))
            .await
            .is_err()
        {
            tracing::warn!(turn, "the stopped Codex turn was not reported in time");
        }
        {
            let mut state = self.state.lock().await;
            // The session closed meanwhile, as a shadow account's does with its turn.
            if state.closed || state.native_thread.as_deref() != Some(native) {
                return;
            }
            let closing = self.process.session.close_thread(native);
            if let Ok(Ok(())) = tokio::time::timeout(self.inputs.stop_limits.close, closing).await {
                self.process.release(&self.id);
                state.reopen = true;
                return;
            }
        }
        tracing::warn!("Codex did not close the stopped thread; stopping its app-server");
        self.process
            .live
            .store(false, std::sync::atomic::Ordering::Release);
        self.process.session.client().stop();
        // The server opens another session for the next turn once this one reported its end.
        let mut ended = self.ended.subscribe();
        let _ = tokio::time::timeout(REPORT_TIMEOUT, ended.wait_for(|ended| *ended)).await;
    }

    /// Loads the thread again that a Stop closed, for its next turn.
    pub(super) async fn reopen(
        &self,
        state: &mut State,
        input: &Value,
    ) -> Result<(), AdapterError> {
        if state.reopen {
            self.load(state, Operation::ResumeThread, input).await?;
        }
        Ok(())
    }
}
