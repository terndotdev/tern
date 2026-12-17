//! Loading a session, ported from upstream's `runtimeModel.ts`: which notifications are the
//! agent replaying the session's history, waiting until that replay goes quiet, and the load
//! response tern makes up from the agent's initialize response when the agent never answers.

use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::time::Instant;

use super::content::acp_content_block_display_text;
use super::js::{as_record, str_field};

/// Whether the notification is part of a replay (`sessionUpdateIsReplay`): Grok marks them with
/// `_meta.isReplay`.
pub fn session_update_is_replay(params: &Value) -> bool {
    as_record(params.get("_meta")).and_then(|meta| meta.get("isReplay")) == Some(&Value::Bool(true))
}

fn shows_text(content: Option<&Value>) -> bool {
    content
        .and_then(acp_content_block_display_text)
        .is_some_and(|text| !text.is_empty())
}

/// Whether the notification shows the session load replay is still going
/// (`sessionUpdateCountsAsLoadReplayActivity`). Empty message chunks are keepalives, and while a
/// load gate is active only notifications of `gated_session_id` count.
pub fn session_update_counts_as_load_replay_activity(
    params: &Value,
    gated_session_id: Option<&str>,
) -> bool {
    if let Some(gated) = gated_session_id
        && str_field(Some(params), "sessionId") != Some(gated)
    {
        return false;
    }
    if session_update_is_replay(params) {
        return true;
    }
    let update = params.get("update");
    match str_field(update, "sessionUpdate").unwrap_or("") {
        "agent_message_chunk" | "agent_thought_chunk" => {
            shows_text(update.and_then(|update| update.get("content")))
        }
        "agent_message" | "agent_thought" => update
            .and_then(|update| update.get("content"))
            .and_then(Value::as_array)
            .is_some_and(|content| content.iter().any(|block| shows_text(Some(block)))),
        "tool_call"
        | "tool_call_update"
        | "plan"
        | "plan_update"
        | "plan_removed"
        | "available_commands_update"
        | "current_mode_update"
        | "config_option_update"
        | "session_info_update"
        | "usage_update"
        | "compaction_update"
        | "compaction_summary_chunk" => true,
        _ => false,
    }
}

/// A `session/load` waiting on the agent's replay (`SessionLoadGate`).
#[derive(Clone, Debug, PartialEq)]
pub struct SessionLoadGate {
    /// Whether the load is still waiting.
    pub active: bool,
    /// The session being loaded.
    pub session_id: String,
    /// When the last replay activity arrived.
    pub last_activity_at: Option<Instant>,
    /// How long the replay must stay quiet.
    pub idle_gap: Duration,
    /// The agent's ACP initialize response.
    pub initialize_result: Value,
    /// Config options to offer once loaded.
    pub candidate_config_options: Option<Vec<Value>>,
}

const SESSION_LOAD_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Waits until an active gate's replay has been quiet for its idle gap, polling every 25 ms, and
/// answers the load with [`synthetic_load_session_response_from_initialize`]
/// (`waitForSessionLoadReplayIdle`).
pub async fn wait_for_session_load_replay_idle(gate: &Mutex<Option<SessionLoadGate>>) -> Value {
    loop {
        let ready = {
            let gate = gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            gate.as_ref().and_then(|gate| {
                let last = gate.last_activity_at.filter(|_| gate.active)?;
                (Instant::now().saturating_duration_since(last) >= gate.idle_gap)
                    .then(|| gate.initialize_result.clone())
            })
        };
        if let Some(initialize_result) = ready {
            return synthetic_load_session_response_from_initialize(&initialize_result);
        }
        tokio::time::sleep(SESSION_LOAD_POLL_INTERVAL).await;
    }
}

/// `_meta`: absent, null, or a record (`Schema.Record(Schema.String, Schema.Json)`).
fn is_meta(record: &Map<String, Value>) -> bool {
    matches!(
        record.get("_meta"),
        None | Some(Value::Null | Value::Object(_))
    )
}

