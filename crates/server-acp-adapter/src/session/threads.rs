//! The thread operations (`ensureThread`, `resumeThread`, `readThreadSnapshot`), a turn's Stop
//! (`interruptTurn`) and the session's end (the `openSession` finalizer). Rollback and fork are
//! in [`super::replace`].

use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_server_acp_core::errors::{self, Failure};
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::CANCEL_TIMEOUT;
use tern_server_provider::AdapterError;

use super::finalize::{FinalizeOptions, TurnEnd};
use super::follow::with_usage_limit;
use super::replace::NewThread;
use super::state::{PendingAnswer, Snapshot};
use super::turn::{native_session_id, use_provider_thread_identity};
use super::{Session, now};

/// `ACP_STOP_CONFIRM_TIMEOUT_MS`: how long a Stop waits for the turn to end once the agent was told
/// to cancel it, before the agent is stopped.
const STOP_CONFIRM_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a Stop waits to hand the agent its cancel: for the prompt to go out, then, with an
/// agent that is waited for, for the prompt to end.
const CANCEL_DEADLINE: Duration = Duration::from_secs(2 * CANCEL_TIMEOUT.as_secs());
/// How long the session's end waits for `session/close`.
const CLOSE_SESSION_TIMEOUT: Duration = Duration::from_secs(10);

impl Session {
    /// `ensureThread`.
    pub(crate) async fn ensure_thread(&self, input: Value) -> Result<Value, AdapterError> {
        let thread_id = input["threadId"].as_str().unwrap_or_default().to_owned();
        let _permit = self.transition.lock().await;
        let force_new = input["forceNewNativeThread"] == true;
        let ensured = async {
            if force_new {
                self.replace_native_thread(&thread_id).await?;
            }
            let mut state = self.lock();
            let Some(session_id) = state.active_session_id.clone() else {
                return Err(Failure::from(errors::protocol(
                    self.driver,
                    "ACP runtime did not produce a session id",
                )));
            };
            let existing = &input["existingProviderThread"];
            let replaces = force_new && existing.is_object();
            // A replaced thread keeps its id and no usage, as upstream's `{...created, id}`.
            let context_usage = match replaces {
                true => Value::Null,
                false => state
                    .context_usage_by_session
                    .get(&session_id)
                    .cloned()
                    .unwrap_or(Value::Null),
            };
            let mut thread = self.new_provider_thread(NewThread {
                app_thread_id: &thread_id,
                session_id: &session_id,
                item_identity_version: state.item_identity_version,
                owner_node_id: Value::Null,
                forked_from: Value::Null,
                context_usage,
            });
            if replaces {
                thread.insert("id".into(), existing["id"].clone());
            }
            state
                .provider_thread_by_session
                .insert(session_id, thread.clone());
            Ok(thread)
        }
        .await;
        match ensured {
            Ok(thread) => Ok(Value::Object(crate::schema::ordered(
                &thread,
                crate::schema::PROVIDER_THREAD,
            ))),
            Err(cause) => {
                let error =
                    errors::ensure_thread(self.driver, &thread_id, &cause).into_adapter_error();
                Err(with_usage_limit(&*self.flavor, &cause, error))
            }
        }
    }

    /// `resumeThread`.
    pub(crate) async fn resume_thread(&self, input: Value) -> Result<Value, AdapterError> {
        let provider_thread = &input["providerThread"];
        let wrap = |cause: Failure| {
            let error = errors::resume_thread(
                self.driver,
                &self.provider_session_id,
                provider_thread["id"].as_str().unwrap_or_default(),
                &cause,
            )
            .into_adapter_error();
            with_usage_limit(&*self.flavor, &cause, error)
        };
        if provider_thread["status"] == "error" {
            return Err(wrap(
                errors::protocol(self.driver, "The native session history is unusable.").into(),
            ));
        }
        let _permit = self.transition.lock().await;
        self.resume_unlocked(&input).await.map_err(wrap)
    }

