//! Following a turn's prompt (`followPrompt`): a busy agent gets it again, and the answer
//! settles the turn.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value};
use tern_server_provider::AdapterError;
use tern_server_provider::failure::{ProviderFailureInput, make_provider_failure};

use super::Session;
use super::finalize::{FinalizeOptions, TurnEnd};
use super::prompt::PromptParts;
use super::state::{ActiveTurn, State};
use crate::tool_item::{ProjectedToolStatus, acp_unfinished_stop_message};
use crate::usage::add_acp_usage;
use tern_server_acp_core::errors::Failure;
use tern_server_acp_core::flavor::{Flavor, PromptOutcome};
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::AcpRuntime;
use tern_server_acp_core::runtime::prompt::PromptHooks;
use tokio::sync::{oneshot, watch};

/// `ACP_BUSY_PROMPT_RETRY_INTERVAL`.
const BUSY_PROMPT_RETRY_INTERVAL: Duration = Duration::from_secs(1);

/// `acpRegistryPromptFailure` for the generic flavor: the agent's own message and code when it
/// answered with an error, or the usage limit the flavor reads in it.
pub(crate) fn prompt_failure(flavor: &dyn Flavor, cause: &Failure) -> Value {
    if let Some(limit) = agent_usage_limit(flavor, cause) {
        return limit;
    }
    let encoded = cause.live();
    match cause.acp() {
        Some(AcpError::Request { code, message, .. }) => {
            let code = code.to_string();
            make_provider_failure(&ProviderFailureInput {
                cause: Some(&encoded),
                message: Some(message),
                code: Some(&code),
                class: Some("provider_error"),
                ..ProviderFailureInput::default()
            })
        }
        _ => make_provider_failure(&ProviderFailureInput {
            cause: Some(&encoded),
            class: Some("provider_error"),
            ..ProviderFailureInput::default()
        }),
    }
}

/// `error`, with the usage limit the flavor reads in its `cause` as the failure of the turn it
/// kept from starting.
pub(crate) fn with_usage_limit(
    flavor: &dyn Flavor,
    cause: &Failure,
    mut error: AdapterError,
) -> AdapterError {
    if let AdapterError::Failed(failed) = &mut error
        && let Some(Value::Object(data)) = &mut failed.data
        && let Some(limit) = agent_usage_limit(flavor, cause)
    {
        data.insert("providerFailure".into(), limit);
    }
    error
}

/// The usage limit the flavor reads in what the agent answered.
fn agent_usage_limit(flavor: &dyn Flavor, cause: &Failure) -> Option<Value> {
    flavor.usage_limit(&cause.agent_text()?)
}

/// `stopReasonFailure`: an idle error, or a stop the agent did not finish.
fn stop_reason_failure(flavor: &dyn Flavor, result: &Value) -> Option<Value> {
    let stop_reason = result["stopReason"].as_str();
    if stop_reason == Some("error") {
        let error = &result["error"];
        let code = error["code"].as_i64().unwrap_or(-32603);
        let message = error["message"]
            .as_str()
            .unwrap_or("Provider turn failed.")
            .to_owned();
        let data = error.get("data").filter(|data| !data.is_null()).cloned();
        let cause = AcpError::Request {
            code,
            message,
            data: data.map(Box::new),
            method: None,
        };
        return Some(prompt_failure(flavor, &cause.into()));
    }
    let message = acp_unfinished_stop_message(stop_reason)?;
    Some(make_provider_failure(&ProviderFailureInput {
        message: Some(message),
        code: stop_reason,
        class: Some("provider_error"),
        ..ProviderFailureInput::default()
    }))
}

fn is_agent_busy(error: &AcpError) -> bool {
    matches!(error, AcpError::Request { message, .. } if message.starts_with("Agent is already processing"))
}

impl Session {
    /// Whether the turn the prompt belongs to was stopped, or another prompt replaced it.
    fn prompt_stopped(&self, provider_turn_id: &str, sequence: u64) -> bool {
        let state = self.lock();
        state.active_turn.as_ref().is_none_or(|turn| {
            turn.provider_turn_id != provider_turn_id
                || turn.interrupted
                || turn.finalized
                || turn.prompt_sequence != sequence
        })
    }

