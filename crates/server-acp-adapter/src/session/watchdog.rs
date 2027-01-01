//! A prompt the agent went silent on (`promptInactivityTimeout`): the watchdog stops it, fails
//! the turn and restarts the agent (`watchPromptInactivity`, `retireInactivePrompt`), unless
//! the flavor finds the prompt had finished after all (`watchPromptOutcome`).
//!
//! Silence is measured on tokio's monotonic clock, which does not count the host's sleep, so
//! upstream's tolerance for timers that fire late after a wake is not needed.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_acp_core::flavor::{PromptOutcome, PromptOutcomeCheck};
use tern_server_acp_core::runtime::AcpRuntime;
use tern_server_provider::failure::{ProviderFailureInput, make_provider_failure};
use tokio::time::Instant;

use super::Session;
use super::finalize::{FinalizeOptions, TurnEnd};
use super::state::{ActiveTurn, State};
use crate::tool_item::{ProjectedToolStatus, tool_status};

/// `ACP_PROMPT_INACTIVITY_SLICE_MILLIS`: the watchdog looks again at least this often.
const SLICE: Duration = Duration::from_secs(60);
/// `PROMPT_OUTCOME_CHECK_TIMEOUT`: how long a retired prompt's outcome check may take.
const OUTCOME_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// What a look at a silent prompt found.
enum Retirement {
    /// The prompt ended or the turn moved on.
    Done,
    /// It is not silent long enough yet, or something it waits on is open.
    Rearm,
    /// It was stopped: the turn ended and the agent is restarting.
    Retired,
}

/// The prompt a watch is for, until it ends or a steer's takes its place.
#[derive(Clone)]
pub(super) struct WatchedPrompt {
    provider_turn_id: String,
    epoch: u64,
}

impl WatchedPrompt {
    /// The turn whose prompt it is, while the agent still has to answer that.
    pub(super) fn turn<'a>(&self, state: &'a State) -> Option<&'a ActiveTurn> {
        state.active_turn.as_ref().filter(|turn| {
            turn.provider_turn_id == self.provider_turn_id
                && turn.watchdog_epoch == self.epoch
                && !turn.finalized
                && !turn.interrupted
                && !turn.prompt_wire_settled
        })
    }
}

/// `PROMPT_INACTIVITY`'s message: tern stopped a prompt the agent sent nothing on.
fn silence_message(harness: &str, timeout: Duration) -> String {
    let minutes = ((timeout.as_secs_f64() / 60.0).round() as u64).max(1);
    let unit = if minutes == 1 { "minute" } else { "minutes" };
    format!(
        "{harness} sent nothing for {minutes} {unit}, so tern stopped the turn and restarted the agent. Send a message to continue."
    )
}

impl Session {
    /// `watchPromptOutcome`, armed off the lock before the prompt is sent.
    pub(crate) async fn arm_outcome_check(
        &self,
        session_id: &str,
    ) -> Option<Arc<dyn PromptOutcomeCheck>> {
        let flavor = self.flavor.clone();
        let session_id = session_id.to_owned();
        tokio::task::spawn_blocking(move || flavor.watch_prompt_outcome(&session_id))
            .await
            .ok()
            .flatten()
    }

    /// Runs `check` off the lock; `retired` bounds it, as it runs under the transition permit.
    pub(crate) async fn check_outcome(
        driver: &str,
        check: &Arc<dyn PromptOutcomeCheck>,
        result: Value,
        retired: bool,
    ) -> Option<PromptOutcome> {
        let check = check.clone();
        let read = tokio::task::spawn_blocking(move || check.check(&result, retired));
        if !retired {
            return read.await.ok().flatten();
        }
        match tokio::time::timeout(OUTCOME_CHECK_TIMEOUT, read).await {
            Ok(Ok(outcome)) => outcome,
            _ => {
                tracing::error!(driver, "failed to check a silent ACP prompt's outcome");
                None
            }
        }
    }

    /// `promptInactivityPaused`: something the prompt waits on is open, so its silence is not
    /// the agent's.
    pub(super) fn prompt_inactivity_paused(&self, state: &State) -> bool {
        if !state.open_agent_requests.is_empty() || !state.pending_requests.is_empty() {
            return true;
        }
        let Some(turn) = state.active_turn.as_ref() else {
            return false;
        };
        let open_tool = turn.tools.values().iter().any(|tool| {
            matches!(
                tool_status(tool.status),
                ProjectedToolStatus::Pending
                    | ProjectedToolStatus::Running
                    | ProjectedToolStatus::Waiting
            )
        });
        open_tool
            || turn.subagents.keys().into_iter().any(|key| {
                state
                    .subagents
                    .get(key)
                    .is_some_and(|subagent| subagent.task.status.blocks_settlement())
            })
    }

    /// From the prompt's dispatch, says when the agent does not answer it, and stops it after
    /// the flavor's `promptInactivityTimeout`, if it has one.
    pub(crate) fn watch_prompt(
        &self,
        provider_turn_id: &str,
        generation: u64,
        check: Option<Arc<dyn PromptOutcomeCheck>>,
    ) {
        let Some(session) = self.me.upgrade() else {
            return;
        };
        // A steer's prompt brings its own watches, which replace these.
        let watched = {
            let mut state = session.lock();
            let Some(turn) = state.active_turn.as_mut() else {
                return;
            };
            turn.last_progress_at = Instant::now();
            turn.watchdog_epoch += 1;
            let epoch = turn.watchdog_epoch;
            session.note_answer(&mut state);
            WatchedPrompt {
                provider_turn_id: provider_turn_id.to_owned(),
                epoch,
            }
        };
        tokio::spawn(Self::watch_silence(self.me.clone(), watched.clone()));
        if let Some(timeout) = session.flavor.prompt_inactivity_timeout() {
            session.watch_prompt_inactivity(watched, generation, timeout, check);
        }
    }

