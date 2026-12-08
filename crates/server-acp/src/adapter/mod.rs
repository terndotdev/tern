//! The generic ACP adapter, ported from `makeAcpAdapterV2` in upstream's
//! `packages/provider-acp/src/server/adapter.ts` with the generic flavor of
//! `makeAcpRegistryAdapterV2` (`packages/provider-acp-registry/src/server/adapter.ts`).
//!
//! [`AcpAdapter`] takes the `acpRegistry` row of the server's registry when
//! `TERN_RUST_ADAPTERS` names `acp`, and the `antigravity` row when it names `antigravity`. It
//! runs a local `acpRegistry` instance with a plain command, and an Antigravity instance that
//! runs the user's own agy (`setupMode: "existing"`), itself, each with its driver's flavor, and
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

pub(crate) mod capabilities;
pub(crate) mod errors;
pub(crate) mod flavor;
mod host;
pub(crate) mod instance;
mod mcp;
mod schema;
mod session;
pub(crate) mod tool_item;
mod usage;

use std::sync::Arc;

use flavor::Flavor;
use serde_json::Value;
use tern_server_provider::EventSink;
use tern_server_provider::adapter::{Answer, Opened, ProviderAdapter, SessionRuntime};
use tern_server_provider::selection_transition::acp_selection_transition;

use crate::antigravity::flavor::Antigravity;
use crate::antigravity::local::{SetupMode, antigravity_instance};
pub use host::{AcpHost, AttachmentPath, InstanceSettings};
pub use mcp::SelfInvocation;
pub(crate) use session::image_mime_type_from_bytes;

/// What names the adapter in logs.
pub const NAME: &str = "acp";

/// Which drivers' instances the adapter runs itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Drivers {
    pub acp_registry: bool,
    pub antigravity: bool,
}

/// The `acpRegistry` and `antigravity` adapter.
pub struct AcpAdapter {
    host: Arc<AcpHost>,
    bridge: Arc<dyn ProviderAdapter>,
    sink: EventSink,
    drivers: Drivers,
}

impl AcpAdapter {
    /// The adapter, which runs the instances of `drivers` it can, sends its sessions' events to
    /// `sink` and leaves the rest to `bridge`.
    pub fn new(
        host: AcpHost,
        bridge: Arc<dyn ProviderAdapter>,
        sink: EventSink,
        drivers: Drivers,
    ) -> Arc<Self> {
        Arc::new(Self {
            host: Arc::new(host),
            bridge,
            sink,
            drivers,
        })
    }

    /// The instance as the adapter runs it, with its driver's flavor, or `None` when it stays
    /// on the bridge.
    fn resolve(&self, instance_id: &str) -> Option<(instance::LocalInstance, Arc<dyn Flavor>)> {
        let entry = (self.host.instance)(instance_id)?;
        resolve_instance(instance_id, &entry, &self.host, self.drivers)
    }
}

/// [`AcpAdapter::resolve`] for the settings `entry`. A managed Antigravity instance stays on the
/// bridge, which keeps its profile, installation and sign-in.
fn resolve_instance(
    instance_id: &str,
    entry: &Value,
    host: &AcpHost,
    drivers: Drivers,
) -> Option<(instance::LocalInstance, Arc<dyn Flavor>)> {
    if drivers.acp_registry
        && let Some(local) = instance::generic_local_instance(entry, &host.environment)
    {
        return Some((local, Arc::new(flavor::Generic)));
    }
    if !drivers.antigravity {
        return None;
    }
    let antigravity = antigravity_instance(entry, &host.environment)
        .filter(|antigravity| antigravity.mode == SetupMode::Existing)?;
    // The flavor resolves `agy` for each runtime, as upstream's `makeRuntime` does.
    let local = instance::LocalInstance {
        command: "agy".into(),
        args: vec!["acp".to_owned()],
        env: antigravity.environment.clone(),
        auth_method_id: Some("oauth-personal".to_owned()),
        custom_models: Vec::new(),
    };
    let flavor = Antigravity::new(
        instance_id,
        antigravity,
        host.antigravity.clone(),
        host.attachments_dir.display().to_string(),
        host.server_version.clone(),
    );
    Some((local, Arc::new(flavor)))
}

impl ProviderAdapter for AcpAdapter {
    fn name(&self) -> &'static str {
        NAME
    }

    fn capabilities(&self, instance_id: &str) -> Answer {
        let Some((_, flavor)) = self.resolve(instance_id) else {
            return self.bridge.capabilities(instance_id);
        };
        Box::pin(async move { Ok(capabilities::read_capabilities(flavor.as_ref())) })
    }

    fn plan_selection_transition(&self, instance_id: &str, input: Value) -> Answer {
        if self.resolve(instance_id).is_none() {
            return self.bridge.plan_selection_transition(instance_id, input);
        }
        Box::pin(async move { Ok(acp_selection_transition(&input)) })
    }

    fn try_handle_prompt_command(&self, input: Value) -> Answer {
        self.bridge.try_handle_prompt_command(input)
    }

    fn open_session(&self, instance_id: &str, input: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let Some((instance, flavor)) = self.resolve(instance_id) else {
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
            flavor,
        );
        Box::pin(async move {
            if let Err(cause) = session.open().await {
                session.close().await;
                return Err(errors::open_session(
                    session.driver,
                    &session.provider_session_id,
                    session.flavor.requires_sign_in(&cause),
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
