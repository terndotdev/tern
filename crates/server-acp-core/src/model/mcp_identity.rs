//! Which MCP server and tool an ACP tool call ran (`extractMcpToolCallIdentity` in upstream's
//! `runtimeModel.ts`). ACP has no typed MCP calls, so the identity is read from provider metadata,
//! raw input, titles in each agent's naming convention, and terminal fallback commands.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};
use tern_server_provider::tern_mcp_tools::{TERN_MCP_TOOL_NAMES, is_tern_mcp_tool};

use tern_server_wire::own_tools::{SERVER, current_tool_name};

use super::js::{JS_DOT, JS_WS_CLASS, as_record, ascii_case_insensitive as ci, js_trim};
use super::tool_call::AcpToolCallState;

/// The MCP server and tool a call ran, and its arguments when they could be read
/// (`AcpMcpToolCallIdentity`).
#[derive(Clone, Debug, PartialEq)]
pub struct AcpMcpToolCallIdentity {
    /// The server's name.
    pub server: String,
    /// The tool's name.
    pub tool: String,
    /// The tool's arguments.
    pub input: Option<Map<String, Value>>,
}

impl AcpMcpToolCallIdentity {
    fn new(server: &str, tool: &str) -> Self {
        if is_tern_server(server) {
            return Self::own(tool);
        }
        Self {
            server: server.to_owned(),
            tool: tool.to_owned(),
            input: None,
        }
    }

    /// A tool of tern's own server, by today's names.
    fn own(tool: &str) -> Self {
        Self {
            server: SERVER.to_owned(),
            tool: current_tool_name(tool).into_owned(),
            input: None,
        }
    }
}

#[expect(
    clippy::expect_used,
    reason = "callers assemble short fixed patterns from escaped names and fixed character classes"
)]
fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid regex")
}

/// How agents write the name of tern's own server, today's or the former `t3-code`.
static OWN_SERVER: LazyLock<String> =
    LazyLock::new(|| format!("(?:{}|{}[-_ ]?{})", ci("tern"), ci("t3"), ci("code")));

static TERN_SERVER: LazyLock<Regex> = LazyLock::new(|| regex(&format!("^{}$", *OWN_SERVER)));

fn is_tern_server(name: &str) -> bool {
    TERN_SERVER.is_match(name)
}

static ACP_MCP_FALLBACK_CALL: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?:^|[{ws}"'=])acp-mcp-call[{ws}"']+([A-Za-z0-9_.-]+)(?:[{ws}]+({dot}+?))?[{ws}]*$"#,
        ws = JS_WS_CLASS,
        dot = JS_DOT,
    ))
});

/// Known tern inventory gates matches, so server-name separators can stay loose. Kiro titles
/// `@tern/<tool>`.
static TERN_MCP_TITLE_CALL: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"^(?:@|{mcp}[-_]{{1,2}})?{own}[-_.:/ ]{{1,3}}(?<tool>[A-Za-z0-9][A-Za-z0-9_.-]*)(?::{dot}*)?$",
        mcp = ci("mcp"),
        own = *OWN_SERVER,
        dot = JS_DOT,
    ))
});

static TERN_MCP_TITLE_SUFFIX_CALL: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"^(?<tool>[A-Za-z0-9][A-Za-z0-9_.-]*?)(?: \({own} {server}\)(?::|$)|[-_.]{own}$)",
        own = *OWN_SERVER,
        server = ci("MCP Server"),
    ))
});

/// glm and Kimi use bare names. Kimi appends streamed JSON arguments. Requiring a name or a JSON
/// opening brace keeps built-ins titled `<tool>: <description>` from impersonating an inventory
/// entry.
static TERN_MCP_BARE_TITLE_CALL: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"^(?<tool>[A-Za-z0-9_]+)(?::[{JS_WS_CLASS}]*\{{|$)"
    ))
});

