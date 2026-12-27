//! upstream's tagged adapter errors as the bridge sends them: an `RpcError` whose message is the
//! error's `message` and whose data is the error encoded with its schema (`{_tag, ...fields,
//! cause}`), the cause encoded the same way (`toRpcError` and `encodeAdapterError` in
//! `bridge/src/main.ts`). Every Rust adapter fails with these.

use serde_json::{Map, Value, json};
use tern_server_bridge::RpcError;

use crate::AdapterError;
use crate::error::{PREVIOUS_TURN_ACTIVE, RunningTurn};
use crate::failure::{ProviderFailureInput, make_provider_failure};

/// What an adapter error can be caused by: another tagged error, or an adapter's own.
pub trait Cause {
    /// The error as its schema encodes it, the form a cause takes.
    fn encode(&self) -> Value;

    /// The error as `makeProviderFailure` reads upstream's live one: its schema's fields with its
    /// `message`, down its causes. The wire form has no `message`, which the curated failure
    /// text of an error such as `ProviderCompactionUnsupportedError` comes from.
    fn live(&self) -> Value;

    /// `refusedWithSessionIntact`: the provider refused the turn before any prompt, leaving the
    /// session as it was.
    fn refused_with_session_intact(&self) -> bool {
        false
    }
}

impl Cause for Tagged {
    fn encode(&self) -> Value {
        Tagged::encode(self)
    }

    fn live(&self) -> Value {
        Tagged::live(self)
    }

    fn refused_with_session_intact(&self) -> bool {
        self.tag == "ProviderCompactionUnsupportedError"
    }
}

/// One of upstream's tagged errors.
#[derive(Debug, Clone)]
pub struct Tagged {
    pub tag: &'static str,
    pub message: String,
    /// The schema's fields but `cause`, in its order.
    pub fields: Map<String, Value>,
    pub cause: Option<Value>,
    /// The cause as [`Cause::live`] reads it, when it came from a failure of the adapter's.
    pub live_cause: Option<Value>,
}

impl Tagged {
    pub fn new(tag: &'static str, message: String, fields: Value, cause: Option<Value>) -> Self {
        Self {
            tag,
            message,
            fields: match fields {
                Value::Object(fields) => fields,
                _ => Map::new(),
            },
            cause,
            live_cause: None,
        }
    }

    /// The error with `cause` as its cause.
    fn caused_by(mut self, cause: &dyn Cause) -> Self {
        self.cause = Some(cause.encode());
        self.live_cause = Some(cause.live());
        self
    }

    /// [`Cause::live`] of a tagged error.
    pub fn live(&self) -> Value {
        let mut live = self.encode();
        live["message"] = json!(self.message);
        if let Some(cause) = &self.live_cause {
            live["cause"] = cause.clone();
        }
        live
    }

    pub fn encode(&self) -> Value {
        let mut out = Map::new();
        out.insert("_tag".into(), json!(self.tag));
        out.extend(self.fields.clone());
        if let Some(cause) = &self.cause {
            out.insert("cause".into(), cause.clone());
        }
        Value::Object(out)
    }

    /// The error as an operation's failure.
    pub fn into_adapter_error(self) -> AdapterError {
        let mut failure = RpcError::new(RpcError::FAILED, self.message.clone());
        failure.data = Some(self.encode());
        AdapterError::Failed(failure)
    }

    /// The error of an operation that starts a turn, with the `providerFailure` the bridge adds.
    pub fn into_turn_start_error(self) -> AdapterError {
        let encoded = self.encode();
        let live = self.live();
        let provider_failure = make_provider_failure(&ProviderFailureInput {
            cause: Some(&live),
            class: Some("provider_error"),
            ..ProviderFailureInput::default()
        });
        let mut data = encoded;
        data["providerFailure"] = provider_failure;
        let mut failure = RpcError::new(RpcError::FAILED, self.message);
        failure.data = Some(data);
        AdapterError::Failed(failure)
    }
}

/// `ProviderAdapterProtocolError`.
pub fn protocol(driver: &str, detail: impl Into<String>) -> Tagged {
    protocol_with(driver, detail, None, None)
}

/// `ProviderAdapterProtocolError` with a reason or a cause.
pub fn protocol_with(
    driver: &str,
    detail: impl Into<String>,
    reason: Option<&str>,
    cause: Option<Value>,
) -> Tagged {
    let detail = detail.into();
    let mut fields = json!({ "driver": driver, "detail": detail });
    if let Some(reason) = reason {
        fields["reason"] = json!(reason);
    }
    Tagged::new(
        "ProviderAdapterProtocolError",
        format!("{driver} provider protocol error: {detail}."),
        fields,
        cause,
    )
}

