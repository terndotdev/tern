//! The generic ACP adapter, ported from `makeAcpAdapterV2` in upstream's
//! `packages/provider-acp/src/server/adapter.ts` with the generic flavor of
//! `makeAcpRegistryAdapterV2` (`packages/provider-acp-registry/src/server/adapter.ts`).
//!
//! [`AcpAdapter`] takes the `acpRegistry` row of the server's registry when
//! `TERN_RUST_ADAPTERS` names `acp`. It runs a local instance with a plain command itself and
//! hands every other instance to the adapter it wraps, the bridge's.
//!
//! - `host`: what the server lends the adapter.
//! - `instance`: which instances it runs, and how their agent starts.
//! - `capabilities`: what a session can do.
//! - `mcp`: T3's MCP server as the agent gets it.
//! - `session`: one session and its operations.
//! - `tool_item`: how a tool call reads as a turn item.
//! - `usage`: a turn's token usage from its prompts.
//! - `schema` and `errors`: events and errors as the bridge encodes them.

mod capabilities;
mod errors;
pub(crate) mod flavor;
mod host;
mod instance;
mod mcp;
mod schema;
mod session;
pub(crate) mod tool_item;
mod usage;

use std::sync::Arc;

use serde_json::Value;
use tern_server_provider::EventSink;
use tern_server_provider::adapter::{Answer, Opened, ProviderAdapter, SessionRuntime};
use tern_server_provider::selection_transition::acp_selection_transition;

pub use host::{AcpHost, AttachmentPath, InstanceSettings};
pub use mcp::SelfInvocation;
pub(crate) use session::image_mime_type_from_bytes;

/// What names the adapter in logs.
pub const NAME: &str = "acp";

/// The `acpRegistry` adapter.
pub struct AcpAdapter {
    host: Arc<AcpHost>,
    bridge: Arc<dyn ProviderAdapter>,
    sink: EventSink,
    flavor: Arc<dyn flavor::Flavor>,
}

impl AcpAdapter {
    /// The adapter, which sends its sessions' events to `sink` and leaves what it does not run
    /// to `bridge`.
    pub fn new(host: AcpHost, bridge: Arc<dyn ProviderAdapter>, sink: EventSink) -> Arc<Self> {
        Arc::new(Self {
            host: Arc::new(host),
            bridge,
            sink,
            flavor: Arc::new(flavor::Generic),
        })
    }

    fn generic(&self, instance_id: &str) -> Option<instance::LocalInstance> {
        let entry = (self.host.instance)(instance_id)?;
        instance::generic_local_instance(&entry, &self.host.environment)
    }
}

impl ProviderAdapter for AcpAdapter {
    fn name(&self) -> &'static str {
        NAME
    }

    fn capabilities(&self, instance_id: &str) -> Answer {
        if self.generic(instance_id).is_none() {
            return self.bridge.capabilities(instance_id);
        }
        let flavor = self.flavor.clone();
        Box::pin(async move { Ok(capabilities::read_capabilities(flavor.as_ref())) })
    }

    fn plan_selection_transition(&self, instance_id: &str, input: Value) -> Answer {
        if self.generic(instance_id).is_none() {
            return self.bridge.plan_selection_transition(instance_id, input);
        }
        Box::pin(async move { Ok(acp_selection_transition(&input)) })
    }

    fn try_handle_prompt_command(&self, input: Value) -> Answer {
        self.bridge.try_handle_prompt_command(input)
    }

    fn open_session(&self, instance_id: &str, input: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let Some(instance) = self.generic(instance_id) else {
            return self.bridge.open_session(instance_id, input);
        };
        let state = session::open::initial_state(&input);
        let session = session::Session::new(
            instance_id,
            input,
            instance,
            self.host.clone(),
            self.sink.clone(),
            state,
            self.flavor.clone(),
        );
        Box::pin(async move {
            if let Err(cause) = session.open().await {
                session.close().await;
                return Err(errors::open_session(
                    session::DRIVER,
                    &session.provider_session_id,
                    &cause,
                )
                .into_adapter_error());
            }
            let negotiated = session.negotiated.get();
            let opened = Opened {
                provider_session: schema::provider_session(&session.lock().provider_session),
                can_resume_after_restart: negotiated
                    .is_some_and(|negotiated| negotiated.can_load || negotiated.can_resume),
                background_tasks_end_with_process: false,
            };
            let runtime: Arc<dyn SessionRuntime> =
                Arc::new(session::AcpSessionRuntime { session, opened });
            Ok(runtime)
        })
    }
}
