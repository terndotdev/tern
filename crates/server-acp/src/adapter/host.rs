//! What the server lends the adapter: instance settings, the environment, the MCP sessions and
//! attachment paths.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use tern_server_provider::mcp_sessions::McpSessions;

use super::mcp::SelfInvocation;
use crate::antigravity::host::AntigravityHost;

/// A provider instance's settings entry by its id.
pub type InstanceSettings = Arc<dyn Fn(&str) -> Option<Value> + Send + Sync>;

/// An attachment's saved path, when its id resolves inside the attachments folder.
pub type AttachmentPath = Arc<dyn Fn(&Value) -> Option<String> + Send + Sync>;

/// What the server lends the adapter.
pub struct AcpHost {
    /// A provider instance's settings entry (`providerInstances[id]`, secrets materialized),
    /// read when a session opens.
    pub instance: InstanceSettings,
    /// The environment the bridge runs with, which an agent's starts from.
    pub environment: HashMap<String, String>,
    /// How the bridge runs itself, for the MCP stdio entry.
    pub invocation: SelfInvocation,
    /// The threads' MCP sessions.
    pub mcp: Arc<dyn McpSessions>,
    /// `resolveAttachmentPath`: an attachment's saved path.
    pub resolve_attachment_path: AttachmentPath,
    /// `host.paths.attachmentsDir`, which Antigravity's agent may read through tern.
    pub attachments_dir: PathBuf,
    /// The server's version, which Antigravity's `clientInfo` carries.
    pub server_version: String,
    /// The provider registry's side of Antigravity instances.
    pub antigravity: Arc<dyn AntigravityHost>,
}