    /// `watchPromptInactivity`: the turn's prompt is stopped once the agent has shown no
    /// progress for `timeout`.
    fn watch_prompt_inactivity(
        self: Arc<Self>,
        watched: WatchedPrompt,
        generation: u64,
        timeout: Duration,
        check: Option<Arc<dyn PromptOutcomeCheck>>,
    ) {
        let session = self;
        tokio::spawn(async move {
            loop {
                let remaining = {
                    let state = session.lock();
                    let Some(turn) = watched.turn(&state) else {
                        return;
                    };
                    (turn.last_progress_at + timeout).saturating_duration_since(Instant::now())
                };
                if !remaining.is_zero() {
                    tokio::time::sleep(remaining.min(SLICE)).await;
                    continue;
                }
                let _permit = session.transition.lock().await;
                let retirement = session
                    .retire_inactive_prompt(
                        &watched.provider_turn_id,
                        generation,
                        timeout,
                        check.as_ref(),
                    )
                    .await;
                if !matches!(retirement, Retirement::Rearm) {
                    return;
                }
            }
        });
    }

    /// Lets go of an agent that no longer answers: its callbacks are ignored from now on, what it
    /// asked is cancelled, and the next turn starts a new one. The caller closes the runtime it
    /// returns.
    pub(super) fn retire_runtime(&self, state: &mut State) -> Option<AcpRuntime> {
        // `quarantineNativeTransportAtGeneration`, `advanceRuntimeCallbackGeneration`.
        let generation = state.allocate_generation();
        state.turn_to_generation(generation);
        state.runtime_restart_required = true;
        self.cancel_pending_runtime_requests(state);
        state.runtime.take()
    }

    /// `retireInactivePrompt`, under the transition permit so Stop and the next turn see a
    /// running prompt or a replaced agent: the prompt's agent is stopped, its callbacks are
    /// ignored from now on, and the turn ends.
    async fn retire_inactive_prompt(
        &self,
        provider_turn_id: &str,
        generation: u64,
        timeout: Duration,
        check: Option<&Arc<dyn PromptOutcomeCheck>>,
    ) -> Retirement {
        let retired_runtime = {
            let mut state = self.lock();
            if state.generation != generation {
                return Retirement::Done;
            }
            let Some(turn) = state
                .active_turn
                .as_mut()
                .filter(|turn| turn.provider_turn_id == provider_turn_id)
            else {
                return Retirement::Done;
            };
            if turn.finalized || turn.interrupted || turn.prompt_wire_settled {
                return Retirement::Done;
            }
            let now = Instant::now();
            if turn.last_progress_at + timeout > now {
                return Retirement::Rearm;
            }
            if self.prompt_inactivity_paused(&state) {
                if let Some(turn) = state.active_turn.as_mut() {
                    turn.last_progress_at = now;
                }
                return Retirement::Rearm;
            }
            let retired = self.retire_runtime(&mut state);
            self.terminalize_open_foreground_tools(&mut state, ProjectedToolStatus::Failed, false);
            retired
        };
        let recorded = match check {
            Some(check) => {
                Self::check_outcome(
                    self.driver,
                    check,
                    json!({ "stopReason": "end_turn" }),
                    true,
                )
                .await
            }
            None => None,
        };
        {
            // The failed turn's subagents read their last transcripts off the lock first.
            let _reads = self.read_turn_end().await;
            let mut state = self.lock();
            let open = state
                .active_turn
                .as_ref()
                .is_some_and(|turn| turn.provider_turn_id == provider_turn_id && !turn.finalized);
            if open {
                match recorded {
                    Some(PromptOutcome::Completed) => {
                        self.finalize_turn(&mut state, TurnEnd::Completed, None);
                    }
                    // A retired prompt's agent is gone, so there is no session to resume.
                    Some(PromptOutcome::Failed {
                        failure,
                        thread_disposition,
                        ..
                    }) => {
                        let options = FinalizeOptions {
                            thread_disposition: Some(thread_disposition),
                            ..FinalizeOptions::default()
                        };
                        self.finalize_turn_with(
                            &mut state,
                            TurnEnd::Failed,
                            Some(failure),
                            options,
                        );
                    }
                    None => {
                        let harness = self.flavor.harness_name().unwrap_or(self.driver);
                        let message = silence_message(harness, timeout);
                        let failure = make_provider_failure(&ProviderFailureInput {
                            class: Some("provider_error"),
                            message: Some(&message),
                            ..ProviderFailureInput::default()
                        });
                        self.finalize_turn(&mut state, TurnEnd::Failed, Some(failure));
                    }
                }
            }
        }
        tracing::warn!(
            driver = self.driver,
            provider_session_id = self.provider_session_id.as_str(),
            provider_turn_id,
            timeout_millis = timeout.as_millis() as u64,
            "orchestration-v2.acp-prompt-inactive"
        );
        if let Some(runtime) = retired_runtime {
            runtime.close().await;
        }
        Retirement::Retired
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::silence_message;

    #[test]
    fn the_silence_message_counts_whole_minutes() {
        assert_eq!(
            silence_message("Antigravity", Duration::from_secs(15 * 60)),
            "Antigravity sent nothing for 15 minutes, so tern stopped the turn and restarted the agent. Send a message to continue."
        );
        assert!(silence_message("agent", Duration::from_secs(20)).contains("for 1 minute,"));
    }
}
