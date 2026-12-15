//! What a Rust adapter reads of a thread's MCP session (`McpProviderSessions.read`): the
//! endpoint and credential `tern-server-mcp` prepared for the thread before its session opened,
//! which the adapter hands its agent as tern's MCP server.

/// A thread's prepared MCP session (`McpProviderSessionConfig`), as far as an adapter reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSessionConfig {
    pub thread_id: String,
    /// `http://host:port/mcp`.
    pub endpoint: String,
    /// `Bearer <token>`.
    pub authorization_header: String,
    /// The tool groups the thread may call, such as `device`.
    pub capabilities: Vec<String>,
}

/// The thread's prepared MCP session, `None` when it has none.
pub trait McpSessions: Send + Sync {
    fn read(&self, thread_id: &str) -> Option<McpSessionConfig>;
}

/// No thread has an MCP session.
pub struct NoMcpSessions;

impl McpSessions for NoMcpSessions {
    fn read(&self, _thread_id: &str) -> Option<McpSessionConfig> {
        None
    }
}
