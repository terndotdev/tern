//! A message sent while the turn runs (`steerTurn`). An agent that reads a prompt sent mid-turn
//! as a steer (`steersWithPrompt`) gets it as one (`steerWithPrompt`): the new prompt carries the
//! turn on in place of the one before, also past one that already ended, and the turn completes
//! when it does. The reply and reasoning streaming when it goes out end there, so what the agent
//! writes next is a new item after the steer's message. A failure a clean stop hid, which the
//! flavor says the session can carry on from, is resent the same way once (`resumeWith`).

use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_acp_core::errors::{self, Failure};
use tern_server_provider::AdapterError;
use tokio::sync::{oneshot, watch};

use super::Session;
use super::finalize::{FinalizeOptions, TurnEnd};
use super::follow::{AppContextOffer, PromptRun};
use super::prompt::{app_context_pair, format_app_context_entry, unsent_app_context};
use crate::tool_item::ProjectedToolStatus;

impl Session {
    /// `steerTurn`: an agent that steers with a prompt gets the message as one; any other
    /// refuses, and the server restarts the turn with it instead.
    pub(crate) async fn steer_turn(&self, input: Value) -> Result<Value, AdapterError> {
        let provider_thread_id = input["providerThread"]["id"].as_str().unwrap_or_default();
        if !self.steers() {
            return Err(
                errors::steer_unsupported(self.driver, provider_thread_id).into_adapter_error()
            );
        }
        let provider_turn_id = input["providerTurnId"].as_str().unwrap_or_default();
        match self.steer_with_prompt(&input).await {
            Ok(()) => Ok(Value::Null),
            Err(cause) => {
                Err(
                    errors::steer_run(self.driver, provider_thread_id, provider_turn_id, &cause)
                        .into_adapter_error(),
                )
            }
        }
    }

    /// `steerWithPrompt`: returns once the prompt reached the agent.
    pub(crate) async fn steer_with_prompt(&self, input: &Value) -> Result<(), Failure> {
        let message = &input["message"];
        let user_text = message["text"].as_str().unwrap_or_default();
        let attachments: Vec<Value> = message["attachments"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let is_slash_command = user_text.trim_start().starts_with('/');
        let text = self
            .message_text_with_attachment_paths(user_text, &attachments)
            .await;
        let attachment_blocks = self.prompt_attachment_blocks(&text, attachments).await?;
        let provider_turn_id = input["providerTurnId"].as_str().unwrap_or_default();
        let not_active = || {
            Failure::from(errors::protocol(
                self.driver,
                format!("Provider turn {provider_turn_id} is not active and cannot be steered."),
            ))
        };
        let Some(session) = self.arc() else {
            return Err(not_active());
        };
        let _permit = self.transition.lock().await;
        let (dispatched, on_dispatch) = oneshot::channel();
        let (runtime, sequence, generation, run, previous) = {
            let mut state = self.lock();
            let generation = state.generation;
            let runtime = state.runtime.clone();
            let session_id = match state.active_turn.as_ref() {
                Some(turn)
                    if turn.provider_turn_id == provider_turn_id
                        && !turn.finalized
                        && !turn.interrupted =>
                {
                    turn.native_thread_id.clone()
                }
                _ => return Err(not_active()),
            };
            let Some(runtime) = runtime else {
                return Err(not_active());
            };
            // The text so far answered the prompt before: it ends here, so the reply to the
            // steer starts a new item, after the steer's message, instead of growing the old one.
            self.close_text_streams(&mut state);
            let compaction_marker = state.compaction_markers.get(&session_id).copied();
            let delivered = state.delivered_app_context.get(&session_id).cloned();
            let Some(turn) = state.active_turn.as_mut() else {
                return Err(not_active());
            };
            let seen = turn.app_context_offered.clone().or(delivered);
            let entries = unsent_app_context(&input["appContext"], seen.as_ref(), is_slash_command);
            let app_context = (!entries.is_empty()).then(|| {
                let pairs: Vec<(String, String)> = entries.iter().map(app_context_pair).collect();
                let mut offered = seen.unwrap_or_default();
                offered.extend(pairs.iter().cloned());
                let before = turn.app_context_offered.replace(offered.clone());
                turn.app_context_sequence += 1;
                AppContextOffer {
                    entries: pairs,
                    offered: Some(offered),
                    before,
                    compaction_marker,
                    sequence: turn.app_context_sequence,
                }
            });
            let mut prompt: Vec<Value> = entries
                .iter()
                .map(|entry| json!({ "type": "text", "text": format_app_context_entry(entry) }))
                .collect();
            prompt.push(json!({ "type": "text", "text": text }));
            prompt.extend(attachment_blocks);
            // The steer's prompt carries the turn on, also past a prompt that already ended.
            let (release, released) = watch::channel(false);
            let previous = std::mem::replace(&mut turn.release, release);
            turn.prompt_wire_settled = false;
            turn.prompt_settled = false;
            turn.prompt_settled_status = None;
            turn.background_finalize_generation += 1;
            turn.last_progress_at = tokio::time::Instant::now();
            turn.prompt_sequence += 1;
            let run = PromptRun {
                prompt,
                parts: None,
                app_context,
                dispatched: Some(dispatched),
                release: released,
            };
            (runtime, turn.prompt_sequence, generation, run, previous)
        };
        tokio::spawn(session.follow_prompt(runtime, sequence, generation, run));
        // The prompt before lets its answer go only now, so the steer's goes out next.
        previous.send_replace(true);
        drop(_permit);
        let _ = on_dispatch.await;
        Ok(())
    }

    /// `resumeWith`: a failure a clean stop hid, which the session can carry on from, sends the
    /// flavor's text as a steer; if that fails, the turn fails with the hidden failure.
    pub(crate) fn resume_prompt(
        self: Arc<Self>,
        generation: u64,
        provider_turn_id: String,
        text: String,
        failure: Value,
        thread_disposition: String,
    ) {
        tokio::spawn(async move {
            let input = {
                let state = self.lock();
                let Some(turn) = state
                    .active_turn
                    .as_ref()
                    .filter(|turn| turn.provider_turn_id == provider_turn_id)
                else {
                    return;
                };
                let mut message = turn.input["message"].clone();
                message["text"] = json!(text);
                message["attachments"] = json!([]);
                json!({
                    "threadId": turn.input["threadId"],
                    "runId": turn.input["runId"],
                    "providerThread": turn.input["providerThread"],
                    "providerTurnId": provider_turn_id,
                    "message": message,
                })
            };
            if self.steer_with_prompt(&input).await.is_ok() {
                return;
            }
            let _reads = self.read_turn_end().await;
            let mut state = self.lock();
            let open = state.generation == generation
                && state.active_turn.as_ref().is_some_and(|turn| {
                    turn.provider_turn_id == provider_turn_id
                        && !turn.finalized
                        && !turn.interrupted
                });
            if !open {
                return;
            }
            state.runtime_restart_required = true;
            self.terminalize_open_foreground_tools(&mut state, ProjectedToolStatus::Failed, false);
            let options = FinalizeOptions {
                child_turns_continue: self.has_surviving_background_work(&state),
                thread_disposition: Some(thread_disposition),
            };
            self.finalize_turn_with(&mut state, TurnEnd::Failed, Some(failure), options);
        });
    }
}
