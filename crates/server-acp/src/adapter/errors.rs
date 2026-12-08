//! The errors the adapter fails with, as the bridge sends upstream's: an `RpcError` whose message
//! is the error's `message` and whose data is the error encoded with its schema (`{_tag, ...fields,
//! cause}`), the cause encoded the same way (`toRpcError` and `encodeAdapterError` in
//! `bridge/src/main.ts`).

use serde_json::{Map, Value, json};
use tern_server_bridge::RpcError;
use tern_server_provider::AdapterError;
use tern_server_provider::failure::{ProviderFailureInput, make_provider_failure};

use crate::rpc::AcpError;

/// An error the adapter raised: a tagged error of upstream's, or the agent's.
#[derive(Debug, Clone)]
pub(crate) enum Failure {
    Acp(AcpError),
    Tagged(Box<Tagged>),
}

/// One of upstream's tagged errors.
#[derive(Debug, Clone)]
pub(crate) struct Tagged {
    pub tag: &'static str,
    pub message: String,
    /// The schema's fields but `cause`, in its order.
    pub fields: Map<String, Value>,
    pub cause: Option<Value>,
    /// The cause as [`Failure::live`] reads it, when it came from a failure of the adapter's.
    pub live_cause: Option<Value>,
}

impl From<AcpError> for Failure {
    fn from(error: AcpError) -> Self {
        Self::Acp(error)
    }
}

impl From<Tagged> for Failure {
    fn from(error: Tagged) -> Self {
        Self::Tagged(Box::new(error))
    }
}

impl Failure {
    /// The error as its schema encodes it, the form a cause takes.
    pub(crate) fn encode(&self) -> Value {
        match self {
            Self::Acp(error) => error.encode(),
            Self::Tagged(error) => error.encode(),
        }
    }

    /// The error as `makeProviderFailure` reads upstream's live one: its schema's fields with its
    /// `message`, down its causes. The wire form has no `message`, which the curated failure
    /// text of an error such as `ProviderCompactionUnsupportedError` comes from.
    pub(crate) fn live(&self) -> Value {
        match self {
            Self::Acp(error) => {
                let mut live = error.encode();
                live["message"] = json!(error.to_string());
                live
            }
            Self::Tagged(error) => error.live(),
        }
    }

    pub(crate) fn tag(&self) -> &str {
        match self {
            Self::Acp(error) => error.tag(),
            Self::Tagged(error) => error.tag,
        }
    }

    /// The agent's error, when it is one.
    pub(crate) fn acp(&self) -> Option<&AcpError> {
        match self {
            Self::Acp(error) => Some(error),
            Self::Tagged(_) => None,
        }
    }

    /// `refusedWithSessionIntact`: the agent refused the model, or `/compact`, before any prompt.
    pub(crate) fn refused_with_session_intact(&self) -> bool {
        matches!(
            self.tag(),
            "AcpModelSelectionError" | "ProviderCompactionUnsupportedError"
        )
    }
}

