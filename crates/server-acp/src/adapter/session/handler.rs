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
        // `onIncomingRequest`: an open request pauses the prompt's inactivity watchdog.
        if let Some(session) = &session
            && session.flavor.prompt_inactivity_timeout().is_some()
        {
            let mut state = session.lock();
            if state.generation == generation {
                state.open_agent_requests.insert(request_id.clone());
            }
        }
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
                "fs/read_text_file" if session.flavor.reads_text_files() => {
                    let cwd = session.policy_cwd();
                    session.flavor.read_text_file(params, cwd).await
                }
                _ => Err(AcpError::method_not_found(&method)),
            }
        })
    }

    fn session_update(&self, notification: Value) -> BoxFuture<'static, ()> {
        if let Some(session) = self.session.upgrade() {
            let mut state = session.lock();
            if state.generation == self.generation {
                session.project_session_update(&mut state, &notification);
            } else if let Some(candidate) = state
                .candidate
                .as_mut()
                .filter(|candidate| candidate.generation == self.generation)
            {
                // A replacement's updates wait until it is committed.
                candidate.staged.push(notification);
            }
        }
        Box::pin(async {})
    }

    fn responded(&self, request_id: String, written: Result<(), AcpError>) {
        if let Some(session) = self.session.upgrade() {
            // `closeAgentRequest`: an answered request is progress.
            let mut state = session.lock();
            if state.generation == self.generation && state.open_agent_requests.remove(&request_id)
            {
                session.note_prompt_progress(&mut state, None);
            }
            drop(state);
            session.acknowledge(self.generation, &request_id, written);
        }
    }

    fn terminated(&self, error: AcpError) -> BoxFuture<'static, ()> {
        // `handleRuntimeTerminationAtGeneration`: an open prompt fails with its transport; a
        // turn held open after its prompt ended has no prompt to fail it.
        if let Some(session) = self.session.upgrade() {
            let mut state = session.lock();
            if state.generation == self.generation {
                state.runtime_restart_required = true;
                session.runtime_terminated(&mut state);
                session.report_runtime_gone(&mut state);
            } else if let Some(candidate) = state
                .candidate
                .as_mut()
                .filter(|candidate| candidate.generation == self.generation)
            {
                // `handleCandidateTermination`: a replacement that ends before it is committed
                // fails its replacement.
                candidate.terminated.get_or_insert(error);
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
