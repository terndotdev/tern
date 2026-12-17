//! The answers to what the agent asked: the user's (`respondToRuntimeRequest`), the
//! cancellations a Stop sends (`cancelPendingRuntimeRequests`), and whether an answer reached
//! the agent's input (`nativeResponseAcknowledgements`).

use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_server_acp_core::errors::{self, Failure};
use tern_server_acp_core::rpc::AcpError;
use tokio::sync::watch;

use super::state::{PendingAnswer, PendingRequest, State};
use super::{Session, now};

/// How long an answer may take to reach the agent's input.
const ACKNOWLEDGEMENT_WAIT: Duration = Duration::from_secs(2);

impl Session {
    /// Registers that the answer to `transport_request_id` is on its way to the agent.
    pub(crate) fn register_acknowledgement(
        &self,
        state: &mut State,
        generation: u64,
        transport_request_id: &str,
    ) -> watch::Receiver<Option<Result<(), AcpError>>> {
        let (sender, receiver) = watch::channel(None);
        state
            .acknowledgements
            .insert(transport_request_id.to_owned(), (generation, sender));
        receiver
    }

    /// `onOutgoingResponse` and `onOutgoingResponseFailure`.
    pub(crate) fn acknowledge(
        &self,
        generation: u64,
        request_id: &str,
        written: Result<(), AcpError>,
    ) {
        let mut state = self.lock();
        if state
            .acknowledgements
            .get(request_id)
            .is_none_or(|(known, _)| *known != generation)
        {
            return;
        }
        if let Some((_, sender)) = state.acknowledgements.remove(request_id) {
            sender.send_replace(Some(written));
        }
    }

    pub(crate) fn emit_runtime_request(&self, thread_id: &str, request: &Map<String, Value>) {
        self.emit(tern_server_provider::ProviderEvent::RuntimeRequestUpdated {
            driver: self.driver.into(),
            thread_id: Some(thread_id.to_owned()),
            runtime_request: request.clone(),
        });
    }

    /// `cancelPendingRuntimeRequests`: every open request is answered as cancelled and shown so.
    pub(crate) fn cancel_pending_runtime_requests(&self, state: &mut State) {
        let requests: Vec<PendingRequest> =
            state.pending_requests.drain().map(|(_, r)| r).collect();
        if requests.is_empty() {
            return;
        }
        let now = now();
        for mut request in requests {
            let cancelled = match request.answer.take() {
                Some(PendingAnswer::Approval(answer)) => answer.send("cancel".into()).is_ok(),
                Some(PendingAnswer::UserInput(answer)) => answer.send(None).is_ok(),
                None => false,
            };
            if !cancelled {
                continue;
            }
            let thread_id = request.node["threadId"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let mut runtime_request = request.runtime_request;
            runtime_request.insert("status".into(), json!("cancelled"));
            runtime_request.insert("resolvedAt".into(), json!(now));
            self.emit_runtime_request(&thread_id, &runtime_request);
            let mut node = request.node;
            node.insert("status".into(), json!("cancelled"));
            node.insert("completedAt".into(), json!(now));
            self.emit_node(&node);
            let mut item = request.turn_item;
            item.insert("status".into(), json!("cancelled"));
            item.insert("completedAt".into(), json!(now));
            item.insert("updatedAt".into(), json!(now));
            self.emit_turn_item(&item);
        }
    }

    /// `respondToRuntimeRequest`.
    pub(crate) async fn respond(
        &self,
        input: Value,
    ) -> Result<Value, tern_server_provider::AdapterError> {
        let request_id = input["requestId"].as_str().unwrap_or_default().to_owned();
        let outcome = async {
            let _permit = self.transition.lock().await;
            let mut acknowledged = {
                let mut state = self.lock();
                let generation = state.generation;
                let Some(pending) = state
                    .pending_requests
                    .get_mut(&request_id)
                    .filter(|pending| pending.generation == generation)
                else {
                    return Err(Failure::from(errors::protocol(
                        self.driver,
                        format!("No pending ACP runtime request {request_id}"),
                    )));
                };
                let settled = match pending.answer.take() {
                    Some(PendingAnswer::UserInput(answer)) => {
                        let answers = input.get("answers").filter(|a| !a.is_null()).cloned();
                        answer.send(answers).is_ok()
                    }
                    Some(PendingAnswer::Approval(answer)) => {
                        let Some(decision) = input["decision"].as_str() else {
                            pending.answer = Some(PendingAnswer::Approval(answer));
                            return Err(errors::protocol(
                                self.driver,
                                format!("ACP approval request {request_id} requires a decision"),
                            )
                            .into());
                        };
                        answer.send(decision.to_owned()).is_ok()
                    }
                    None => false,
                };
                if !settled {
                    return Err(errors::protocol(
                        self.driver,
                        format!("ACP runtime request {request_id} was already resolved"),
                    )
                    .into());
                }
                let transport_id = pending.transport_request_id.clone();
                state
                    .acknowledgements
                    .get(&transport_id)
                    .map(|(_, sender)| sender.subscribe())
            };
            let Some(acknowledged) = acknowledged.as_mut() else {
                return Ok(());
            };
            let written =
                tokio::time::timeout(ACKNOWLEDGEMENT_WAIT, acknowledged.wait_for(Option::is_some))
                    .await;
            match written {
                Ok(Ok(result)) => match result.clone() {
                    Some(Err(error)) => Err(error.into()),
                    _ => Ok(()),
                },
                Ok(Err(_)) => Err(AcpError::transport(
                    "The ACP session closed before its admitted response reached the transport",
                )
                .into()),
                Err(_) => Err(AcpError::transport(
                    "Timed out waiting for an admitted ACP response to reach the transport queue",
                )
                .into()),
            }
        }
        .await;
        match outcome {
            Ok(()) => Ok(Value::Null),
            Err(cause) => Err(
                errors::runtime_request_response(self.driver, &request_id, &cause)
                    .into_adapter_error(),
            ),
        }
    }
}