impl Tagged {
    fn new(tag: &'static str, message: String, fields: Value, cause: Option<Value>) -> Self {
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
    fn caused_by(mut self, cause: &Failure) -> Self {
        self.cause = Some(cause.encode());
        self.live_cause = Some(cause.live());
        self
    }

    /// [`Failure::live`] of a tagged error.
    fn live(&self) -> Value {
        let mut live = self.encode();
        live["message"] = json!(self.message);
        if let Some(cause) = &self.live_cause {
            live["cause"] = cause.clone();
        }
        live
    }

    pub(crate) fn encode(&self) -> Value {
        let mut out = Map::new();
        out.insert("_tag".into(), json!(self.tag));
        out.extend(self.fields.clone());
        if let Some(cause) = &self.cause {
            out.insert("cause".into(), cause.clone());
        }
        Value::Object(out)
    }

    /// The error as an operation's failure.
    pub(crate) fn into_adapter_error(self) -> AdapterError {
        let mut failure = RpcError::new(RpcError::FAILED, self.message.clone());
        failure.data = Some(self.encode());
        AdapterError::Failed(failure)
    }

    /// The error of an operation that starts a turn, with the `providerFailure` the bridge adds.
    pub(crate) fn into_turn_start_error(self) -> AdapterError {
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
pub(crate) fn protocol(driver: &str, detail: impl Into<String>) -> Tagged {
    protocol_with(driver, detail, None, None)
}

/// `ProviderAdapterProtocolError` with a reason or a cause.
pub(crate) fn protocol_with(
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

/// `AcpModelSelectionError`.
pub(crate) fn model_selection(model: &str, cause: Value) -> Tagged {
    Tagged::new(
        "AcpModelSelectionError",
        format!(
            "The agent did not accept the model \"{model}\". Choose another model for this provider, then retry."
        ),
        json!({ "model": model }),
        Some(cause),
    )
}

/// `ProviderCompactionUnsupportedError`.
pub(crate) fn compaction_unsupported(driver: &str, provider_thread_id: &str) -> Tagged {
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
pub(crate) fn open_session(
    driver: &str,
    provider_session_id: &str,
    requires_sign_in: bool,
    cause: &Failure,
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
pub(crate) fn ensure_thread(driver: &str, thread_id: &str, cause: &Failure) -> Tagged {
    Tagged::new(
        "ProviderAdapterEnsureThreadError",
        format!("Failed to ensure {driver} provider thread for app thread {thread_id}."),
        json!({ "driver": driver, "threadId": thread_id }),
        None,
    )
    .caused_by(cause)
}

/// `ProviderAdapterResumeThreadError`.
pub(crate) fn resume_thread(
    driver: &str,
    provider_session_id: &str,
    provider_thread_id: &str,
    cause: &Failure,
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
pub(crate) fn read_snapshot(driver: &str, provider_thread_id: &str, cause: &Failure) -> Tagged {
    Tagged::new(
        "ProviderAdapterReadThreadSnapshotError",
        format!("Failed to read {driver} provider thread snapshot {provider_thread_id}."),
        json!({ "driver": driver, "providerThreadId": provider_thread_id }),
        None,
    )
    .caused_by(cause)
}

/// `ProviderAdapterRollbackThreadError`.
pub(crate) fn rollback_thread(driver: &str, provider_thread_id: &str, cause: &Failure) -> Tagged {
    Tagged::new(
        "ProviderAdapterRollbackThreadError",
        format!("Failed to roll back {driver} provider thread {provider_thread_id}."),
        json!({ "driver": driver, "providerThreadId": provider_thread_id }),
        None,
    )
    .caused_by(cause)
}

/// `ProviderAdapterForkThreadError`.
pub(crate) fn fork_thread(driver: &str, provider_thread_id: &str, cause: &Failure) -> Tagged {
    Tagged::new(
        "ProviderAdapterForkThreadError",
        format!("Failed to fork {driver} provider thread {provider_thread_id}."),
        json!({ "driver": driver, "providerThreadId": provider_thread_id }),
        None,
    )
    .caused_by(cause)
}

/// `ProviderAdapterTurnStartError`.
pub(crate) fn turn_start(
    driver: &str,
    thread_id: &str,
    provider_thread_id: &str,
    run_id: &str,
    cause: &Failure,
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
pub(crate) fn steer_unsupported(driver: &str, provider_thread_id: &str) -> Tagged {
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
pub(crate) fn steer_run(
    driver: &str,
    provider_thread_id: &str,
    provider_turn_id: &str,
    cause: &Failure,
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
pub(crate) fn interrupt(
    driver: &str,
    provider_thread_id: &str,
    provider_turn_id: &str,
    cause: &Failure,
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
pub(crate) fn interrupt_timeout(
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

/// `ProviderAdapterRuntimeRequestResponseError`.
pub(crate) fn runtime_request_response(driver: &str, request_id: &str, cause: &Failure) -> Tagged {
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
    fn a_refused_turn_start_says_no_prompt_was_sent() {
        let refusal: Failure = model_selection("x", json!({ "_tag": "AcpRequestError" })).into();
        let error = turn_start("acpRegistry", "t", "pt", "r", &refusal).into_turn_start_error();
        let AdapterError::Failed(failure) = error else {
            panic!("a failure")
        };
        let data = failure.data.unwrap();
        assert_eq!(data["_tag"], "ProviderAdapterTurnStartError");
        assert_eq!(data["refusedBeforePrompt"], true);
        assert_eq!(data["cause"]["_tag"], "AcpModelSelectionError");
        assert!(data["providerFailure"].is_object());
        assert_eq!(
            failure.message,
            "Failed to start run r on acpRegistry provider thread pt."
        );
    }

    #[test]
    fn a_turn_start_failure_shows_the_text_of_the_error_that_refused_it() {
        let refusal: Failure = compaction_unsupported("acpRegistry", "pt").into();
        let error = turn_start("acpRegistry", "t", "pt", "r", &refusal).into_turn_start_error();
        let AdapterError::Failed(failure) = error else {
            panic!("a failure")
        };
        let data = failure.data.unwrap();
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
