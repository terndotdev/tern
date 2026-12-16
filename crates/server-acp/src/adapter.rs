//! The generic ACP adapter, ported from `makeAcpAdapterV2` in upstream's
//! `packages/provider-acp/src/server/adapter.ts` with the generic flavor of
//! `makeAcpRegistryAdapterV2` (`packages/provider-acp-registry/src/server/adapter.ts`).
//!
//! [`AcpAdapter`] takes the `acpRegistry` and `antigravity` rows of the server's registry. It
//! runs a local `acpRegistry` instance at an absolute path to its program on the generic
//! flavor, and every Antigravity instance on its own. Any other `acpRegistry` instance, such as
//! an agent from the ACP registry, fails with what tern runs instead, and so does an agent that
//! speaks ACP v2, which tern's client does not speak.
//!
//! - `host`: what the server lends the adapter.
//! - `instance`: which instances it runs, and how their agent starts.
//! - `capabilities`: what a session can do.
//! - `mcp`: tern's MCP server as the agent gets it.
//! - `session`: one session and its operations.
//! - `tool_item`: how a tool call reads as a turn item.
//! - `usage`: a turn's token usage from its prompts.
//! - `schema` and `errors`: events and errors as upstream's schemas encode them.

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
use tern_server_provider::adapter::{Answer, Opened, ProviderAdapter, SessionRuntime};
use tern_server_provider::selection_transition::acp_selection_transition;
use tern_server_provider::{AdapterError, EventSink};

use crate::antigravity::flavor::Antigravity;
use crate::antigravity::local::antigravity_instance;
pub use host::{AcpHost, AttachmentPath, InstanceSettings};
pub use instance::{REGISTRY_AGENT, UNSUPPORTED_COMMAND, refusal, runs_local_agent};
pub use mcp::SelfInvocation;
pub(crate) use session::image_mime_type_from_bytes;

/// What names the adapter in logs.
pub const NAME: &str = "acp";

/// The `acpRegistry` and `antigravity` adapter.
pub struct AcpAdapter {
    host: Arc<AcpHost>,
    sink: EventSink,
}

impl AcpAdapter {
    /// The adapter, which runs the `acpRegistry` and `antigravity` instances it can and sends
    /// their sessions' events to `sink`.
    pub fn new(host: AcpHost, sink: EventSink) -> Arc<Self> {
        Arc::new(Self {
            host: Arc::new(host),
            sink,
        })
    }

    /// The instance as the adapter runs it, with its driver's flavor, or why it does not run it.
    fn resolve(
        &self,
        instance_id: &str,
    ) -> Result<(instance::LocalInstance, Arc<dyn Flavor>), AdapterError> {
        let entry = (self.host.instance)(instance_id).ok_or_else(|| not_listed(instance_id))?;
        resolve_instance(instance_id, &entry, &self.host)
    }
}

/// Why an instance the settings do not list as an ACP agent does not run.
fn not_listed(instance_id: &str) -> AdapterError {
    AdapterError::Unavailable(format!(
        "The settings do not list {instance_id} as an ACP agent. Choose another provider for this thread."
    ))
}

/// [`AcpAdapter::resolve`] for the settings `entry`. A managed Antigravity instance's spawn comes
/// from the provider registry, which keeps its profile, installation and sign-in
/// (`AcpHost::antigravity`).
fn resolve_instance(
    instance_id: &str,
    entry: &Value,
    host: &AcpHost,
) -> Result<(instance::LocalInstance, Arc<dyn Flavor>), AdapterError> {
    if entry["driver"] == instance::DRIVER {
        return match instance::generic_local_instance(entry, &(host.environment)()) {
            Some(local) => Ok((local, Arc::new(flavor::Generic))),
            None => Err(AdapterError::Unavailable(
                instance::refusal_advice(entry).to_owned(),
            )),
        };
    }
    let antigravity = antigravity_instance(entry, &(host.environment)())
        .ok_or_else(|| not_listed(instance_id))?;
    // The flavor makes each runtime's spawn, as upstream's `makeRuntime` does: the user's own
    // agy, or what the registry prepares for a managed instance.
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
    Ok((local, Arc::new(flavor)))
}

impl ProviderAdapter for AcpAdapter {
    fn name(&self) -> &'static str {
        NAME
    }

    fn capabilities(&self, instance_id: &str) -> Answer {
        let resolved = self
            .resolve(instance_id)
            .map(|(_, flavor)| capabilities::read_capabilities(flavor.as_ref()));
        Box::pin(async move { resolved })
    }

    fn plan_selection_transition(&self, instance_id: &str, input: Value) -> Answer {
        let resolved = self
            .resolve(instance_id)
            .map(|_| acp_selection_transition(&input));
        Box::pin(async move { resolved })
    }

    fn open_session(&self, instance_id: &str, mut input: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let (instance, flavor) = match self.resolve(instance_id) {
            Ok(resolved) => resolved,
            Err(error) => return Box::pin(async { Err(error) }),
        };
        let state = session::open::initial_state(&input);
        if let Some(fields) = input.as_object_mut() {
            fields.shift_remove("mcpSession");
        }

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
                // tern's client speaks only ACP v1, so a v2 agent fails to open with the
                // handshake's refusal as its cause.
                let error = errors::open_session(
                    session.driver,
                    &session.provider_session_id,
                    session.flavor.requires_sign_in(&cause),
                    &cause,
                )
                .into_adapter_error();
                return Err(session::with_usage_limit(&*session.flavor, &cause, error));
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