/// Antigravity titles calls `Running <tool>` or, from agy 1.5.8, `Run mcp_<server>_<tool>`;
/// prompts end in `?`.
static ANTIGRAVITY_TOOL_TITLE: LazyLock<Regex> =
    LazyLock::new(|| regex(&format!(r"^Run(?:ning)? (?<name>[^{JS_WS_CLASS}?]+)\??$")));

static QUALIFIED_MCP_NAME: LazyLock<Regex> =
    LazyLock::new(|| regex(&format!("^{}__({JS_DOT}+?)__({JS_DOT}+)$", ci("mcp"))));

/// Hermes renames client MCP servers to `editor_<sanitized name>_<8 hex of a per-session hash>`.
static HERMES_TERN_SERVER: LazyLock<Regex> =
    LazyLock::new(|| regex("^editor_(?:tern|t3_?code)_[0-9a-f]{8}$"));

const TERN_MCP_TOOL_CALL_PROXY: &str = "tool_call";

fn acp_mcp_fallback_input(value: Option<&str>) -> Option<Map<String, Value>> {
    let trimmed = js_trim(value?);
    let mut candidates = vec![trimmed];
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        candidates.push(&trimmed[1..trimmed.len() - 1]);
    } else if trimmed == "'" {
        candidates.push("");
    }
    for candidate in candidates {
        // Unknown shell quoting retains MCP identity but omits unparseable input.
        let Ok(parsed) = serde_json::from_str::<Value>(candidate) else {
            continue;
        };
        let unwrapped = match parsed {
            Value::String(inner) => match serde_json::from_str::<Value>(&inner) {
                Ok(inner) => inner,
                Err(_) => continue,
            },
            parsed => parsed,
        };
        if let Value::Object(record) = unwrapped {
            return Some(record);
        }
    }
    None
}

fn unwrap_tern_tool_call_proxy(
    identity: AcpMcpToolCallIdentity,
    raw_input: Option<&Map<String, Value>>,
) -> AcpMcpToolCallIdentity {
    if !is_tern_server(&identity.server) || identity.tool != TERN_MCP_TOOL_CALL_PROXY {
        return identity;
    }
    // Native MCP wrappers pass `{ name, arguments }` directly; `is_mcp_tool_call` nests them
    // under `arguments`.
    let inner = match raw_input {
        Some(raw) if raw.get("name").is_some_and(Value::is_string) => Some(raw),
        Some(raw) => raw.get("arguments").and_then(Value::as_object),
        None => None,
    };
    let delegated = inner
        .and_then(|inner| inner.get("name"))
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or("");
    if delegated.is_empty() || delegated == TERN_MCP_TOOL_CALL_PROXY || delegated == "tool_search" {
        return identity;
    }
    let input = inner
        .and_then(|inner| inner.get("arguments"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    AcpMcpToolCallIdentity {
        input: Some(input),
        ..AcpMcpToolCallIdentity::own(delegated)
    }
}

fn trimmed_str<'a>(record: Option<&'a Map<String, Value>>, key: &str) -> &'a str {
    record
        .and_then(|record| record.get(key))
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or("")
}

/// Whether `name` ends in `tool` after a character that is not an ASCII letter or digit.
fn ends_with_tool_name(name: &str, tool: &str) -> bool {
    name.strip_suffix(tool)
        .and_then(|prefix| prefix.chars().next_back())
        .is_some_and(|boundary| !boundary.is_ascii_alphanumeric())
}

