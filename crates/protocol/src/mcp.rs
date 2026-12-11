//! An agent's MCP servers: the ones the settings add to every session, and
//! signing one in from the notice that says it needs it.
//!
//! Ported from `McpServerConfig` in `upstream/packages/contracts/src/agentTools.ts`
//! and `ProviderMcpSignIn*` in `upstream/packages/contracts/src/provider.ts`.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::ids::{ProviderThreadId, ThreadId};

/// Takes a [`McpSignInStartInput`] and returns a [`McpSignInStartResult`].
pub const MCP_SIGN_IN_START: &str = "provider.mcpSignIn.start";

/// Takes a [`McpSignInCompleteInput`] and returns a
/// [`McpSignInCompleteResult`].
pub const MCP_SIGN_IN_COMPLETE: &str = "provider.mcpSignIn.complete";

/// One of an agent's MCP servers, in the thread whose session asked for a
/// sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSignInStartInput {
    pub thread_id: ThreadId,
    pub provider_thread_id: ProviderThreadId,
    pub server: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSignInStartResult {
    /// The page to approve the sign-in on, or `None` when the server needs
    /// none any more.
    #[serde(default)]
    pub authorization_url: Option<String>,
    /// ISO 8601, the server's time: when it found the MCP server already
    /// signed in.
    #[serde(default)]
    pub signed_in_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSignInCompleteInput {
    #[serde(flatten)]
    pub target: McpSignInStartInput,
    /// The address the browser landed on after approving, often a
    /// localhost page that does not load.
    pub callback_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSignInCompleteResult {
    /// ISO 8601, the server's time, so a later notice that needs a sign-in
    /// again offers one.
    pub signed_in_at: String,
}

/// An MCP server the server adds to every agent session, as the settings keep
/// it (`McpServerConfig` in `upstream/packages/contracts/src/agentTools.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    #[serde(default = "on")]
    pub enabled: bool,
    pub transport: McpTransport,
}

fn on() -> bool {
    true
}

/// How a session reaches an MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum McpTransport {
    /// A command the session runs, speaking over its standard input and output.
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: Vec<McpVariable>,
    },
    /// An address the session connects to.
    Http {
        url: String,
        #[serde(default)]
        headers: Vec<McpVariable>,
    },
    /// A kind a newer server added, which tern cannot edit.
    #[serde(other)]
    Other,
}

/// An environment variable or HTTP header. A `sensitive` value lives in the
/// server's secret store: clients read it empty with `value_redacted`, and
/// sending that back keeps it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpVariable {
    pub name: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub sensitive: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub value_redacted: bool,
    /// Where a kept secret was saved before a rename, so the save moves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_as: Option<McpStoredAs>,
}

/// The server and variable names a secret was saved under.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpStoredAs {
    pub server: String,
    pub variable: String,
}

/// The settings' `mcpServers`. An entry tern cannot read keeps its switch and
/// reads as [`McpTransport::Other`], so one odd server never hides the rest.
pub(crate) fn mcp_servers<'de, D>(input: D) -> Result<BTreeMap<String, McpServerConfig>, D::Error>
where
    D: Deserializer<'de>,
{
    let entries = Option::<BTreeMap<String, Value>>::deserialize(input)?.unwrap_or_default();
    Ok(entries
        .into_iter()
        .map(|(name, entry)| {
            let config = serde_json::from_value(entry.clone()).unwrap_or(McpServerConfig {
                enabled: entry["enabled"].as_bool().unwrap_or(true),
                transport: McpTransport::Other,
            });
            (name, config)
        })
        .collect())
}
