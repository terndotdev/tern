//! The names of tern's own MCP server and its tools. Until #910 they kept upstream's names
//! (`t3-code`, `t3_thread_read`), which stored threads and agents that resume one still use, so
//! those are read as today's.

use std::borrow::Cow;

/// The server tern's own tools are registered under.
pub const SERVER: &str = "tern";
/// The server Codex gets the tools kept out of Code Mode under.
pub const DIRECT_SERVER: &str = "tern-direct";
/// The names the two had before.
pub const FORMER_SERVERS: [&str; 2] = ["t3-code", "t3-code-direct"];

/// Today's name of the tool `name` names: `tern_thread_read` for `t3_thread_read`.
pub fn current_tool_name(name: &str) -> Cow<'_, str> {
    match name.strip_prefix("t3_") {
        Some(rest) => Cow::Owned(format!("tern_{rest}")),
        None => Cow::Borrowed(name),
    }
}
