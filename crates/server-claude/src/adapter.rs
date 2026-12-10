//! Claude's adapter, ported from `makeClaudeAdapterV2` in upstream's
//! `orchestration-v2/Adapters/ClaudeAdapterV2.ts`.
//!
//! [`ClaudeAdapter`] takes the `claudeAgent` row of the server's registry. It runs every Claude
//! instance itself and hands any other instance, one whose settings keep it on the bridge's adapter
//! (`config.adapter: "bridge"`), and account commands to the adapter it wraps, the bridge's.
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
use tern_server_provider::EventSink;
use tern_server_provider::adapter::{Answer, Opened, ProviderAdapter, SessionRuntime};
use tern_server_provider::selection_transition::turn_scoped_selection_transition;

pub use capabilities::claude_provider_capabilities;
pub use host::ClaudeHost;
use instance::Instance;
use shared::Shared;

/// What names the adapter in logs.
pub const NAME: &str = "claude";

/// Claude's adapter.
pub struct ClaudeAdapter {
    host: Arc<dyn ClaudeHost>,
    bridge: Arc<dyn ProviderAdapter>,
    sink: EventSink,
    /// What each instance keeps across its sessions, by instance id.
    shared: Mutex<HashMap<String, Arc<Shared>>>,
}

impl ClaudeAdapter {
    /// The adapter, which runs Claude's instances, sends their sessions' events to `sink` and
    /// leaves the rest to `bridge`.
    pub fn new(
        host: Arc<dyn ClaudeHost>,
        bridge: Arc<dyn ProviderAdapter>,
        sink: EventSink,
    ) -> Arc<Self> {
        Arc::new(Self {
            host,
            bridge,
            sink,
            shared: Mutex::default(),
        })
    }

    /// The instance as the adapter runs it, or `None` when it is not Claude's.
    fn resolve(&self, instance_id: &str) -> Option<Instance> {
        let entry = self.host.instance(instance_id)?;
        instance::resolve(instance_id, &entry, &self.host.environment())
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
        if self.resolve(instance_id).is_none() {
            return self.bridge.capabilities(instance_id);
        }
        Box::pin(async { Ok(claude_provider_capabilities()) })
    }

    fn plan_selection_transition(&self, instance_id: &str, input: Value) -> Answer {
        if self.resolve(instance_id).is_none() {
            return self.bridge.plan_selection_transition(instance_id, input);
        }
        Box::pin(async { Ok(turn_scoped_selection_transition()) })
    }

    fn try_handle_prompt_command(&self, input: Value) -> Answer {
        self.bridge.try_handle_prompt_command(input)
    }

    fn open_session(&self, instance_id: &str, mut input: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let Some(instance) = self.resolve(instance_id) else {
            return self.bridge.open_session(instance_id, input);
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
                .reload_model_catalog(&session.instance.instance_id)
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