    async fn resume_unlocked(&self, input: &Value) -> Result<Value, Failure> {
        let provider_thread = &input["providerThread"];
        let session_id = native_session_id(self.driver, provider_thread)?;
        let previous_version = {
            let mut state = self.lock();
            let previous = state.item_identity_version;
            use_provider_thread_identity(&mut state, provider_thread);
            previous
        };
        let restore = |error: Failure| {
            self.lock().item_identity_version = previous_version;
            error
        };
        let restarted = self.restart_runtime_if_required().await.map_err(restore)?;
        if restarted || self.lock().active_session_id.as_deref() != Some(session_id.as_str()) {
            self.lock().snapshot = Snapshot::default();
            let activated = self.activate_session(&session_id).await.map_err(restore)?;
            {
                let mut state = self.lock();
                state.active_session_id = Some(activated.session_id.clone());
                state.loading_session_id = None;
                state.active_setup = Some(activated.clone());
            }
            let selection = input
                .get("modelSelection")
                .filter(|selection| !selection.is_null())
                .unwrap_or(&self.input["modelSelection"])
                .clone();
            let policy = input
                .get("runtimePolicy")
                .filter(|policy| !policy.is_null())
                .unwrap_or(&self.input["runtimePolicy"])
                .clone();
            let runtime = self.runtime()?;
            match self
                .configure_session(&runtime, &activated, &selection, &policy)
                .await
            {
                // The session is loaded, and the turn start answers for its model. An error here
                // would have the server start the conversation anew.
                Err(error) if error.refuses_model() => {
                    if restarted {
                        self.note_refused_model(selection["model"].as_str().unwrap_or_default());
                    }
                    return Ok(Value::Object(self.idle_thread(provider_thread)));
                }
                configured => configured?,
            }
            let mut state = self.lock();
            state.active_selection = Some(selection);
            state.active_interaction_mode = policy["interactionMode"].as_str().map(str::to_owned);
        }
        Ok(Value::Object(self.idle_thread(provider_thread)))
    }

    /// `{...providerThread, providerSessionId, status: "idle", updatedAt}`.
    fn idle_thread(&self, provider_thread: &Value) -> Map<String, Value> {
        let mut thread = provider_thread.as_object().cloned().unwrap_or_default();
        thread.insert("providerSessionId".into(), json!(self.provider_session_id));
        thread.insert("status".into(), json!("idle"));
        thread.insert("updatedAt".into(), json!(now()));
        crate::schema::ordered(&thread, crate::schema::PROVIDER_THREAD)
    }

    /// `readThreadSnapshot`.
    pub(crate) async fn read_thread_snapshot(&self, input: Value) -> Result<Value, AdapterError> {
        let provider_thread = &input["providerThread"];
        let _permit = self.transition.lock().await;
        self.read_snapshot_unlocked(provider_thread)
            .await
            .map_err(|cause| {
                errors::read_snapshot(
                    self.driver,
                    provider_thread["id"].as_str().unwrap_or_default(),
                    &cause,
                )
                .into_adapter_error()
            })
    }