/// `ProviderAdapterProtocolError` of a turn that cannot start while `active` runs. The error names
/// that turn, as upstream's does not, so the server can end one whose run is already over
/// ([`AdapterError::running_turn`]).
pub fn previous_turn_active(driver: &str, detail: String, active: &RunningTurn) -> Tagged {
    let mut error = protocol_with(driver, detail, Some(PREVIOUS_TURN_ACTIVE), None);
    error.fields.insert("activeTurn".into(), json!(active));
    error
}

/// `ProviderCompactionUnsupportedError`.
pub fn compaction_unsupported(driver: &str, provider_thread_id: &str) -> Tagged {
    Tagged::new(
        "ProviderCompactionUnsupportedError",
        "This provider does not support /compact. Start a new thread to continue with a fresh context."
            .to_owned(),
        json!({ "driver": driver, "providerThreadId": provider_thread_id }),
        None,
    )
}

/// `ProviderAdapterOpenSessionError`, with `requiresSignIn` when the flavor says the user's
/// sign-in would fix it.
pub fn open_session(
    driver: &str,
    provider_session_id: &str,
    requires_sign_in: bool,
    cause: &dyn Cause,
) -> Tagged {
    let mut fields = json!({ "driver": driver, "providerSessionId": provider_session_id });
    if requires_sign_in {
        fields["requiresSignIn"] = json!(true);
    }
    Tagged::new(
        "ProviderAdapterOpenSessionError",
        format!("Failed to open {driver} provider session {provider_session_id}."),
        fields,
        None,
    )
    .caused_by(cause)
}

/// `ProviderAdapterEnsureThreadError`.
pub fn ensure_thread(driver: &str, thread_id: &str, cause: &dyn Cause) -> Tagged {
    Tagged::new(
        "ProviderAdapterEnsureThreadError",
        format!("Failed to ensure {driver} provider thread for app thread {thread_id}."),
        json!({ "driver": driver, "threadId": thread_id }),
        None,
    )
    .caused_by(cause)
}

/// `ProviderAdapterResumeThreadError`.
pub fn resume_thread(
    driver: &str,
    provider_session_id: &str,
    provider_thread_id: &str,
    cause: &dyn Cause,
) -> Tagged {
    Tagged::new(
        "ProviderAdapterResumeThreadError",
        format!("Failed to resume {driver} provider thread {provider_thread_id}."),
        json!({
            "driver": driver,
            "providerSessionId": provider_session_id,
            "providerThreadId": provider_thread_id,
        }),
        None,
    )
    .caused_by(cause)
}

/// `ProviderAdapterReadThreadSnapshotError`.
pub fn read_snapshot(driver: &str, provider_thread_id: &str, cause: &dyn Cause) -> Tagged {
    Tagged::new(
        "ProviderAdapterReadThreadSnapshotError",
        format!("Failed to read {driver} provider thread snapshot {provider_thread_id}."),
        json!({ "driver": driver, "providerThreadId": provider_thread_id }),
        None,
    )
    .caused_by(cause)
}

/// `ProviderAdapterRollbackThreadError`.
pub fn rollback_thread(driver: &str, provider_thread_id: &str, cause: &dyn Cause) -> Tagged {
    Tagged::new(
        "ProviderAdapterRollbackThreadError",
        format!("Failed to roll back {driver} provider thread {provider_thread_id}."),
        json!({ "driver": driver, "providerThreadId": provider_thread_id }),
        None,
    )
    .caused_by(cause)
}

/// `ProviderAdapterForkThreadError`.
pub fn fork_thread(driver: &str, provider_thread_id: &str, cause: &dyn Cause) -> Tagged {
    Tagged::new(
        "ProviderAdapterForkThreadError",
        format!("Failed to fork {driver} provider thread {provider_thread_id}."),
        json!({ "driver": driver, "providerThreadId": provider_thread_id }),
        None,
    )
    .caused_by(cause)
}

/// `ProviderAdapterTurnStartError`.
pub fn turn_start(
    driver: &str,
    thread_id: &str,
    provider_thread_id: &str,
    run_id: &str,
    cause: &dyn Cause,
) -> Tagged {
    let mut error = Tagged::new(
        "ProviderAdapterTurnStartError",
        format!("Failed to start run {run_id} on {driver} provider thread {provider_thread_id}."),
        json!({
            "driver": driver,
            "threadId": thread_id,
            "providerThreadId": provider_thread_id,
            "runId": run_id,
        }),
        None,
    )
    .caused_by(cause);
    if cause.refused_with_session_intact() {
        // `refusedBeforePrompt` follows `cause` in the schema.
        error.cause = None;
        error.fields.insert("cause".into(), cause.encode());
        error
            .fields
            .insert("refusedBeforePrompt".into(), json!(true));
    }
    error
}