/// An optional nullable string field: absent, null, or a string.
fn is_optional_string(record: &Map<String, Value>, key: &str) -> bool {
    matches!(record.get(key), None | Some(Value::Null | Value::String(_)))
}

fn is_string(record: &Map<String, Value>, key: &str) -> bool {
    record.get(key).is_some_and(Value::is_string)
}

fn is_array_of(
    record: &Map<String, Value>,
    key: &str,
    item: fn(&Map<String, Value>) -> bool,
) -> bool {
    record
        .get(key)
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items
                .iter()
                .all(|value| value.as_object().is_some_and(item))
        })
}

/// The compat `SessionModelState` check of the removed unstable model API.
fn is_session_model_state(value: &Value) -> bool {
    let is_model_info = |model: &Map<String, Value>| {
        is_string(model, "modelId")
            && is_string(model, "name")
            && is_optional_string(model, "description")
            && is_meta(model)
    };
    value.as_object().is_some_and(|state| {
        is_string(state, "currentModelId")
            && is_array_of(state, "availableModels", is_model_info)
            && is_meta(state)
    })
}

/// The ACP v1 `SessionModeState` check; modes were removed from ACP v2, so the v1 wire schema is
/// the source of truth.
fn is_session_mode_state(value: &Value) -> bool {
    let is_mode = |mode: &Map<String, Value>| {
        is_string(mode, "id")
            && is_string(mode, "name")
            && is_optional_string(mode, "description")
            && is_meta(mode)
    };
    value.as_object().is_some_and(|state| {
        is_string(state, "currentModeId")
            && is_array_of(state, "availableModes", is_mode)
            && is_meta(state)
    })
}

/// The model state an agent put in its initialize response's `_meta.modelState`, when it is a
/// well-formed `SessionModelState` (`sessionModelStateFromInitialize`).
pub fn session_model_state_from_initialize(initialize_result: &Value) -> Option<Value> {
    let model_state = as_record(initialize_result.get("_meta"))?.get("modelState")?;
    is_session_model_state(model_state).then(|| model_state.clone())
}

