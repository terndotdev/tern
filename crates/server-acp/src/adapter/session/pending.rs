//! What the next slice of 18k fills in: projecting the agent's updates and tool calls, and
//! answering its permission requests and questions. Until then the session is not
//! reachable from the server, and these stand in for them.

use serde_json::Value;
use tern_server_provider::AdapterError;

use super::{Session, State};
use crate::adapter::tool_item::ProjectedToolStatus;
use crate::model::AcpToolCallState;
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

    /// `emitTool` (lands with tools and plans).
    pub(crate) fn emit_tool(
        &self,
        state: &mut State,
        incoming: AcpToolCallState,
        projected: Option<ProjectedToolStatus>,
    ) {
        let _ = (state, incoming, projected);
    }

    /// `markSessionCompacted` (lands with tools and plans).
    pub(crate) fn mark_session_compacted(
        &self,
        state: &mut State,
        session_id: &str,
        compaction_id: Option<&str>,
    ) {
        let _ = (state, session_id, compaction_id);
    }

    /// `respondToRuntimeRequest` (lands with runtime requests).
    pub(crate) async fn respond(&self, input: Value) -> Result<Value, AdapterError> {
        let _ = input;
        Err(AdapterError::Unavailable(
            "runtime requests land in the next slice".into(),
        ))
    }

    /// `cancelPendingRuntimeRequests` (lands with runtime requests).
    pub(crate) fn cancel_pending_runtime_requests(&self, state: &mut State) {
        let _ = state;
    }
}