    /// `sendPromptWhenIdle`: a busy agent gets the prompt again a second later.
    async fn send_prompt_when_idle(
        &self,
        runtime: &AcpRuntime,
        prompt: &[Value],
        provider_turn_id: &str,
        sequence: u64,
        mut dispatched: Option<oneshot::Sender<()>>,
        release: &watch::Receiver<bool>,
    ) -> Result<Value, AcpError> {
        loop {
            let mut payload = Map::new();
            payload.insert("prompt".into(), Value::Array(prompt.to_vec()));
            let session = self.me.clone();
            let turn = provider_turn_id.to_owned();
            // A steer's prompt lets this one's answer go (`foregroundIdle`).
            let (released, on_release) = oneshot::channel();
            let mut release = release.clone();
            tokio::spawn(async move {
                if release.wait_for(|released| *released).await.is_ok() {
                    let _ = released.send(());
                }
            });
            let hooks = PromptHooks {
                dispatched: dispatched.take(),
                released: Some(on_release),
                stopped: Some(Box::new(move || {
                    session
                        .upgrade()
                        .is_none_or(|session| session.prompt_stopped(&turn, sequence))
                })),
            };
            match runtime.prompt(payload, hooks).await {
                Err(error)
                    if is_agent_busy(&error)
                        && !self.prompt_stopped(provider_turn_id, sequence) =>
                {
                    tokio::time::sleep(BUSY_PROMPT_RETRY_INTERVAL).await;
                    if self.prompt_stopped(provider_turn_id, sequence) {
                        return Err(error);
                    }
                }
                outcome => return outcome,
            }
        }
    }

