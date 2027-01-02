//! Saying that the agent does not answer: an agent that retries on its own after its provider
//! refused a request tells its client nothing of it, so its turn looks like one it works on.
//! Once the turn's prompt went without an answer for a while, the provider session says since
//! when (`silentSince`), until something arrives or the turn ends. tern does not know why the
//! agent is silent, and neither stops the turn nor restarts the agent for it.
//!
//! When silence is not the agent's own, as while a tool runs or a request waits for the user, is
//! the same as for the prompt's inactivity watchdog ([`Session::prompt_inactivity_paused`]).

use std::slice;
use std::sync::Weak;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use tokio::time::Instant;

use super::Session;
use super::state::State;
use super::watchdog::WatchedPrompt;

/// Whether an update is a message or a thought of whitespace alone, which shows nothing: an
/// agent that only retries can send one line break at each try.
pub(super) fn is_blank_text(update: &Value) -> bool {
    let is_text = matches!(
        update["sessionUpdate"].as_str(),
        Some("agent_message" | "agent_message_chunk" | "agent_thought" | "agent_thought_chunk")
    );
    let blocks = match &update["content"] {
        Value::Null => &[],
        Value::Array(blocks) => blocks.as_slice(),
        block => slice::from_ref(block),
    };
    is_text
        && blocks.iter().all(|block| {
            block["type"] == "text"
                && block["text"]
                    .as_str()
                    .is_none_or(|text| text.trim().is_empty())
        })
}

impl Session {
    /// Something of the agent arrived, so it is not silent, and its silence counts from now.
    pub(super) fn note_answer(&self, state: &mut State) {
        if let Some(turn) = state.active_turn.as_mut() {
            turn.last_answer_at = Instant::now();
            self.report_silence(state, None);
        }
    }

    /// Reports since when the agent has been silent, or that it no longer is. Only a change goes
    /// out.
    pub(super) fn report_silence(&self, state: &mut State, since: Option<&str>) {
        self.report_on_session(state, "silentSince", since);
    }

    /// Reports the agent silent once `watched` went without an answer for as long as the user
    /// has it ([`AcpHost::silence_notice`](crate::AcpHost)). A change of that holds from the next
    /// look, also for a turn under way. Between its looks it holds nothing of the session, which
    /// may close meanwhile.
    pub(super) async fn watch_silence(session: Weak<Self>, watched: WatchedPrompt) {
        loop {
            let look_again = {
                let Some(session) = session.upgrade() else {
                    return;
                };
                let mut state = session.lock();
                let Some(turn) = watched.turn(&state) else {
                    return;
                };
                let now = Instant::now();
                let limit = (session.host.silence_notice)();
                let due = turn.last_answer_at + limit;
                if due > now {
                    due
                } else {
                    if session.prompt_inactivity_paused(&state) {
                        session.note_answer(&mut state);
                    } else if !state.provider_session.contains_key("silentSince") {
                        let silent = now - turn.last_answer_at;
                        session.report_silence(&mut state, Some(&ago(silent)));
                    }
                    now + limit
                }
            };
            tokio::time::sleep_until(look_again).await;
        }
    }
}

/// The time `elapsed` ago, as the provider session's other times are written. Silence is
/// measured on tokio's clock, which does not count the host's sleep.
fn ago(elapsed: Duration) -> String {
    let elapsed = SignedDuration::try_from(elapsed).unwrap_or(SignedDuration::ZERO);
    let now = Timestamp::now();
    tern_server_wire::time::format_iso(now.checked_sub(elapsed).unwrap_or(now))
}
