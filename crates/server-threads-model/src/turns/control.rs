//! What the effects that reach a turn under way decide, ported from `RuntimeRequestService`
//! (`respond`) and `ProviderTurnControlService` (`steer`, `interrupt`): which turn an effect
//! names (`Reference`), whether it still reaches it (`Target`), what the session is sent for a
//! steer, an answer and an interrupt, why a steer failed (`SteerFailed`), and when an interrupted
//! turn has settled.
//!
//! `tern-server-threads`' `turns::control` reads the turn and the message, finds the live session,
//! calls it and waits.

use serde_json::{Map, Value, json};

use super::start::with_sender_note;

/// Why an effect refuses the turn its request recorded.
pub const INVALID_TARGET: &str = "The recorded provider execution target is no longer valid.";

/// Why a steer whose message, or the run it was sent to, is gone fails.
pub const STEER_MESSAGE_MISSING: &str = "The persisted steering message or target run is missing.";

/// The turn an effect's request names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub session_id: String,
    pub provider_thread_id: String,
    pub provider_turn_id: String,
}

impl Reference {
    pub fn of(request: &Value) -> Self {
        let field = |key: &str| request[key].as_str().unwrap_or_default().to_owned();
        Self {
            session_id: field("providerSessionId"),
            provider_thread_id: field("providerThreadId"),
            provider_turn_id: field("providerTurnId"),
        }
    }
}

/// `getProviderControlContext`: a provider turn, its provider thread and its attempt's status.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub provider_thread: Map<String, Value>,
    pub turn: Map<String, Value>,
    pub attempt_status: Option<String>,
}

impl Target {
    /// Whether the turn is still where the request recorded it: on its provider thread, which the
    /// session still holds.
    pub fn held_by(&self, session_id: &str) -> bool {
        self.provider_thread["providerSessionId"].as_str() == Some(session_id)
            && self.turn["providerThreadId"] == self.provider_thread["id"]
    }

    fn status(&self) -> Option<&str> {
        self.turn.get("status").and_then(Value::as_str)
    }

    pub fn completed(&self) -> bool {
        self.status() == Some("completed")
    }

    pub fn running(&self) -> bool {
        self.status() == Some("running")
    }

    /// Whether the terminal of an interrupted turn was ingested, so what follows a Stop sees the
    /// run as it ended: neither the turn nor its attempt runs.
    pub fn settled(&self) -> bool {
        !self.running() && self.attempt_status.as_deref() != Some("running")
    }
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

/// The target a steer reaches: one that is still the recorded one and has not completed.
pub fn steerable(target: Option<Target>, session_id: &str) -> Result<Target, SteerFailed> {
    let target = target
        .filter(|target| target.held_by(session_id))
        .ok_or_else(|| SteerFailed::Other(INVALID_TARGET.to_owned()))?;
    if target.completed() {
        return Err(SteerFailed::TurnCompleted);
    }
    Ok(target)
}

/// The message a steer sends: the stored one, which names the run it was sent to.
pub fn steer_message(
    stored: Option<Map<String, Value>>,
) -> Result<Map<String, Value>, SteerFailed> {
    stored
        .filter(|message| message.get("runId").is_some_and(Value::is_string))
        .ok_or_else(|| SteerFailed::Other(STEER_MESSAGE_MISSING.to_owned()))
}

/// What the session is sent for a steer (`steerTurn`): the message with `text`, its text for the
/// provider, under its sender's note, and the model the request changes to, if any.
pub fn steer_input(
    thread_id: &str,
    request: &Value,
    target: &Target,
    message: &Map<String, Value>,
    text: &str,
) -> Value {
    let field = |key: &str| message.get(key).cloned();
    let mut sent = json!({
        "messageId": request["messageId"].as_str().unwrap_or_default(),
        "text": with_sender_note(message, text),
        "attachments": field("attachments").unwrap_or(json!([])),
        "createdBy": field("createdBy").unwrap_or(Value::Null),
        "creationSource": field("creationSource").unwrap_or(Value::Null),
    });
    for key in ["scheduledTaskId", "senderThreadId"] {
        if let Some(id) = field(key).filter(Value::is_string) {
            sent[key] = id;
        }
    }
    let mut input = json!({
        "threadId": thread_id,
        "runId": message["runId"],
        "providerThread": target.provider_thread,
        "providerTurnId": request["providerTurnId"].as_str().unwrap_or_default(),
        "message": sent,
    });
    if let Some(selection) = request.get("modelSelection") {
        input["modelSelection"] = selection.clone();
    }
    input
}

/// Why a steer the session failed with `error` did not land, from the turn as it is `now`: one
/// that completed meanwhile could not take it.
pub fn steer_failure(now: Option<&Target>, error: String) -> SteerFailed {
    if now.is_some_and(Target::completed) {
        SteerFailed::TurnCompleted
    } else {
        SteerFailed::Other(error)
    }
}

/// A stored runtime request as the effect that answers it reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub status: String,
    /// `responseCapability.type`.
    pub capability: Option<String>,
    /// `responseCapability.providerSessionId`.
    pub session_id: Option<String>,
}

/// Whether the answer goes to `session_id`: the command resolved the request, which that session
/// asked live. `Err` says why not.
pub fn answerable(
    asked: Option<&Asked>,
    session_id: &str,
    request_id: &str,
    thread_id: &str,
) -> Result<(), String> {
    let ready = asked.is_some_and(|asked| {
        asked.status == "resolved"
            && asked.capability.as_deref() == Some("live")
            && asked.session_id.as_deref() == Some(session_id)
    });
    if ready {
        Ok(())
    } else {
        Err(format!(
            "Runtime request {request_id} on thread {thread_id} is not ready for response execution."
        ))
    }
}

/// What the session is sent for an answer (`respondToRuntimeRequest`).
pub fn answer_input(request_id: &str, request: &Value) -> Value {
    let mut input = json!({ "requestId": request_id });
    for key in ["decision", "answers"] {
        if let Some(value) = request.get(key) {
            input[key] = value.clone();
        }
    }
    input
}

/// What the session is sent for an interrupt (`interruptTurn`): `restart_runtime` asks for a
/// runtime restart, and an interrupt of one run (`run_scoped`) needs its turn still active.
pub fn interrupt_input(
    provider_thread: &Map<String, Value>,
    provider_turn_id: &str,
    restart_runtime: bool,
    run_scoped: bool,
) -> Value {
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
    input
}

/// Interrupt failures that mean the turn already stopped (`isNonRetryableProviderTurnControlFailure`).
pub fn already_stopped(error: &str) -> bool {
    let error = error.to_lowercase();
    error.contains("is not active")
        || error.contains("hard teardown is already in progress")
        || error.contains("treating as already interrupted")
        || error.contains("treating as already stopped")
}