    /// `followPrompt`: the prompt's answer settles the turn, unless a steer's prompt took its
    /// place.
    pub(crate) async fn follow_prompt(
        self: Arc<Self>,
        runtime: AcpRuntime,
        sequence: u64,
        generation: u64,
        run: PromptRun,
    ) {
        let PromptRun {
            prompt,
            parts,
            app_context,
            dispatched,
            release,
        } = run;
        let (provider_turn_id, session_id) = {
            let state = self.lock();
            let Some(turn) = &state.active_turn else {
                return;
            };
            (turn.provider_turn_id.clone(), turn.native_thread_id.clone())
        };
        let check = if self.flavor.prompt_inactivity_timeout().is_some()
            || self.flavor.watch_prompt_outcome_armed()
        {
            self.arm_outcome_check(&session_id).await
        } else {
            None
        };
        self.watch_prompt(&provider_turn_id, generation, check.clone());
        let outcome = self
            .send_prompt_when_idle(
                &runtime,
                &prompt,
                &provider_turn_id,
                sequence,
                dispatched,
                &release,
            )
            .await;
        // The wire settled before the answer is taken, so Stop sees the prompt ended.
        let interrupted = {
            let mut state = self.lock();
            let mut turn = state
                .active_turn
                .as_mut()
                .filter(|turn| turn.provider_turn_id == provider_turn_id);
            // A late answer must not change a turn that already ended.
            if let (Some(turn), Ok(result)) = (turn.as_deref_mut(), &outcome)
                && self.flavor.reports_per_turn_prompt_usage()
                && !turn.finalized
            {
                turn.prompt_usage = add_acp_usage(turn.prompt_usage.take(), &result["usage"]);
            }
            match turn {
                Some(turn) if outcome.is_ok() && turn.prompt_sequence == sequence => {
                    turn.prompt_wire_settled = true;
                    let interrupted = turn.interrupted;
                    // Work the prompt left running can hold the turn open past this answer.
                    self.note_answer(&mut state);
                    interrupted
                }
                Some(turn) => turn.interrupted,
                None => true,
            }
        };
        // `watchPromptOutcome`: a failure a clean stop hid. An ACP v2 agent reports a failed
        // prompt through its stop reason instead. A prompt that failed outright can have left its
        // usage limit only in the session's log, behind a general error or the agent's exit.
        let hidden = match (&outcome, &check) {
            (Err(_), Some(check)) if !interrupted => {
                Self::check_outcome(self.driver, check, Value::Null, false).await
            }
            (Ok(result), Some(check))
                if !interrupted
                    && !matches!(result["stopReason"].as_str(), Some("error" | "cancelled")) =>
            {
                Self::check_outcome(self.driver, check, result.clone(), false).await
            }
            _ => None,
        };
        // A turn the answer ends ends its subagents, whose last transcripts are read off the
        // lock first.
        let reads = self.read_turn_end().await;
        let settle = {
            let mut state = self.lock();
            if state.generation != generation {
                return;
            }
            fn ours<'a>(state: &'a State, provider_turn_id: &str) -> Option<&'a ActiveTurn> {
                state
                    .active_turn
                    .as_ref()
                    .filter(|turn| turn.provider_turn_id == provider_turn_id && !turn.finalized)
            }
            match outcome {
                Ok(result) => {
                    let stop_reason = result["stopReason"].as_str();
                    if matches!(stop_reason, Some("cancelled" | "refusal" | "error")) {
                        rollback_offered_app_context(&mut state, app_context.as_ref());
                    } else {
                        self.record_delivery(
                            &mut state,
                            &session_id,
                            &provider_turn_id,
                            parts.as_ref(),
                            app_context.as_ref(),
                        );
                    }
                    let Some(turn) = ours(&state, &provider_turn_id) else {
                        return;
                    };
                    if turn.prompt_sequence != sequence {
                        return;
                    }
                    let interrupted = turn.interrupted;
                    let hidden = match hidden {
                        Some(PromptOutcome::Failed {
                            failure,
                            thread_disposition,
                            resume_with,
                        }) if !interrupted => Some((failure, thread_disposition, resume_with)),
                        _ => None,
                    };
                    // The session can carry on: the turn sends the flavor's text once, as a
                    // steer, before it fails.
                    if let Some((failure, thread_disposition, Some(resume_with))) = &hidden
                        && self.steers()
                        && !turn.outcome_resumed
                    {
                        if let Some(turn) = state.active_turn.as_mut() {
                            turn.outcome_resumed = true;
                        }
                        self.report_provider_retry(&mut state, &session_id, failure.clone());
                        drop(state);
                        self.clone().resume_prompt(
                            generation,
                            provider_turn_id.clone(),
                            resume_with.clone(),
                            failure.clone(),
                            thread_disposition.clone(),
                        );
                        return;
                    }
                    let hidden = hidden
                        .map(|(failure, thread_disposition, _)| (failure, thread_disposition));
                    if hidden.is_some() {
                        state.runtime_restart_required = true;
                    }
                    let (hidden_failure, thread_disposition) = hidden.unzip();
                    let failure = if interrupted {
                        None
                    } else {
                        hidden_failure.or_else(|| stop_reason_failure(&*self.flavor, &result))
                    };
                    let status = if failure.is_some() {
                        TurnEnd::Failed
                    } else if stop_reason == Some("cancelled") {
                        if interrupted {
                            TurnEnd::Interrupted
                        } else {
                            TurnEnd::Cancelled
                        }
                    } else {
                        TurnEnd::Completed
                    };
                    let defers = self.defers_finalize(&state) && !interrupted;
                    if defers && let Some(turn) = state.active_turn.as_mut() {
                        turn.prompt_settled = true;
                        turn.prompt_settled_status = Some(status);
                    }
                    if failure.is_some() {
                        self.terminalize_open_foreground_tools(
                            &mut state,
                            ProjectedToolStatus::Failed,
                            false,
                        );
                        // Unlike a failed request, the agent survives an idle error, so its
                        // subagents keep reporting to this run.
                        let options = FinalizeOptions {
                            child_turns_continue: self.has_surviving_background_work(&state),
                            thread_disposition,
                        };
                        self.finalize_turn_with(&mut state, status, failure, options);
                        return;
                    }
                    // The flavor's file reads run off the lock; without them the turn settles here.
                    if self.flavor.reports_subagents_at_work()
                        || (defers && self.flavor.reads_pending_reply())
                    {
                        Some((status, defers))
                    } else {
                        self.settle_prompt_now(&mut state, status, defers, false);
                        None
                    }
                }
                Err(error) => {
                    rollback_offered_app_context(&mut state, app_context.as_ref());
                    let Some(turn) = ours(&state, &provider_turn_id) else {
                        return;
                    };
                    if turn.prompt_sequence != sequence {
                        return;
                    }
                    let interrupted = turn.interrupted;
                    // A resumed prompt stands in for an outcome failure, which always restarts.
                    if !interrupted && turn.outcome_resumed {
                        state.runtime_restart_required = true;
                    }
                    let answered = matches!(error, AcpError::Request { .. });
                    if !interrupted {
                        self.terminalize_open_foreground_tools(
                            &mut state,
                            ProjectedToolStatus::Failed,
                            answered,
                        );
                    }
                    let cause = Failure::from(error);
                    tracing::warn!(
                        driver = self.driver,
                        provider_session_id = self.provider_session_id.as_str(),
                        provider_turn_id = provider_turn_id.as_str(),
                        cause = %cause.encode(),
                        "orchestration-v2.acp-prompt-failed"
                    );
                    let end = if interrupted {
                        TurnEnd::Interrupted
                    } else {
                        TurnEnd::Failed
                    };
                    let failure = match hidden {
                        Some(PromptOutcome::Failed { failure, .. })
                            if failure["class"] == "usage_limit" =>
                        {
                            failure
                        }
                        _ => prompt_failure(&*self.flavor, &cause),
                    };
                    self.finalize_turn(&mut state, end, Some(failure));
                    None
                }
            }
        };
        drop(reads);
        if let Some((status, defers)) = settle {
            self.settle_prompt(&provider_turn_id, &session_id, status, defers)
                .await;
        }
    }

    /// The end of a prompt that did not fail, with the flavor's reads: subagents no longer at
    /// work go idle, and whether the agent still writes a reply is asked.
    async fn settle_prompt(
        &self,
        provider_turn_id: &str,
        session_id: &str,
        status: TurnEnd,
        defers: bool,
    ) {
        self.idle_reported_subagents(provider_turn_id).await;
        let reads = self.read_turn_end().await;
        let open = |state: &State| {
            state
                .active_turn
                .as_ref()
                .is_some_and(|turn| turn.provider_turn_id == provider_turn_id && !turn.finalized)
        };
        let asks_reply = {
            let mut state = self.lock();
            if !open(&state) {
                return;
            }
            let interrupted = state
                .active_turn
                .as_ref()
                .is_some_and(|turn| turn.interrupted);
            let deferred =
                defers && !interrupted && self.has_deferred_background_work(&state, None);
            let asks_reply = !deferred
                && defers
                && status == TurnEnd::Completed
                && !interrupted
                && self.flavor.reads_pending_reply();
            if !asks_reply {
                self.settle_prompt_now(&mut state, status, defers, false);
            }
            asks_reply
        };
        drop(reads);
        if !asks_reply {
            return;
        }
        let pending_reply = self.pending_reply(session_id).await;
        let _reads = self.read_turn_end().await;
        let mut state = self.lock();
        if !open(&state) {
            return;
        }
        // The read ran off the lock, so a reply the agent began meanwhile also holds the turn;
        // upstream reads it inside the callback permit, where no update lands.
        let reply_open = state
            .active_turn
            .as_ref()
            .is_some_and(|turn| turn.reply_open);
        self.settle_prompt_now(&mut state, status, defers, pending_reply || reply_open);
    }

    /// The end of a prompt that did not fail: the turn completes, or waits for the work the
    /// prompt left running or the reply the agent still writes.
    fn settle_prompt_now(
        &self,
        state: &mut State,
        status: TurnEnd,
        defers: bool,
        pending_reply: bool,
    ) {
        let interrupted = state
            .active_turn
            .as_ref()
            .is_some_and(|turn| turn.interrupted);
        let deferred = defers && !interrupted && self.has_deferred_background_work(state, None);
        if deferred || pending_reply {
            self.close_text_streams(state);
            self.schedule_post_settle_hold_expiry(state);
            if pending_reply {
                if let Some(turn) = state.active_turn.as_mut() {
                    turn.reply_open = true;
                }
                self.schedule_deferred_finalize(state);
            }
            return;
        }
        self.finalize_turn(state, status, None);
    }

    /// What a delivered prompt leaves: the instructions it carried, and the app context the
    /// agent now has, unless a compaction since then dropped them.
    fn record_delivery(
        &self,
        state: &mut State,
        session_id: &str,
        provider_turn_id: &str,
        parts: Option<&PromptParts>,
        app_context: Option<&AppContextOffer>,
    ) {
        if let Some(instruction_state) = parts.and_then(|parts| parts.instruction_state.as_ref()) {
            state
                .prompt_instruction_states
                .insert(session_id.to_owned(), instruction_state.clone());
        }
        if let Some(instructions) = parts.and_then(|parts| parts.runtime_instructions.as_ref()) {
            state
                .prompt_runtime_instructions
                .insert(session_id.to_owned(), instructions.clone());
        }
        let marker = state.compaction_markers.get(session_id).copied();
        let delivered = state.active_turn.as_ref().is_some_and(|turn| {
            turn.provider_turn_id == provider_turn_id
                && !turn.interrupted
                && (!turn.finalized || turn.finalized_status == Some("completed"))
        });
        match app_context {
            Some(offer) if delivered => commit_app_context(state, session_id, marker, offer),
            Some(_) => rollback_offered_app_context(state, app_context),
            None => {}
        }
        if let Some(parts) = parts
            && parts.instruction_state.is_some()
            && let Some(observed) = parts.compaction_marker
            && marker == Some(observed)
        {
            state.compaction_markers.remove(session_id);
        }
    }
}

