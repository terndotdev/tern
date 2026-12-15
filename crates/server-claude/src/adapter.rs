//! Claude's adapter, ported from `makeClaudeAdapterV2` in upstream's
//! `orchestration-v2/Adapters/ClaudeAdapterV2.ts`.
//!
//! [`ClaudeAdapter`] takes the `claudeAgent` row of the server's registry and runs every Claude
//! instance. A leftover `config.adapter` setting, which once kept an instance on the bridge's
//! adapter, is ignored.
//!
//! - `host`: what the server lends the adapter.
//! - `instance`: an instance's settings and the environment Claude Code runs with.
//! - `capabilities`: what a session can do.
//! - `attachments`: the images, PDFs and app notes a prompt carries, within the session's budget.
//! - `skills`: a skill named in a prompt, as Claude runs it.
//! - `goals`: a thread's `/goal`, as Claude reports it.
//! - `result`: how a turn's `result` ends it, and the failure it reports.
//! - `shared`: what the adapter keeps for an instance across its sessions.
//! - `rewind`: where a rollback resumes Claude's session and where a fork copies it up to.
//! - `session`: one session and its operations.

pub mod approval;
mod attachments;
mod capabilities;
mod goals;
mod host;
pub mod instance;
pub mod result;
mod rewind;
mod session;
mod shared;
mod skills;
mod timer;
pub mod tool;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;
use tern_server_provider::adapter::{Answer, Opened, ProviderAdapter, SessionRuntime};
use tern_server_provider::selection_transition::turn_scoped_selection_transition;
use tern_server_provider::{AdapterError, EventSink};

pub use capabilities::claude_provider_capabilities;
pub use host::ClaudeHost;
use instance::Instance;
use shared::Shared;

/// What names the adapter in logs.
pub const NAME: &str = "claude";

/// Claude's adapter.
pub struct ClaudeAdapter {
    host: Arc<dyn ClaudeHost>,
    sink: EventSink,
    /// What each instance keeps across its sessions, by instance id.
    shared: Mutex<HashMap<String, Arc<Shared>>>,
}

impl ClaudeAdapter {
    /// The adapter, which runs Claude's instances and sends their sessions' events to `sink`.
    pub fn new(host: Arc<dyn ClaudeHost>, sink: EventSink) -> Arc<Self> {
        Arc::new(Self {
            host,
            sink,
            shared: Mutex::default(),
        })
    }

    /// The instance as the adapter runs it, or why it cannot: the settings do not list it as a
    /// Claude instance.
    fn resolve(&self, instance_id: &str) -> Result<Instance, AdapterError> {
        self.host
            .instance(instance_id)
            .and_then(|entry| instance::resolve(instance_id, &entry, &self.host.environment()))
            .ok_or_else(|| {
                AdapterError::Unavailable(format!(
                    "The settings do not list {instance_id} as a Claude instance. Choose another provider for this thread."
                ))
            })
    }

    fn shared(&self, instance_id: &str) -> Arc<Shared> {
        self.shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(instance_id.to_owned())
            .or_default()
            .clone()
    }
}

impl ProviderAdapter for ClaudeAdapter {
    fn name(&self) -> &'static str {
        NAME
    }

    fn capabilities(&self, instance_id: &str) -> Answer {
        let resolved = self
            .resolve(instance_id)
            .map(|_| claude_provider_capabilities());
        Box::pin(async { resolved })
    }

    fn plan_selection_transition(&self, instance_id: &str, _: Value) -> Answer {
        let resolved = self
            .resolve(instance_id)
            .map(|_| turn_scoped_selection_transition());
        Box::pin(async { resolved })
    }

    fn open_session(&self, instance_id: &str, mut input: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let instance = match self.resolve(instance_id) {
            Ok(instance) => instance,
            Err(error) => return Box::pin(async { Err(error) }),
        };
        // The thread's MCP session gives the user's servers and skill switches; its endpoint is
        // read from the server's sessions at each turn.
        let mcp_tools = input
            .as_object_mut()
            .and_then(|fields| fields.shift_remove("mcpSession"))
            .map(|session| session::McpTools::from_session(&session))
            .unwrap_or_default();
        let session = session::Session::new(
            Arc::new(instance),
            input,
            self.host.clone(),
            self.shared(instance_id),
            self.sink.clone(),
            mcp_tools,
        );
        Box::pin(async move {
            session
                .host
                .reload_model_catalog(&session.instance().instance_id)
                .await;
            // A new session has no turn and no query, so its next turn launches Claude Code
            // (`providerSession`'s getter).
            let mut provider_session = session.provider_session.clone();
            provider_session.insert("startupPhase".into(), serde_json::json!("launch"));
            let opened = Opened {
                provider_session: tern_server_provider::schema::provider_session(&provider_session),
                can_resume_after_restart: true,
                background_tasks_end_with_process: true,
            };
            let runtime: Arc<dyn SessionRuntime> =
                Arc::new(session::ClaudeSessionRuntime { session, opened });
            Ok(runtime)
        })
    }
}
