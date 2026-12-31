//! What the server lends the adapter: instance settings, the environment, the MCP sessions,
//! attachment paths and the drivers with a flavor of their own.

use std::sync::Arc;

use serde_json::Value;
use tern_server_acp_core::flavor::{AttachmentPath, FlavorDriver};
use tern_server_provider::instance_environment::HostEnvironment;
use tern_server_provider::mcp_sessions::McpSessions;

use super::mcp::SelfInvocation;

/// A provider instance's settings entry by its id.
pub type InstanceSettings = Arc<dyn Fn(&str) -> Option<Value> + Send + Sync>;

/// The ids of the models the provider registry lists for an instance now.
pub type ListedModels = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

/// What the server lends the adapter.
pub struct AcpHost {
    /// A provider instance's settings entry (`providerInstances[id]`, secrets materialized),
    /// read when a session opens.
    pub instance: InstanceSettings,
    /// What the person chooses a model from, asked when an agent starts and when one refuses a
    /// model.
    pub models: ListedModels,
    /// The environment an agent's starts from.
    pub environment: HostEnvironment,
    /// How the bridge runs itself, for the MCP stdio entry.
    pub invocation: SelfInvocation,
    /// The threads' MCP sessions.
    pub mcp: Arc<dyn McpSessions>,
    /// `resolveAttachmentPath`: an attachment's saved path.
    pub resolve_attachment_path: AttachmentPath,
    /// The drivers with a flavor of their own, asked in order for an instance that is not
    /// `acpRegistry`'s.
    pub drivers: Vec<Arc<dyn FlavorDriver>>,
}