/// The MCP server and tool a call ran, read from provider metadata and terminal fallback commands
/// (`extractMcpToolCallIdentity`); `None` for a call that is not an MCP call.
/// `embedded_terminal_commands` are the commands of the terminals the call embedded.
pub fn extract_mcp_tool_call_identity(
    tool_call: &AcpToolCallState,
    embedded_terminal_commands: &[String],
) -> Option<AcpMcpToolCallIdentity> {
    let raw_input = as_record(tool_call.data.get("rawInput"));
    let meta = as_record(tool_call.data.get("meta"));
    let server = trimmed_str(raw_input, "server");
    let tool = trimmed_str(raw_input, "tool");
    if meta.and_then(|meta| meta.get("is_mcp_tool_call")) == Some(&Value::Bool(true))
        && !server.is_empty()
        && !tool.is_empty()
    {
        return Some(unwrap_tern_tool_call_proxy(
            AcpMcpToolCallIdentity::new(server, tool),
            raw_input,
        ));
    }
    // Antigravity reaches MCP tools its context budget left out through call_mcp_tool, an execute
    // call titled "MCP Tool <tool>" whose rawInput names the server, tool, and arguments.
    let proxied_server = trimmed_str(raw_input, "ServerName");
    let proxied_tool = trimmed_str(raw_input, "ToolName");
    if !proxied_server.is_empty() && !proxied_tool.is_empty() {
        let input = raw_input
            .and_then(|raw| raw.get("Arguments"))
            .and_then(Value::as_object);
        let identity = AcpMcpToolCallIdentity {
            input: input.cloned(),
            ..AcpMcpToolCallIdentity::new(proxied_server, proxied_tool)
        };
        return Some(unwrap_tern_tool_call_proxy(identity, input));
    }
    // Kiro names the server in `_meta.kiro.serverName` and the call in `rawInput.tool_id`
    // ("<server>::<tool>"), with the tool's own input under `rawInput.arguments`.
    let kiro_server = as_record(meta.and_then(|meta| meta.get("kiro")))
        .and_then(|kiro| kiro.get("serverName"))
        .and_then(Value::as_str)
        .filter(|server| !server.is_empty());
    let kiro_tool_id = trimmed_str(raw_input, "tool_id");
    if let Some(kiro_server) = kiro_server
        && let Some(kiro_tool) = kiro_tool_id
            .strip_prefix(kiro_server)
            .and_then(|rest| rest.strip_prefix("::"))
        && !kiro_tool.is_empty()
    {
        return Some(AcpMcpToolCallIdentity::new(kiro_server, kiro_tool));
    }
    let claude_code = as_record(meta.and_then(|meta| meta.get("claudeCode")));
    let goose_tool_call = as_record(meta.and_then(|meta| meta.get("goose")))
        .and_then(|goose| goose.get("toolCall"))
        .and_then(Value::as_object);
    let meta_server_id = trimmed_str(meta, "serverId");
    let meta_tool_name = trimmed_str(meta, "toolName");
    if is_tern_server(meta_server_id) && !meta_tool_name.is_empty() {
        if meta_tool_name == TERN_MCP_TOOL_CALL_PROXY
            || meta_tool_name.ends_with(&format!("_{TERN_MCP_TOOL_CALL_PROXY}"))
            || meta_tool_name.ends_with(&format!(".{TERN_MCP_TOOL_CALL_PROXY}"))
        {
            return Some(unwrap_tern_tool_call_proxy(
                AcpMcpToolCallIdentity::own(TERN_MCP_TOOL_CALL_PROXY),
                raw_input,
            ));
        }
        let meta_tool_name = &*meta_tool_name.replace("t3_", "tern_");
        for known_tool in TERN_MCP_TOOL_NAMES {
            if meta_tool_name == *known_tool || ends_with_tool_name(meta_tool_name, known_tool) {
                return Some(AcpMcpToolCallIdentity::own(known_tool));
            }
        }
    }
    let goose_extension = trimmed_str(goose_tool_call, "extensionName");
    let asserts_foreign_origin = (!meta_server_id.is_empty() && !is_tern_server(meta_server_id))
        || (!goose_extension.is_empty() && !is_tern_server(goose_extension));
    // goose metadata also tags built-ins; retain their command/file projections instead of
    // classifying as MCP.
    if asserts_foreign_origin {
        if meta_server_id.is_empty() || meta_tool_name.is_empty() {
            return None;
        }
        let prefixes = [
            format!("mcp__{meta_server_id}__"),
            format!("mcp::{meta_server_id}::"),
        ];
        let tool = prefixes
            .iter()
            .find_map(|prefix| meta_tool_name.strip_prefix(prefix.as_str()))
            .unwrap_or(meta_tool_name);
        return (!tool.is_empty()).then(|| AcpMcpToolCallIdentity::new(meta_server_id, tool));
    }
    // OMP mounts MCP tools as xd://mcp__<server>_<tool> devices and calls them by writing JSON
    // args; a read of the same path only fetches the tool's docs.
    let device_path = raw_input
        .and_then(|raw| raw.get("path"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let device_content = raw_input
        .and_then(|raw| raw.get("content"))
        .and_then(Value::as_str);
    if let (Some(device), Some(content)) = (device_path.strip_prefix("xd://"), device_content)
        && let Some(device_tool) = TERN_MCP_TITLE_CALL
            .captures(device)
            .and_then(|captures| captures.name("tool"))
        && is_tern_mcp_tool(device_tool.as_str())
    {
        return Some(AcpMcpToolCallIdentity {
            input: acp_mcp_fallback_input(Some(content)),
            ..AcpMcpToolCallIdentity::own(device_tool.as_str())
        });
    }
    let candidates = [
        meta.and_then(|meta| meta.get("toolName")),
        claude_code.and_then(|claude| claude.get("toolName")),
        goose_tool_call.and_then(|goose| goose.get("toolName")),
        tool_call.data.get("title"),
    ];
    for candidate in candidates.into_iter().flatten().filter_map(Value::as_str) {
        let trimmed = js_trim(candidate);
        if let Some(qualified) = QUALIFIED_MCP_NAME.captures(trimmed) {
            let (server, tool) = (&qualified[1], &qualified[2]);
            if HERMES_TERN_SERVER.is_match(server) && is_tern_mcp_tool(tool) {
                return Some(AcpMcpToolCallIdentity::own(tool));
            }
            if !is_tern_server(server) {
                return Some(AcpMcpToolCallIdentity::new(server, tool));
            }
        }
        let name = ANTIGRAVITY_TOOL_TITLE
            .captures(trimmed)
            .and_then(|captures| captures.name("name"))
            .map_or(trimmed, |name| name.as_str());
        // First, since `tern_thread_read` also reads as the tool `thread_read` of the server
        // `tern`.
        let bare_tool = TERN_MCP_BARE_TITLE_CALL
            .captures(name)
            .and_then(|captures| captures.name("tool"))
            .map(|tool| tool.as_str())
            .filter(|tool| is_tern_mcp_tool(tool));
        if let Some(bare_tool) = bare_tool {
            return Some(AcpMcpToolCallIdentity::own(bare_tool));
        }
        let qualified_match = TERN_MCP_TITLE_CALL
            .captures(name)
            .or_else(|| TERN_MCP_TITLE_SUFFIX_CALL.captures(name));
        let qualified_tool = qualified_match
            .as_ref()
            .and_then(|captures| captures.name("tool"))
            .map(|tool| tool.as_str());
        if qualified_tool == Some(TERN_MCP_TOOL_CALL_PROXY) {
            return Some(unwrap_tern_tool_call_proxy(
                AcpMcpToolCallIdentity::own(TERN_MCP_TOOL_CALL_PROXY),
                raw_input,
            ));
        }
        if let Some(candidate_tool) = qualified_tool
            && is_tern_mcp_tool(candidate_tool)
        {
            return Some(AcpMcpToolCallIdentity::own(candidate_tool));
        }
    }
    let title = tool_call.data.get("title").and_then(Value::as_str);
    let commands = tool_call
        .command
        .as_deref()
        .into_iter()
        // pi-acp reports the exec command line only as the verbatim title.
        .chain(title)
        .chain(embedded_terminal_commands.iter().map(String::as_str));
    for command in commands {
        let Some(captures) = ACP_MCP_FALLBACK_CALL.captures(command) else {
            continue;
        };
        let input = acp_mcp_fallback_input(captures.get(2).map(|input| input.as_str()));
        let identity = AcpMcpToolCallIdentity {
            input: input.clone(),
            ..AcpMcpToolCallIdentity::own(&captures[1])
        };
        return Some(unwrap_tern_tool_call_proxy(identity, input.as_ref()));
    }
    None
}

#[cfg(test)]
mod tests;