    async fn read_snapshot_unlocked(&self, provider_thread: &Value) -> Result<Value, Failure> {
        use_provider_thread_identity(&mut self.lock(), provider_thread);
        let restarted = self.restart_runtime_if_required().await;
        self.report_startup_phase(&mut self.lock(), None);
        restarted?;
        let session_id = native_session_id(self.driver, provider_thread)?;
        if self.lock().active_session_id.as_deref() != Some(session_id.as_str()) {
            let can_read = self
                .negotiated
                .get()
                .is_some_and(|negotiated| negotiated.can_load);
            if !can_read {
                return Err(errors::protocol(
                    self.driver,
                    "ACP driver does not support session/load snapshots",
                )
                .into());
            }
            let activation = self
                .mcp_context(provider_thread["appThreadId"].as_str().unwrap_or_default())
                .activation();
            {
                let mut state = self.lock();
                state.snapshot = Snapshot::default();
                state.loading_session_id = Some(session_id.clone());
            }
            let runtime = self.runtime()?;
            let activated = match runtime.load_session(&session_id, Some(&activation)).await {
                Ok(activated) => activated,
                Err(error) => {
                    self.lock().loading_session_id = None;
                    return Err(error.into());
                }
            };
            let mut state = self.lock();
            state.active_session_id = Some(activated.session_id.clone());
            state.loading_session_id = None;
            state.active_setup = Some(activated);
            state.active_selection = None;
            state.active_interaction_mode = None;
        }
        let state = self.lock();
        let messages: Vec<Value> = state
            .snapshot
            .order
            .iter()
            .filter_map(|key| state.snapshot.messages.get(key))
            .filter(|message| {
                !message["text"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .is_empty()
                    || message["attachments"]
                        .as_array()
                        .is_some_and(|attachments| !attachments.is_empty())
            })
            .map(|message| Value::Object(message.clone()))
            .collect();
        let reasoning_ids = state.snapshot.reasoning_ids.clone();
        drop(state);
        Ok(json!({
            "providerThread": self.idle_thread(provider_thread),
            "messages": messages,
            "reasoningMessageIds": reasoning_ids,
            "runtimeRequests": [],
            "providerPayload": { "protocol": "acp.ndjson-jsonrpc", "sessionId": session_id },
        }))
    }

    /// `interruptTurn`: Stop cancels the prompt and waits until the turn ends. An agent that does
    /// not end it in time is stopped, and the turn ends without it, where upstream leaves the turn
    /// open: an open turn would refuse every later one.
    pub(crate) async fn interrupt_turn(&self, input: Value) -> Result<Value, AdapterError> {
        let provider_turn_id = input["providerTurnId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let _permit = self.transition.lock().await;
        // A Stop on a settled turn ends its subagents, whose last transcripts are read off
        // the lock first.
        let reads = self.read_turn_end().await;
        let completed = {
            let mut state = self.lock();
            let Some(turn) = state
                .active_turn
                .as_mut()
                .filter(|turn| turn.provider_turn_id == provider_turn_id)
            else {
                tracing::warn!(
                    driver = self.driver,
                    requested_provider_turn_id = provider_turn_id.as_str(),
                    "ACP interrupt raced transport teardown or a prior Stop; treating as already interrupted"
                );
                return Ok(Value::Null);
            };
            turn.interrupted = true;
            let completed = turn.completed.subscribe();
            // A settled soft interrupt (`preserveRuntimeOnSettledInterrupt`): the prompt ended,
            // and a cancel would end the agent's running commands and subagents.
            let soft = self.flavor.preserves_runtime_on_settled_interrupt()
                && input["requestRuntimeRestart"] != true
                && (turn.prompt_settled || turn.prompt_wire_settled);
            let settled = (turn.prompt_settled || soft) && !turn.finalized;
            self.cancel_pending_runtime_requests(&mut state);
            if soft {
                self.note_outliving_tools(&mut state, false);
            }
            if settled {
                self.finalize_turn(&mut state, TurnEnd::Interrupted, None);
            }
            (completed, soft)
        };
        drop(reads);
        let (mut completed, soft) = completed;
        let cancelled = match self.runtime() {
            Ok(_) if soft => Ok(()),
            Ok(runtime) => match tokio::time::timeout(CANCEL_DEADLINE, runtime.cancel()).await {
                Ok(cancelled) => cancelled.map_err(Failure::from),
                Err(_) => Err(errors::protocol(
                    self.driver,
                    "The ACP agent did not take the cancel in time",
                )
                .into()),
            },
            Err(error) => Err(error),
        };
        if let Err(cause) = cancelled {
            // A turn whose prompt the cancel failed ends all the same.
            tracing::warn!(
                driver = self.driver,
                provider_turn_id = provider_turn_id.as_str(),
                cause = %cause.encode(),
                "the ACP agent did not take the cancel"
            );
        }
        let ended = tokio::time::timeout(
            STOP_CONFIRM_TIMEOUT,
            completed.wait_for(|completed| *completed),
        )
        .await
        .is_ok();
        if !ended {
            tracing::warn!(
                driver = self.driver,
                provider_turn_id = provider_turn_id.as_str(),
                "the ACP agent did not confirm the Stop in time; stopping it"
            );
            self.stop_agent_of(&provider_turn_id).await;
        }
        Ok(Value::Null)
    }

    /// Ends a turn its agent did not end on a Stop, under the transition permit: the agent is
    /// stopped, the turn ends as interrupted, and the next one starts a new agent.
    async fn stop_agent_of(&self, provider_turn_id: &str) {
        let retired = {
            let mut state = self.lock();
            let open = state
                .active_turn
                .as_ref()
                .is_some_and(|turn| turn.provider_turn_id == provider_turn_id);
            if !open {
                return;
            }
            self.retire_runtime(&mut state)
        };
        {
            // The turn's subagents read their last transcripts off the lock first.
            let _reads = self.read_turn_end().await;
            let mut state = self.lock();
            // A session the agent cannot open again is lost with it, so the thread is handed over
            // to a new one.
            let reopens = self
                .negotiated
                .get()
                .is_some_and(|negotiated| negotiated.can_load || negotiated.can_resume);
            let options = FinalizeOptions {
                thread_disposition: (!reopens).then(|| "broken".to_owned()),
                ..FinalizeOptions::default()
            };
            self.finalize_turn_with(&mut state, TurnEnd::Interrupted, None, options);
            // What earlier turns left running in the agent ended with it.
            self.runtime_terminated(&mut state);
        }
        if let Some(runtime) = retired {
            runtime.close().await;
        }
    }

    /// The session's end: an open turn is interrupted, open requests are cancelled, the
    /// session closes where the agent can, and the agent stops.
    pub(crate) async fn close(&self) {
        // The interrupted turn's subagents read their last transcripts off the lock first.
        let reads = self.read_turn_end().await;
        let had_outstanding = {
            let mut state = self.lock();
            if state.closed {
                return;
            }
            state.closed = true;
            self.close_wakes(&mut state);
            self.stop_all_transcript_followers(&mut state);
            if let Some(turn) = state.active_turn.as_mut()
                && !turn.finalized
            {
                turn.interrupted = true;
                self.finalize_turn(&mut state, TurnEnd::Interrupted, None);
            }
            for request in state.pending_requests.values_mut() {
                match request.answer.take() {
                    Some(PendingAnswer::Approval(answer)) => {
                        let _ = answer.send("cancel".into());
                    }
                    Some(PendingAnswer::UserInput(answer)) => {
                        let _ = answer.send(None);
                    }
                    None => {}
                }
            }
            // `closeNativeTransport`: callbacks of this runtime are ignored from now on, and
            // answers still on their way fail.
            let generation = state.allocate_generation();
            state.turn_to_generation(generation);
            // A replacement still starting never commits: its start finds no candidate and
            // its guard stops the agent.
            state.candidate = None;
            let acknowledgements: Vec<_> = state.acknowledgements.drain().collect();
            let had_outstanding = !acknowledgements.is_empty();
            for (_, (_, sender)) in acknowledgements {
                sender.send_replace(Some(Err(AcpError::transport(
                    "The ACP session closed before its admitted response reached the transport",
                ))));
            }
            had_outstanding
        };
        drop(reads);
        let closes = self
            .negotiated
            .get()
            .is_some_and(|negotiated| negotiated.can_close);
        if closes
            && !had_outstanding
            && !self.lock().runtime_restart_required
            && let Ok(_permit) = self.transition.try_lock()
            && let Ok(runtime) = self.runtime()
        {
            let _ = tokio::time::timeout(CLOSE_SESSION_TIMEOUT, runtime.close_session(None)).await;
        }
        let runtime = self.lock().runtime.take();
        if let Some(runtime) = runtime {
            runtime.close().await;
        }
    }
}
