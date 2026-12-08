//! What one runtime generation calls back (`makeRuntimeInput`'s handlers). A runtime that was
//! replaced still holds its handler; every callback checks its generation first
//! (`runRuntimeCallbackAtGeneration`).

use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use serde_json::Value;

use super::Session;
use crate::model::unread_tool_call_update;
use crate::rpc::AcpError;
use crate::runtime::ClientHandler;

pub(crate) struct Handler {
    pub session: Weak<Session>,
    pub generation: u64,
}

impl Handler {
    fn current(&self) -> Option<Arc<Session>> {
        let session = self.session.upgrade()?;
        let current = session.lock().generation == self.generation;
        current.then_some(session)
    }
}

impl ClientHandler for Handler {
    fn request(
        &self,
        request_id: String,
        method: String,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, AcpError>> {
        let session = self.session.upgrade();
        let generation = self.generation;
        Box::pin(async move {
            let Some(session) = session else {
                return std::future::pending().await;
            };
            match method.as_str() {
                "session/request_permission" => {
                    session
                        .permission_request(generation, request_id, params)
                        .await
                }
                "elicitation/create" => session.elicitation(generation, request_id, params).await,
                _ => Err(AcpError::method_not_found(&method)),
            }
        })
    }

    fn session_update(&self, notification: Value) -> BoxFuture<'static, ()> {
        if let Some(session) = self.current() {
            let mut state = session.lock();
            if state.generation == self.generation {
                session.project_session_update(&mut state, &notification);
            }
        }
        Box::pin(async {})
    }

    fn responded(&self, request_id: String, written: Result<(), AcpError>) {
        if let Some(session) = self.session.upgrade() {
            session.acknowledge(self.generation, &request_id, written);
        }
    }

    fn terminated(&self, _error: AcpError) -> BoxFuture<'static, ()> {
        // `handleRuntimeTerminationAtGeneration`: the open prompt fails with its transport, so
        // the generic flavor only marks the agent gone.
        if let Some(session) = self.current() {
            let mut state = session.lock();
            if state.generation == self.generation {
                state.runtime_restart_required = true;
                session.report_runtime_gone(&mut state);
            }
        }
        Box::pin(async {})
    }

    fn undecodable(&self, method: &str, payload: &Value) {
        let Some(unread) = unread_tool_call_update(method, payload) else {
            return;
        };
        let Some(session) = self.current() else {
            return;
        };
        let mut state = session.lock();
        let from_root = unread.session_id.is_none()
            || unread.session_id.as_deref() == state.active_session_id.as_deref();
        let tracked: Vec<String> = if from_root {
            state
                .active_turn
                .as_ref()
                .map(|turn| turn.tools.keys().cloned().collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        state
            .unread_tool_calls
            .add(&unread, tracked.iter().map(String::as_str));
    }
}
