//! Fakes of a server's MCP servers settings, for tests and examples that run
//! without a server. Behind the `testing` feature.

use std::collections::BTreeMap;

use tern_protocol::ids::{ProviderThreadId, ThreadId};
use tern_protocol::mcp::{McpServerConfig, McpSignInStartInput, McpTransport, McpVariable};
use tern_protocol::thread::McpStartupFailure;

use crate::mcp::{Asked, MutedNotices};

/// A server's MCP servers: a command with two environment variables and a
/// secret, an address with a header, one turned off that asked to sign in
/// ([`sign_in_request`]), and one of a kind tern cannot edit.
pub fn mcp_servers() -> BTreeMap<String, McpServerConfig> {
    let variable = |name: &str, value: &str| McpVariable {
        name: name.to_owned(),
        value: value.to_owned(),
        ..McpVariable::default()
    };
    let secret = |name: &str| McpVariable {
        name: name.to_owned(),
        sensitive: true,
        value_redacted: true,
        ..McpVariable::default()
    };
    BTreeMap::from([
        (
            "context7".to_owned(),
            McpServerConfig {
                enabled: true,
                transport: McpTransport::Http {
                    url: "https://mcp.context7.com/mcp".to_owned(),
                    headers: vec![variable("X-Client", "tern")],
                },
            },
        ),
        (
            "filesystem".to_owned(),
            McpServerConfig {
                enabled: true,
                transport: McpTransport::Stdio {
                    command: "npx".to_owned(),
                    args: vec![
                        "-y".to_owned(),
                        "@modelcontextprotocol/server-filesystem".to_owned(),
                        "/tmp".to_owned(),
                    ],
                    env: vec![
                        variable("LOG_LEVEL", "info"),
                        variable("NODE_ENV", "production"),
                        secret("API_TOKEN"),
                    ],
                },
            },
        ),
        (
            "legacy".to_owned(),
            McpServerConfig {
                enabled: true,
                transport: McpTransport::Other,
            },
        ),
        (
            "linear".to_owned(),
            McpServerConfig {
                enabled: false,
                transport: McpTransport::Http {
                    url: "https://mcp.linear.app/mcp".to_owned(),
                    headers: Vec::new(),
                },
            },
        ),
    ])
}

/// The notice on a thread that asked `linear` of [`mcp_servers`] to sign in.
pub fn sign_in_request() -> Asked {
    Asked {
        target: McpSignInStartInput {
            thread_id: ThreadId("thread-1".to_owned()),
            provider_thread_id: ProviderThreadId("provider-thread-1".to_owned()),
            server: "linear".to_owned(),
        },
        at: Some("2026-12-18T09:00:00.000Z".to_owned()),
    }
}

/// The startup notices the user hid: `linear` asking to sign in, and an
/// `xcode` server whose program is missing.
pub fn muted_notices() -> MutedNotices {
    let mut muted = MutedNotices::default();
    muted.mute("linear", McpStartupFailure::SignIn);
    muted.mute("xcode", McpStartupFailure::MissingProgram);
    muted
}
