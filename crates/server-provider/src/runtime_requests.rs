//! The runtime request flow every Rust adapter shares: a question or approval the provider
//! asks waits here, under the id `allocate.runtimeRequest` gives it, until
//! `respondToRuntimeRequest` answers it or the session ends.
//!
//! The adapter reports the request (`runtime_request.updated` with its node and card, named by
//! [`crate::ids::runtime_request_node`] and [`crate::ids::runtime_request_item`]) and waits on
//! [`Pending`]; the server's answer reaches [`RuntimeRequests::respond`]. Upstream's adapters
//! each keep such a table; here it is written once.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_server_bridge::RpcError;
use tokio::sync::oneshot;

use crate::error::AdapterError;
use crate::ids;

/// `ProviderAdapterV2RuntimeRequestResponseInput`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    pub request_id: String,
    /// `ProviderApprovalDecision`, for an approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<String>,
    /// `ProviderUserInputAnswers`, for a question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<Value>,
}

/// A session's open requests.
pub struct RuntimeRequests {
    driver: String,
    open: Mutex<HashMap<String, oneshot::Sender<Response>>>,
}

/// A request's answer: `None` once it was cancelled, or its session ended unanswered.
pub type Pending = futures_util::future::Map<
    oneshot::Receiver<Response>,
    fn(Result<Response, oneshot::error::RecvError>) -> Option<Response>,
>;

impl RuntimeRequests {
    pub fn new(driver: impl Into<String>) -> Self {
        Self {
            driver: driver.into(),
            open: Mutex::default(),
        }
    }

    /// Opens a request the provider asked in its turn, by its own id when it has one. The
    /// request's id is what the adapter reports it under.
    pub fn open(
        &self,
        provider_turn_id: Option<&str>,
        native_request_id: Option<&str>,
    ) -> (String, Pending) {
        use futures_util::FutureExt;
        let id = ids::allocate_runtime_request(&self.driver, provider_turn_id, native_request_id);
        let (sender, receiver) = oneshot::channel();
        self.lock().insert(id.clone(), sender);
        (id, receiver.map(Result::ok as fn(_) -> _))
    }

    /// `respondToRuntimeRequest`: hands the answer to the request waiting for it. A request
    /// that is not open, or was answered already, fails as upstream's adapters fail it.
    pub fn respond(&self, input: Value) -> Result<(), AdapterError> {
        let response: Response = serde_json::from_value(input).map_err(|error| {
            AdapterError::Failed(RpcError::new(RpcError::INVALID_PARAMS, error.to_string()))
        })?;
        let Some(waiting) = self.lock().remove(&response.request_id) else {
            return Err(self.unknown(&response.request_id));
        };
        let id = response.request_id.clone();
        waiting.send(response).map_err(|_| self.unknown(&id))
    }

    /// Cancels one open request; whether it was open.
    pub fn cancel(&self, request_id: &str) -> bool {
        self.lock().remove(request_id).is_some()
    }

    /// Cancels every open request, as a session that ends does; the ids it cancelled.
    pub fn cancel_all(&self) -> Vec<String> {
        self.lock().drain().map(|(id, _)| id).collect()
    }

    /// Whether the request is still waiting for its answer.
    pub fn is_open(&self, request_id: &str) -> bool {
        self.lock().contains_key(request_id)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, oneshot::Sender<Response>>> {
        self.open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `ProviderAdapterRuntimeRequestResponseError`.
    fn unknown(&self, request_id: &str) -> AdapterError {
        let mut failure = RpcError::new(
            RpcError::FAILED,
            format!(
                "Failed to respond to {} runtime request {request_id}.",
                self.driver
            ),
        );
        failure.data = Some(json!({
            "_tag": "ProviderAdapterRuntimeRequestResponseError",
            "driver": self.driver,
            "requestId": request_id,
        }));
        AdapterError::Failed(failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_answer_reaches_the_request_once() {
        let requests = RuntimeRequests::new("codex");
        let (id, pending) = requests.open(Some("turn-1"), Some("7"));
        assert!(requests.is_open(&id));
        requests
            .respond(json!({ "requestId": id, "decision": "accept" }))
            .unwrap();
        let answer = pending.await.unwrap();
        assert_eq!(answer.decision, Some(json!("accept")));
        let again = requests
            .respond(json!({ "requestId": id, "decision": "accept" }))
            .unwrap_err();
        assert_eq!(
            again.tag(),
            Some("ProviderAdapterRuntimeRequestResponseError")
        );
    }

    #[tokio::test]
    async fn a_session_that_ends_cancels_what_is_open() {
        let requests = RuntimeRequests::new("codex");
        let (first, pending) = requests.open(None, None);
        let (second, _kept) = requests.open(None, Some("2"));
        assert!(requests.cancel(&second));
        assert_eq!(requests.cancel_all(), vec![first.clone()]);
        assert_eq!(pending.await, None);
        assert!(requests.respond(json!({ "requestId": first })).is_err());
    }
}