/// The load response tern answers a replayed load with
/// (`syntheticLoadSessionResponseFromInitialize`): the well-formed mode state of the initialize
/// response's `_meta.modeState`, and `_meta.ternSessionLoadReady` set to `replay_idle`.
pub fn synthetic_load_session_response_from_initialize(initialize_result: &Value) -> Value {
    let modes = as_record(initialize_result.get("_meta"))
        .and_then(|meta| meta.get("modeState"))
        .filter(|state| is_session_mode_state(state));
    let mut response = Map::new();
    if let Some(modes) = modes {
        response.insert("modes".to_owned(), modes.clone());
    }
    let mut meta = Map::new();
    meta.insert(
        "ternSessionLoadReady".to_owned(),
        Value::String("replay_idle".to_owned()),
    );
    response.insert("_meta".to_owned(), Value::Object(meta));
    Value::Object(response)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::model::config::{AcpSessionMode, parse_session_mode_state};

    #[test]
    fn detects_replays_and_ignores_keepalive_chunks() {
        let chunk = |text: &str| json!({ "sessionId": "session-1", "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } } });
        let mut replayed = chunk("replayed");
        replayed["_meta"] = json!({ "isReplay": true });
        assert!(session_update_is_replay(&replayed));
        assert!(!session_update_is_replay(&chunk("live")));
        assert!(!session_update_counts_as_load_replay_activity(
            &chunk(""),
            None
        ));
        let tool_call = json!({
            "_meta": { "isReplay": true },
            "sessionId": "session-1",
            "update": { "sessionUpdate": "tool_call", "toolCallId": "replay-tool", "title": "Replay", "kind": "search", "status": "completed" },
        });
        assert!(session_update_counts_as_load_replay_activity(
            &tool_call, None
        ));
    }

    #[test]
    fn ignores_replay_activity_of_other_sessions_while_a_gate_is_active() {
        let chunk = |session: &str| json!({ "sessionId": session, "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "replay" } } });
        assert!(!session_update_counts_as_load_replay_activity(
            &chunk("session-other"),
            Some("session-loading")
        ));
        assert!(session_update_counts_as_load_replay_activity(
            &chunk("session-loading"),
            Some("session-loading")
        ));
    }

    #[test]
    fn keeps_only_well_formed_initialize_mode_state() {
        let malformed = synthetic_load_session_response_from_initialize(&json!({
            "protocolVersion": 1,
            "_meta": { "modeState": { "currentModeId": "code", "availableModes": [{ "id": "code", "name": 12 }] } },
        }));
        assert_eq!(
            malformed,
            json!({ "_meta": { "ternSessionLoadReady": "replay_idle" } })
        );
        let response = synthetic_load_session_response_from_initialize(&json!({
            "protocolVersion": 1,
            "_meta": {
                "modeState": {
                    "currentModeId": "code",
                    "availableModes": [
                        { "id": "ask", "name": "Ask", "description": null },
                        { "id": "code", "name": "Code", "description": "Edit files", "_meta": null },
                    ],
                    "_meta": null,
                },
            },
        }));
        let modes = parse_session_mode_state(&response).expect("modes");
        assert_eq!(modes.current_mode_id, "code");
        assert_eq!(
            modes.available_modes,
            [
                AcpSessionMode {
                    id: "ask".to_owned(),
                    name: "Ask".to_owned(),
                    description: None
                },
                AcpSessionMode {
                    id: "code".to_owned(),
                    name: "Code".to_owned(),
                    description: Some("Edit files".to_owned()),
                },
            ]
        );
    }

    #[test]
    fn reads_initialize_model_state_and_ignores_malformed_model_state() {
        let model_state = json!({
            "currentModelId": "grok-4.7",
            "availableModels": [
                { "modelId": "grok-4.7", "name": "Grok 4.7", "description": null, "_meta": { "reasoningEfforts": [{ "id": "high", "default": true }] } },
                { "modelId": "grok-4.6", "name": "Grok 4.6" },
            ],
        });
        let initialize = json!({ "protocolVersion": 1, "_meta": { "modelState": model_state } });
        assert_eq!(
            session_model_state_from_initialize(&initialize),
            Some(model_state.clone())
        );
        let missing_name = json!({ "protocolVersion": 1, "_meta": { "modelState": { "currentModelId": "grok-4.7", "availableModels": [{ "modelId": "grok-4.7" }] } } });
        assert_eq!(session_model_state_from_initialize(&missing_name), None);
        let mut bad_meta = model_state.clone();
        bad_meta["_meta"] = json!("not an object");
        assert_eq!(
            session_model_state_from_initialize(
                &json!({ "protocolVersion": 1, "_meta": { "modelState": bad_meta } })
            ),
            None
        );
        let mut array_meta = model_state;
        array_meta["_meta"] = json!([1]);
        assert_eq!(
            session_model_state_from_initialize(
                &json!({ "protocolVersion": 1, "_meta": { "modelState": array_meta } })
            ),
            None
        );
    }

    #[tokio::test(start_paused = true)]
    async fn answers_a_load_once_the_replay_goes_quiet() {
        let gate = Arc::new(Mutex::new(Some(SessionLoadGate {
            active: true,
            session_id: "session-1".to_owned(),
            last_activity_at: Some(Instant::now()),
            idle_gap: Duration::from_millis(200),
            initialize_result: json!({ "protocolVersion": 1 }),
            candidate_config_options: None,
        })));
        let started = Instant::now();
        let response = wait_for_session_load_replay_idle(&gate).await;
        assert_eq!(
            response,
            json!({ "_meta": { "ternSessionLoadReady": "replay_idle" } })
        );
        assert!(started.elapsed() >= Duration::from_millis(200));
        assert!(started.elapsed() < Duration::from_millis(250));
    }
}
