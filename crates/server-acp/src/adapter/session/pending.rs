//! What the next slices of 18k fill in: projecting the agent's updates, answering its
//! permission requests and questions, and closing the session. Until then the session is not
//! reachable from the server, and these stand in for them.

use serde_json::Value;

use super::{Session, State};
use crate::rpc::AcpError;

impl Session {
    /// `projectAcpRuntimeSessionUpdateEffect` (lands with tools and plans).
    pub(crate) fn project_session_update(&self, state: &mut State, notification: &Value) {
        let _ = (state, notification);
    }

    /// The `session/request_permission` handler (lands with runtime requests).
    pub(crate) async fn permission_request(
        &self,
        generation: u64,
        transport_request_id: String,
        params: Value,
    ) -> Result<Value, AcpError> {
        let _ = (generation, transport_request_id, params);
        Err(AcpError::method_not_found("session/request_permission"))
    }

    /// The `elicitation/create` handler (lands with runtime requests).
    pub(crate) async fn elicitation(
        &self,
        generation: u64,
        transport_request_id: String,
        params: Value,
    ) -> Result<Value, AcpError> {
        let _ = (generation, transport_request_id, params);
        Err(AcpError::method_not_found("elicitation/create"))
    }

    /// `onOutgoingResponse` and `onOutgoingResponseFailure` (land with runtime requests).
    pub(crate) fn acknowledge(
        &self,
        generation: u64,
        request_id: &str,
        written: Result<(), AcpError>,
    ) {
        let _ = (generation, request_id, written);
    }

    /// The session's end (lands with the thread operations).
    pub(crate) async fn close(&self) {}
}
