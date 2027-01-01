//! What one runtime generation calls back (`makeRuntimeInput`'s handlers). A runtime that was
//! replaced still holds its handler; every callback checks its generation first
//! (`runRuntimeCallbackAtGeneration`). What the flavor's `makeRuntime` wraps around the
//! runtime's updates and reads runs here, under the runtime's own lock.

use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use serde_json::Value;
use tern_server_acp_core::flavor::RuntimeUpdates;
use tern_server_acp_core::model::unread_tool_call_update;
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::ClientHandler;

use super::Session;

pub(crate) struct Handler {
    pub session: Weak<Session>,
    pub generation: u64,
    /// What the flavor wraps around this runtime's updates and reads.
    pub updates: Option<Arc<dyn RuntimeUpdates>>,
    /// The flavor's `updates` semaphore: a served read takes turns with the agent's updates.
    pub update_permit: Arc<tokio::sync::Mutex<()>>,
}

impl Handler {
    fn current(&self) -> Option<Arc<Session>> {
        let session = self.session.upgrade()?;
        let current = session.lock().generation == self.generation;
        current.then_some(session)
    }

    /// The adapter's `handleSessionUpdate` handler: the update projected when its runtime is
    /// current, staged when it is the candidate's.
    fn project(session: &Session, generation: u64, notification: Value) {
        let mut state = session.lock();
        if state.generation == generation {
            session.project_session_update(&mut state, &notification);
        } else if let Some(candidate) = state
            .candidate
            .as_mut()
            .filter(|candidate| candidate.generation == generation)
        {
            // A replacement's updates wait until it is committed.
            candidate.staged.push(notification);
        }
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
        // `onIncomingRequest`: while a request is open, silence is not the agent's.
        if let Some(session) = &session {
            let mut state = session.lock();
            if state.generation == generation {
                state.open_agent_requests.insert(request_id.clone());
                session.note_answer(&mut state);
            }
        }
        let updates = self.updates.clone();
        let permit = self.update_permit.clone();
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
                    let path = params["path"].as_str().unwrap_or_default().to_owned();
                    let read = session.flavor.read_text_file(params, cwd).await;
                    if let Some(updates) = updates {
                        let _permit = permit.lock().await;
                        if let Some(update) = updates.read_attempted(&path, read.is_ok()) {
                            let _reads = session.read_update(&update).await;
                            Self::project(&session, generation, update);
                        }
                    }
                    read
                }
                _ => Err(AcpError::method_not_found(&method)),
            }
        })
    }

    fn session_update(&self, notification: Value) -> BoxFuture<'static, ()> {
        let Some(session) = self.session.upgrade() else {
            return Box::pin(async {});
        };
        let updates = self.updates.clone();
        let reads = session.flavor.reads_subagent_transcripts();
        if updates.is_none() && !reads {
            Self::project(&session, self.generation, notification);
            return Box::pin(async {});
        }
        let (generation, permit) = (self.generation, self.update_permit.clone());
        Box::pin(async move {
            let _permit = permit.lock().await;
            let update = match &updates {
                Some(updates) => updates.update(notification),
                None => Some(notification),
            };
            if let Some(update) = update {
                // What the update reads, a subagent's last transcript or the file an edit
                // changes, is read before the lock is taken: it is blocking disk work.
                let _reads = session.read_update(&update).await;
                Self::project(&session, generation, update);
            }
        })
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
        let Some(session) = self.session.upgrade() else {
            return Box::pin(async {});
        };
        let generation = self.generation;
        Box::pin(async move {
            // What the failed turn's end reads, its subagents' transcripts and the model it
            // ran, is read off the lock.
            let _reads = session.read_turn_end().await;
            let mut state = session.lock();
            if state.generation == generation {
                state.runtime_restart_required = true;
                // Their answers can no longer go out, so nothing else would close them.
                state.open_agent_requests.clear();
                session.runtime_terminated(&mut state);
                session.report_runtime_gone(&mut state);
            } else if let Some(candidate) = state
                .candidate
                .as_mut()
                .filter(|candidate| candidate.generation == generation)
            {
                // `handleCandidateTermination`: a replacement that ends before it is committed
                // fails its replacement.
                candidate.terminated.get_or_insert(error);
            }
        })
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
