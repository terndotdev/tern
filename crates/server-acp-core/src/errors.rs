//! The errors the ACP adapter fails with: upstream's tagged errors
//! ([`tern_server_provider::adapter_error`]), or the agent's own.

use serde_json::{Value, json};
use tern_server_provider::adapter_error::Cause;
pub use tern_server_provider::adapter_error::{
    Tagged, compaction_unsupported, ensure_thread, fork_thread, open_session, previous_turn_active,
    protocol, protocol_with, read_snapshot, resume_thread, rollback_thread,
    runtime_request_response, steer_run, steer_unsupported, turn_start,
};

use crate::rpc::AcpError;

/// An error the adapter raised: a tagged error of upstream's, or the agent's.
#[derive(Debug, Clone)]
pub enum Failure {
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
    pub fn encode(&self) -> Value {
        match self {
            Self::Acp(error) => error.encode(),
            Self::Tagged(error) => error.encode(),
        }
    }

    /// The error as `makeProviderFailure` reads upstream's live one: its schema's fields with its
    /// `message`, down its causes. The wire form has no `message`, which the curated failure
    /// text of an error such as `ProviderCompactionUnsupportedError` comes from.
    pub fn live(&self) -> Value {
        match self {
            Self::Acp(error) => {
                let mut live = error.encode();
                live["message"] = json!(error.to_string());
                live
            }
            Self::Tagged(error) => error.live(),
        }
    }

    /// What the agent said in the error answers down the failure's causes, with their data, for
    /// a flavor to read. An error of this client's own, such as a closed transport, says nothing.
    pub fn agent_text(&self) -> Option<String> {
        fn strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
            match value {
                Value::String(text) => out.push(text),
                Value::Array(items) => items.iter().for_each(|item| strings(item, out)),
                Value::Object(fields) => fields.values().for_each(|field| strings(field, out)),
                _ => {}
            }
        }
        let encoded = self.encode();
        let mut text = Vec::new();
        let mut next = Some(&encoded);
        while let Some(error) = next {
            if error["_tag"] == "AcpRequestError" {
                if error["code"] == 429 {
                    text.push("HTTP 429".to_owned());
                }
                text.extend(error["errorMessage"].as_str().map(str::to_owned));
                if let Some(data) = error.get("data") {
                    text.push(data.to_string());
                    // A body the agent quotes in a string reads as it is, not escaped.
                    let mut quoted = Vec::new();
                    strings(data, &mut quoted);
                    text.extend(quoted.into_iter().map(str::to_owned));
                }
            }
            next = error.get("cause");
        }
        (!text.is_empty()).then(|| text.join("\n"))
    }

    pub fn tag(&self) -> &str {
        match self {
            Self::Acp(error) => error.tag(),
            Self::Tagged(error) => error.tag,
        }
    }

    /// The agent's error, when it is one.
    pub fn acp(&self) -> Option<&AcpError> {
        match self {
            Self::Acp(error) => Some(error),
            Self::Tagged(_) => None,
        }
    }

    /// Whether the agent refused the turn's model.
    pub fn refuses_model(&self) -> bool {
        self.tag() == "AcpModelSelectionError"
    }

    /// `refusedWithSessionIntact`: the agent refused the model, or `/compact`, before any prompt.
    pub fn refused_with_session_intact(&self) -> bool {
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
pub fn model_selection(model: &str, cause: Value) -> Tagged {
    Tagged::new(
        "AcpModelSelectionError",
        format!(
            "The agent did not accept the model \"{model}\". Choose another model for this provider, then retry."
        ),
        json!({ "model": model }),
        Some(cause),
    )
}

/// [`model_selection`] from an agent that started before tern listed the model, and that tern
/// cannot start anew now. `busy` when that is only for the work it still has.
pub fn outdated_agent(model: &str, busy: bool, cause: Value) -> Tagged {
    let mut error = model_selection(model, cause);
    error.message = if busy {
        format!(
            "This agent was started before \"{model}\" was available, and it still has work or a question open. Send the message again once that is done, or open a new thread to use the model."
        )
    } else {
        format!(
            "This agent was started before \"{model}\" was available. Open a new thread to use it."
        )
    };
    error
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