/// What a prompt runs with.
pub(crate) struct PromptRun {
    pub prompt: Vec<Value>,
    /// The parts a turn's own prompt was made of; a steer's prompt has none.
    pub parts: Option<PromptParts>,
    /// The app context the prompt offers.
    pub app_context: Option<AppContextOffer>,
    /// Hears once a cancel can target the prompt.
    pub dispatched: Option<oneshot::Sender<()>>,
    /// Lets the prompt's answer go once a steer's prompt replaces it (`foregroundIdle`).
    pub release: watch::Receiver<bool>,
}

/// The app context a prompt offers (`followPrompt`'s `appContext`).
pub(crate) struct AppContextOffer {
    pub entries: Vec<(String, String)>,
    /// What the turn offered with it, and before it.
    pub offered: Option<HashMap<String, String>>,
    pub before: Option<HashMap<String, String>>,
    pub compaction_marker: Option<u64>,
    pub sequence: u64,
}

/// `rollbackOfferedAppContext`: a prompt that did not deliver its app context takes back its
/// offer, unless a later prompt offered since.
fn rollback_offered_app_context(state: &mut State, offer: Option<&AppContextOffer>) {
    let Some(offer) = offer else {
        return;
    };
    if let Some(turn) = state.active_turn.as_mut()
        && offer.offered.is_some()
        && turn.app_context_offered == offer.offered
    {
        turn.app_context_offered = offer.before.clone();
    }
}

/// `commitAcpAppContext`: the entries a delivered prompt carried count as delivered, unless a
/// compaction dropped them or a later prompt committed them.
fn commit_app_context(
    state: &mut State,
    session_id: &str,
    marker: Option<u64>,
    offer: &AppContextOffer,
) {
    if offer.entries.is_empty() || marker != offer.compaction_marker {
        return;
    }
    let Some(turn) = state.active_turn.as_mut() else {
        return;
    };
    let fresh: Vec<&(String, String)> = offer
        .entries
        .iter()
        .filter(|(key, _)| {
            turn.app_context_committed_sequence
                .get(key)
                .copied()
                .unwrap_or(0)
                < offer.sequence
        })
        .collect();
    for (key, _) in &fresh {
        turn.app_context_committed_sequence
            .insert(key.clone(), offer.sequence);
    }
    let seen = state
        .delivered_app_context
        .entry(session_id.to_owned())
        .or_default();
    for (key, text) in fresh {
        seen.insert(key.clone(), text.clone());
    }
}
