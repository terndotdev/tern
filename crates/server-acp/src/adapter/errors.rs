//! The errors the ACP adapter fails with: upstream's tagged errors
//! ([`tern_server_provider::adapter_error`]), or the agent's own.

use serde_json::{Value, json};
use tern_server_provider::adapter_error::Cause;
pub(crate) use tern_server_provider::adapter_error::{
    Tagged, compaction_unsupported, ensure_thread, fork_thread, interrupt, interrupt_timeout,
    open_session, protocol, protocol_with, read_snapshot, resume_thread, rollback_thread,
    runtime_request_response, steer_run, steer_unsupported, turn_start,
};

use crate::rpc::AcpError;

/// An error the adapter raised: a tagged error of upstream's, or the agent's.
#[derive(Debug, Clone)]
pub(crate) enum Failure {
    Acp(AcpError),
    Tagged(Box<Tagged>),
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

impl Cause for Failure {
    fn encode(&self) -> Value {
        Failure::encode(self)
    }

    fn live(&self) -> Value {
        Failure::live(self)
    }

    fn refused_with_session_intact(&self) -> bool {
        Failure::refused_with_session_intact(self)
    }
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

#[cfg(test)]
mod tests {
    use tern_server_provider::AdapterError;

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
}
