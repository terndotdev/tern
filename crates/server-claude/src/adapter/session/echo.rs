//! Which frames are the turn's (`handleSdkMessage`): Claude can still be answering something
//! else when a prompt goes in, so the root frames that could belong to another turn wait until
//! Claude echoes the prompt's uuid, and a result for another turn does not end this one.
//!
//! A turn Claude started on its own before the prompt (a wake) is dropped here until the step
//! that buffers wakes; upstream buffers it for a continuation turn.

use serde_json::Value;
use tern_server_provider::failure::{ProviderFailureInput, make_provider_failure};

use super::Session;
use super::finalize::TurnEnd;
use super::state::{EchoMode, State};
use crate::adapter::result;
use crate::usage::tokens::LedgerUsage;

/// `claudePromptLifecycle`: a `command_lifecycle` frame's prompt and state.
pub(crate) fn prompt_lifecycle(message: &Value) -> Option<(&str, &str)> {
    if message["type"] != "command_lifecycle" {
        return None;
    }
    Some((
        message["command_uuid"].as_str()?,
        message["state"].as_str()?,
    ))
}

/// `isClaudePromptEchoGatedFrame`: a frame that could answer another turn's prompt.
fn is_gated(message: &Value) -> bool {
    match message["type"].as_str() {
        Some("assistant" | "stream_event" | "user") => {
            message.get("parent_tool_use_id") == Some(&Value::Null)
        }
        Some("result") => true,
        _ => false,
    }
}

/// `claudeFrameToolUseIds`.
fn frame_tool_use_ids(message: &Value) -> Vec<&str> {
    let mut ids = Vec::new();
    if let Some(parent) = message["parent_tool_use_id"].as_str() {
        ids.push(parent);
    }
    if message["type"] == "system"
        && let Some(id) = message["tool_use_id"].as_str()
    {
        ids.push(id);
    }
    ids
}

/// `heldToolUseIds`: the calls the held root frames started.
fn held_tool_use_ids(held: &[Value]) -> Vec<String> {
    held.iter()
        .filter(|frame| crate::adapter::tool::parent_tool_use_id(frame).is_none())
        .flat_map(crate::adapter::tool::tool_use_blocks)
        .filter_map(|block| block["id"].as_str().map(str::to_owned))
        .collect()
}

/// `isClaudeResultForOtherTurn`: without an echo, a result from outside the user proves another
/// turn only on a CLI known to echo prompts.
fn is_result_for_other_turn(
    message: &Value,
    prompt_uuid: &str,
    steer_uuids: &std::collections::HashSet<String>,
    mode: EchoMode,
) -> bool {
    let echoed = result::echoed_prompt_uuids(message);
    if !echoed.is_empty() {
        return !echoed
            .iter()
            .any(|uuid| uuid == prompt_uuid || steer_uuids.contains(uuid));
    }
    mode != EchoMode::Unknown
        && message["origin"].is_object()
        && message["origin"]["kind"] != "human"
}

impl Session {
    /// A frame of query `number`, routed by whether it is the turn's.
    pub(crate) fn route_frame(
        &self,
        state: &mut State,
        number: u64,
        message: &Value,
        growth: Option<LedgerUsage>,
    ) {
        let ours = state
            .active_turn
            .as_ref()
            .is_some_and(|turn| turn.query == number);
        if ours
            && state
                .active_turn
                .as_ref()
                .is_some_and(|turn| !turn.pending_steers.is_empty())
        {
            self.mark_steers_accepted(state, message);
        }
        let gate = state.active_turn.as_ref().and_then(|turn| {
            (ours && !turn.prompt_echo_confirmed)
                .then(|| turn.prompt_uuid.clone())
                .flatten()
        });
        let Some(prompt_uuid) = gate else {
            self.handle_message(state, number, message, growth);
            return;
        };
        let mode = state
            .live
            .as_ref()
            .map_or(EchoMode::Unknown, |live| live.echo_mode);

        if result::echoed_prompt_uuids(message).contains(&prompt_uuid) {
            let gated_before = state
                .active_turn
                .as_ref()
                .map_or(0, |turn| turn.gated_frames_before_echo);
            if matches!(mode, EchoMode::Unknown | EchoMode::Acknowledged)
                && let Some(live) = state.live.as_mut()
            {
                live.echo_mode = if message["type"] != "result" && gated_before == 0 {
                    EchoMode::Early
                } else {
                    EchoMode::ResultOnly
                };
            }
            self.release_held_frames(state, number);
            self.handle_message(state, number, message, growth);
            return;
        }

        if let Some((uuid, lifecycle)) = prompt_lifecycle(message)
            && uuid == prompt_uuid
        {
            if mode == EchoMode::Unknown
                && let Some(live) = state.live.as_mut()
            {
                live.echo_mode = EchoMode::Acknowledged;
            }
            let Some(turn) = state.active_turn.as_mut() else {
                return;
            };
            if lifecycle == "started" {
                turn.prompt_started = true;
            }
            // A prompt uuid Claude recorded before completes without starting a turn.
            if lifecycle == "completed" && !turn.prompt_started {
                tracing::warn!(
                    provider_turn_id = turn.provider_turn_id,
                    "Claude completed the prompt without starting a turn"
                );
                let failure = make_provider_failure(&ProviderFailureInput {
                    class: Some("provider_error"),
                    message: Some(
                        "Claude acknowledged the message but never started a turn for it.",
                    ),
                    ..ProviderFailureInput::default()
                });
                self.finalize_turn(state, TurnEnd::Failed, Some(failure), None, None);
                return;
            }
        }

        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        if !is_gated(message) {
            if !turn.held_root_frames.is_empty() {
                let held = held_tool_use_ids(&turn.held_root_frames);
                if frame_tool_use_ids(message)
                    .iter()
                    .any(|id| held.iter().any(|known| known == id))
                {
                    turn.held_root_frames.push(message.clone());
                    return;
                }
            }
            self.handle_message(state, number, message, growth);
            return;
        }
        turn.gated_frames_before_echo += 1;
        if message["type"] == "result"
            && is_result_for_other_turn(message, &prompt_uuid, &turn.steer_uuids, mode)
        {
            let held = std::mem::take(&mut turn.held_root_frames);
            turn.gated_frames_before_echo = 0;
            if message["num_turns"] == 0 {
                turn.held_root_frames = held;
                return;
            }
            tracing::info!(
                provider_turn_id = turn.provider_turn_id,
                held_frames = held.len(),
                "Claude answered another turn before the prompt"
            );
            return;
        }
        if mode != EchoMode::Early {
            self.handle_message(state, number, message, growth);
            return;
        }
        if message["type"] != "result" {
            turn.held_root_frames.push(message.clone());
            return;
        }
        self.release_held_frames(state, number);
        self.handle_message(state, number, message, growth);
    }

    /// `releaseHeldRootFrames`: the echo came, so the held frames are the turn's.
    pub(crate) fn release_held_frames(&self, state: &mut State, number: u64) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        turn.prompt_echo_confirmed = true;
        let held = std::mem::take(&mut turn.held_root_frames);
        for frame in held {
            self.handle_message(state, number, &frame, None);
        }
    }
}