/// `ProviderAdapterSteerRunUnsupportedError`.
pub fn steer_unsupported(driver: &str, provider_thread_id: &str) -> Tagged {
    Tagged::new(
        "ProviderAdapterSteerRunUnsupportedError",
        format!(
            "{driver} provider thread {provider_thread_id} does not support active-run steering."
        ),
        json!({ "driver": driver, "providerThreadId": provider_thread_id }),
        None,
    )
}

/// `ProviderAdapterSteerRunError`.
pub fn steer_run(
    driver: &str,
    provider_thread_id: &str,
    provider_turn_id: &str,
    cause: &dyn Cause,
) -> Tagged {
    Tagged::new(
        "ProviderAdapterSteerRunError",
        format!(
            "Failed to steer active run {provider_turn_id} on {driver} provider thread {provider_thread_id}."
        ),
        json!({
            "driver": driver,
            "providerThreadId": provider_thread_id,
            "providerTurnId": provider_turn_id,
        }),
        None,
    )
    .caused_by(cause)
}

/// `ProviderAdapterInterruptError`.
pub fn interrupt(
    driver: &str,
    provider_thread_id: &str,
    provider_turn_id: &str,
    cause: &dyn Cause,
) -> Tagged {
    Tagged::new(
        "ProviderAdapterInterruptError",
        format!("Failed to interrupt {driver} provider turn {provider_turn_id}."),
        json!({
            "driver": driver,
            "providerThreadId": provider_thread_id,
            "providerTurnId": provider_turn_id,
        }),
        None,
    )
    .caused_by(cause)
}

/// `ProviderAdapterInterruptTimeoutError`.
pub fn interrupt_timeout(
    driver: &str,
    provider_thread_id: &str,
    provider_turn_id: &str,
    timeout_ms: u64,
) -> Tagged {
    Tagged::new(
        "ProviderAdapterInterruptTimeoutError",
        format!(
            "The {driver} provider did not confirm stopping turn {provider_turn_id} within {timeout_ms} ms."
        ),
        json!({
            "driver": driver,
            "providerThreadId": provider_thread_id,
            "providerTurnId": provider_turn_id,
            "timeoutMs": timeout_ms,
        }),
        None,
    )
}

/// `ProviderAdapterSessionStoppedError`: no running session owns the thread.
pub fn session_stopped(driver: &str) -> Tagged {
    Tagged::new(
        crate::error::SESSION_STOPPED,
        format!("No running {driver} session owns this thread."),
        json!({ "driver": driver }),
        None,
    )
}

/// `ProviderMcpSignInError`: an MCP server's sign-in failed, saying what to do.
pub fn mcp_sign_in(server: &str, detail: String) -> Tagged {
    Tagged::new(
        crate::error::MCP_SIGN_IN,
        detail.clone(),
        json!({ "server": server, "detail": detail }),
        None,
    )
}

/// `ProviderAdapterRuntimeRequestResponseError`.
pub fn runtime_request_response(driver: &str, request_id: &str, cause: &dyn Cause) -> Tagged {
    Tagged::new(
        "ProviderAdapterRuntimeRequestResponseError",
        format!("Failed to respond to {driver} runtime request {request_id}."),
        json!({ "driver": driver, "requestId": request_id }),
        None,
    )
    .caused_by(cause)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_start_failure_shows_the_text_of_the_error_that_refused_it() {
        let refusal = compaction_unsupported("acpRegistry", "pt");
        let error = turn_start("acpRegistry", "t", "pt", "r", &refusal).into_turn_start_error();
        let AdapterError::Failed(failure) = error else {
            panic!("a failure")
        };
        let data = failure.data.unwrap();
        assert_eq!(data["refusedBeforePrompt"], true);
        assert_eq!(
            data["providerFailure"]["message"],
            "This provider does not support /compact. Start a new thread to continue with a fresh context."
        );
        // The wire form stays the schema's, with no `message`.
        assert!(data.get("message").is_none());
        assert!(data["cause"].get("message").is_none());
    }

    #[test]
    fn a_protocol_error_reads_as_upstreams() {
        let error = protocol("acpRegistry", "No pending ACP runtime request q");
        assert_eq!(
            error.message,
            "acpRegistry provider protocol error: No pending ACP runtime request q."
        );
        let keys: Vec<String> = error
            .encode()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(keys, ["_tag", "driver", "detail"]);
    }
}
