//! What a turn item keeps of a tool's output, ported from `packages/shared/src/toolOutput.ts`:
//! the compact metadata tern's own tools report (ids, counts, the page or app they rendered), the
//! images a result carries, and whether a command's output reads as a failure.
//!
//! - this module: `compactDynamicToolOutput` and the readers built on it.
//! - `images`: the raster images in a tool's result.
//! - `references`: the HTML page and MCP app references, from `htmlRender.ts` and `mcpApp.ts`.
//!
//! Outputs are JSON values, with `None` where upstream returns `undefined`. Lengths count UTF-16
//! units and sizes count the bytes of `JSON.stringify`, as upstream measures them.

mod images;
mod references;
#[cfg(test)]
mod tests;

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

pub use images::{
    MAX_TOOL_OUTPUT_IMAGE_BASE64_LENGTH, MAX_TOOL_OUTPUT_IMAGES,
    PROVIDER_SEND_TURN_MAX_IMAGE_BYTES, ToolOutputImage,
    is_provider_send_turn_supported_image_mime_type, mcp_tool_result_output,
    omit_tool_output_image_data, read_tool_output_image, tool_output_image_blocks,
    tool_output_images,
};
pub use references::{
    HTML_RENDER_TOOL_NAME, MCP_APP_OUTPUT_KEY, claude_mcp_tool_name, mcp_app_entry,
    read_html_render_reference, read_mcp_app_reference,
};

use crate::js::{js_trim, safe_integer, space, utf16_len, utf16_prefix};
use crate::tern_mcp_tools::resolve_tern_mcp_tool_id;

/// `SEND_TO_USER_TOOL_NAME`.
pub const SEND_TO_USER_TOOL_NAME: &str = "send_to_user";
/// `SEND_TO_USER_MAX_LENGTH`: 4,000 UTF-16 units stay inside the parse budget even as 3-byte
/// characters.
pub const SEND_TO_USER_MAX_LENGTH: usize = 4_000;

const MAX_PARSED_BYTES: usize = 16_384;
const MAX_METADATA_BYTES: usize = 8_192;
const MAX_ID_LENGTH: usize = 256;
const MAX_THREADS: usize = 100;
const MAX_PULL_REQUEST_ITEMS: usize = 100;
const MAX_CONTENT_BLOCKS: usize = 32;
const MAX_ENVELOPE_DEPTH: usize = 4;
const MAX_ENVELOPE_NODES: i64 = 128;
/// Antigravity's terminal tool prefixes an `acp-mcp-call` result's stdout with timestamps and
/// exit status.
const TERMINAL_OUTPUT_MARKER: &str = "\nCommand output:\n";
/// OpenCode 2 Code Mode reports a script's nested tern tool calls as one item with the script's
/// result.
const OPENCODE_CODE_MODE_TOOL_NAME: &str = "execute";

/// `ResultReadBudget`.
struct Budget {
    remaining_bytes: usize,
    remaining_nodes: i64,
    exceeded: bool,
}

impl Budget {
    fn new() -> Self {
        Self {
            remaining_bytes: MAX_PARSED_BYTES,
            remaining_nodes: MAX_ENVELOPE_NODES,
            exceeded: false,
        }
    }
}

/// `ResultEnvelope`.
struct Envelope {
    data: Option<Map<String, Value>>,
    failed: bool,
}

const NOTHING: Envelope = Envelope {
    data: None,
    failed: false,
};

/// `readResult`: the first object a result's envelopes hold, and whether any envelope said it
/// failed. `None` is `undefined`.
fn read_result(value: Option<&Value>, budget: &mut Budget, depth: usize) -> Envelope {
    if depth > MAX_ENVELOPE_DEPTH {
        budget.exceeded = true;
        return NOTHING;
    }
    let nodes = budget.remaining_nodes;
    budget.remaining_nodes -= 1;
    if nodes <= 0 {
        budget.exceeded = true;
        return NOTHING;
    }
    match value {
        Some(Value::String(text)) => {
            if utf16_len(text) > budget.remaining_bytes || text.len() > budget.remaining_bytes {
                budget.exceeded = true;
                return NOTHING;
            }
            budget.remaining_bytes -= text.len();
            match serde_json::from_str::<Value>(text) {
                Ok(parsed) => read_result(Some(&parsed), budget, depth + 1),
                Err(_) => NOTHING,
            }
        }
        Some(Value::Array(blocks)) => {
            if blocks.len() > MAX_CONTENT_BLOCKS {
                budget.exceeded = true;
                return NOTHING;
            }
            let mut data = None;
            let mut failed = false;
            for block in blocks {
                let text = block.as_object().and_then(|block| block.get("text"));
                // `isObject(text) ? (text.text ?? text) : text`.
                let text = match text {
                    Some(outer @ Value::Object(inner)) => Some(
                        inner
                            .get("text")
                            .filter(|text| !text.is_null())
                            .unwrap_or(outer),
                    ),
                    other => other,
                };
                let result = read_result(text, budget, depth + 1);
                if data.is_none() {
                    data = result.data;
                }
                failed |= result.failed;
                if budget.exceeded {
                    break;
                }
            }
            Envelope { data, failed }
        }
        Some(Value::Object(object)) => {
            let flag = |key: &str| object.get(key) == Some(&Value::Bool(true));
            let failed = flag("isError")
                || flag("is_error")
                || object.get("_tag").and_then(Value::as_str) == Some("OrchestratorMcpFailure")
                || object.get("error").is_some_and(|error| !error.is_null());
            let terminal = object.get("output").and_then(Value::as_str).unwrap_or("");
            let tail = terminal
                .find(TERMINAL_OUTPUT_MARKER)
                .map(|at| Value::String(terminal[at + TERMINAL_OUTPUT_MARKER.len()..].to_owned()));
            let content = object
                .get("structuredContent")
                .filter(|value| !value.is_null())
                .or_else(|| object.get("content").filter(|value| !value.is_null()))
                .cloned()
                .or(tail);
            match content {
                Some(content) => {
                    let nested = read_result(Some(&content), budget, depth + 1);
                    Envelope {
                        data: nested.data,
                        failed: failed || nested.failed,
                    }
                }
                None => Envelope {
                    data: Some(object.clone()),
                    failed,
                },
            }
        }
        _ => NOTHING,
    }
}

/// `boundedId`.
fn bounded_id(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    (utf16_len(text) <= MAX_ID_LENGTH && !js_trim(text).is_empty()).then(|| text.to_owned())
}

/// `readEntries`: all or nothing, since a partial list would make a summary's counts wrong.
fn read_entries(
    value: Option<&Value>,
    read: impl Fn(&Map<String, Value>) -> Option<Value>,
) -> Option<Vec<Value>> {
    let entries = value?.as_array()?;
    if entries.len() > MAX_PULL_REQUEST_ITEMS {
        return None;
    }
    entries
        .iter()
        .map(|entry| entry.as_object().and_then(&read))
        .collect()
}

/// `encoder.encode(JSON.stringify(output)).byteLength`.
fn json_bytes(output: &Map<String, Value>) -> usize {
    serde_json::to_vec(output).map_or(usize::MAX, |bytes| bytes.len())
}

/// `compactDynamicToolOutput`: the metadata clients, summaries and attachment retention read of
/// a tool's result (`isError`, ids, counts, pull request outcomes, the message `send_to_user`
/// showed, the page or app it rendered), and nothing of its body. `None` when nothing is left.
pub fn compact_dynamic_tool_output(value: Option<&Value>) -> Option<Value> {
    let mut budget = Budget::new();
    let result = read_result(value, &mut budget, 0);
    let mut output = Map::new();
    if result.failed {
        output.insert("isError".to_owned(), Value::Bool(true));
    }
    let data = if budget.exceeded { None } else { result.data };
    if let Some(data) = &data {
        for key in ["threadId", "messageId", "taskId", "scheduledTaskId"] {
            if let Some(id) = bounded_id(data.get(key)) {
                output.insert(key.to_owned(), Value::String(id));
            }
        }
        if data.get("status").and_then(Value::as_str) == Some("rolled_back") {
            output.insert("status".to_owned(), "rolled_back".into());
        }
        for key in ["linkedCount", "unlinkedCount"] {
            if let Some(count) = data.get(key).and_then(safe_integer) {
                output.insert(key.to_owned(), count.into());
            }
        }
        if let Some(Value::Bool(created)) = data.get("created") {
            output.insert("created".to_owned(), Value::Bool(*created));
        }
        if let Some(state) = data
            .get("state")
            .and_then(Value::as_str)
            .filter(|state| matches!(*state, "open" | "closed" | "merged"))
        {
            output.insert("state".to_owned(), state.into());
        }
        let guides = read_entries(data.get("guides"), |entry| {
            entry
                .get("outcome")
                .and_then(Value::as_str)
                .filter(|outcome| matches!(*outcome, "started" | "running" | "failed"))
                .map(|outcome| json!({ "outcome": outcome }))
        });
        if let Some(guides) = guides {
            output.insert("guides".to_owned(), Value::Array(guides));
        }
        let checks = read_entries(data.get("checks"), |entry| match entry.get("rerun") {
            Some(Value::Bool(rerun)) => Some(json!({ "rerun": rerun })),
            _ => None,
        });
        if let Some(checks) = checks {
            output.insert("checks".to_owned(), Value::Array(checks));
        }
        if let Some(message) = data
            .get("sentMessage")
            .and_then(Value::as_str)
            .filter(|message| {
                !js_trim(message).is_empty() && utf16_len(message) <= SEND_TO_USER_MAX_LENGTH
            })
        {
            output.insert("sentMessage".to_owned(), message.into());
        }
        if let Some(render) = data.get("htmlRender").and_then(read_html_render_reference) {
            output.insert("htmlRender".to_owned(), render);
        }
        if let Some(app) = mcp_app_entry(data).and_then(read_mcp_app_reference) {
            output.insert(MCP_APP_OUTPUT_KEY.to_owned(), app);
        }
        let nested = data
            .get("thread")
            .and_then(Value::as_object)
            .and_then(|thread| bounded_id(thread.get("threadId")));
        if let Some(thread_id) = nested {
            output.insert("thread".to_owned(), json!({ "threadId": thread_id }));
        }
        if let Some(entries) = data.get("threads").and_then(Value::as_array) {
            let mut complete = entries.len() <= MAX_THREADS;
            let mut threads = Vec::new();
            if complete {
                for entry in entries {
                    let Some(entry) = entry.as_object() else {
                        complete = false;
                        break;
                    };
                    let thread_id = bounded_id(entry.get("threadId"));
                    let rolled_back =
                        entry.get("status").and_then(Value::as_str) == Some("rolled_back");
                    if thread_id.is_none() && !rolled_back {
                        complete = false;
                        break;
                    }
                    let mut thread = Map::new();
                    if let Some(thread_id) = thread_id {
                        thread.insert("threadId".to_owned(), Value::String(thread_id));
                    }
                    if rolled_back {
                        thread.insert("status".to_owned(), "rolled_back".into());
                    }
                    threads.push(Value::Object(thread));
                }
            }
            if complete {
                output.insert("threads".to_owned(), Value::Array(threads));
            } else {
                // Partial batches or top-level ids make the summary parser report a false
                // creation count.
                output.shift_remove("threadId");
                output.shift_remove("status");
            }
        }
    }
    let oversized = |output: &Map<String, Value>| json_bytes(output) > MAX_METADATA_BYTES;
    if oversized(&output) {
        for key in ["threads", "threadId", "status", "guides", "checks"] {
            output.shift_remove(key);
        }
    }
    let has_csp = output
        .get(MCP_APP_OUTPUT_KEY)
        .and_then(Value::as_object)
        .is_some_and(|app| app.contains_key("csp"));
    if has_csp
        && oversized(&output)
        && let Some(Value::Object(app)) = output.get_mut(MCP_APP_OUTPUT_KEY)
    {
        app.shift_remove("csp");
    }
    if oversized(&output) {
        output.shift_remove(MCP_APP_OUTPUT_KEY);
    }
    (!output.is_empty()).then_some(Value::Object(output))
}

/// A field of a compact output that did not fail.
fn successful_field(output: Option<&Value>, key: &str) -> Option<Value> {
    let output = compact_dynamic_tool_output(output)?;
    if output.get("isError") == Some(&Value::Bool(true)) {
        return None;
    }
    output.get(key).cloned()
}

/// `htmlRenderFromToolItem`: the page `html_render` (or an OpenCode code-mode script) showed.
pub fn html_render_from_tool_item(
    tool_name: Option<&str>,
    output: Option<&Value>,
) -> Option<Value> {
    if tool_name != Some(OPENCODE_CODE_MODE_TOOL_NAME)
        && resolve_tern_mcp_tool_id(tool_name) != Some(HTML_RENDER_TOOL_NAME)
    {
        return None;
    }
    successful_field(output, "htmlRender")
}

/// `sentMessageFromToolItem`: the text `send_to_user` showed the user, which clients render as
/// the agent's own words.
pub fn sent_message_from_tool_item(
    tool_name: Option<&str>,
    output: Option<&Value>,
) -> Option<String> {
    if tool_name != Some(OPENCODE_CODE_MODE_TOOL_NAME)
        && resolve_tern_mcp_tool_id(tool_name) != Some(SEND_TO_USER_TOOL_NAME)
    {
        return None;
    }
    successful_field(output, "sentMessage").and_then(|message| message.as_str().map(str::to_owned))
}

/// `previewRecordingIdFromToolItem`: the thread-owned file `preview_recording_stop` stored for
/// the agent.
pub fn preview_recording_id_from_tool_item(
    tool_name: Option<&str>,
    output: Option<&Value>,
) -> Option<String> {
    if resolve_tern_mcp_tool_id(tool_name) != Some("preview_recording_stop") {
        return None;
    }
    let mut budget = Budget::new();
    let result = read_result(output, &mut budget, 0);
    if result.failed || budget.exceeded {
        return None;
    }
    bounded_id(result.data.as_ref().and_then(|data| data.get("id")))
}

/// `compactT3McpToolOutput`: the compact result a tern MCP tool carries on its turn item, with the
/// recording's id for `preview_recording_stop`. `None` for a tool that is not tern's.
pub fn compact_tern_mcp_tool_output(
    tool_name: Option<&str>,
    value: Option<&Value>,
) -> Option<Value> {
    let resolved = resolve_tern_mcp_tool_id(tool_name)?;
    let compact = compact_dynamic_tool_output(value);
    let failed = compact
        .as_ref()
        .is_some_and(|compact| compact.get("isError") == Some(&Value::Bool(true)));
    if resolved == "preview_recording_stop"
        && !failed
        && let Some(recording_id) = preview_recording_id_from_tool_item(Some(resolved), value)
    {
        let mut output = match compact {
            Some(Value::Object(compact)) => compact,
            _ => Map::new(),
        };
        output.insert("id".to_owned(), Value::String(recording_id));
        return Some(Value::Object(output));
    }
    compact
}

/// `mcpAppFromToolItem`: the app reference, only when its server and tool name the item, so a
/// tool cannot impersonate another app source.
pub fn mcp_app_from_tool_item(tool_name: Option<&str>, output: Option<&Value>) -> Option<Value> {
    let compact = compact_dynamic_tool_output(output)?;
    let app = compact.get(MCP_APP_OUTPUT_KEY)?;
    let server = app["server"].as_str().unwrap_or_default();
    let tool = app["tool"].as_str().unwrap_or_default();
    let name = tool_name?;
    (name == format!("{server}.{tool}") || name == claude_mcp_tool_name(server, tool))
        .then(|| app.clone())
}

#[expect(
    clippy::expect_used,
    reason = "the fixed expression consists of literal alternatives with ASCII case folding"
)]
static FAILURE_HINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i-u)enoent|no such|no files found|not found|commandnotfound|not recognized|cannot (?:find path|be found)|exit",
    )
    .expect("the pattern compiles")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed expression consists of literal alternatives with ASCII case folding"
)]
static FAILURE_NEEDLES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i-u)file not found|no files found|enoent|no such file|commandnotfoundexception|command not found|is not recognized as the name of a cmdlet|a parameter cannot be found that matches parameter name",
    )
    .expect("the pattern compiles")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed expression is a literal phrase with ASCII case folding"
)]
static CANNOT_FIND_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i-u)cannot find path").expect("the pattern compiles"));
#[expect(
    clippy::expect_used,
    reason = "the fixed expression is a literal phrase with ASCII case folding"
)]
static DOES_NOT_EXIST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i-u)because it does not exist").expect("the pattern compiles"));
#[expect(
    clippy::expect_used,
    reason = "the fixed expression is a literal phrase with ASCII case folding"
)]
static NOT_RECOGNIZED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i-u)is not recognized").expect("the pattern compiles"));
#[expect(
    clippy::expect_used,
    reason = "the fixed expression is a literal phrase with ASCII case folding"
)]
static THE_TERM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i-u)the term '").expect("the pattern compiles"));
// JavaScript's `\s` holds its Unicode white space; `\d`, `\b` and case folding without the `u`
// flag are ASCII.
#[expect(
    clippy::expect_used,
    reason = "the fixed expression uses the checked-in whitespace class outside other classes, then a positive ASCII exit code"
)]
static EXITED_WITH_CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i-u:exit(?:ed)? with exit code){}+(?-u:[1-9][0-9]*)",
        space()
    ))
    .expect("the pattern compiles")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed expression uses the checked-in whitespace class outside other classes, then a positive ASCII exit code and word boundary"
)]
static EXIT_CODE: LazyLock<Regex> = LazyLock::new(|| {
    let s = space();
    Regex::new(&format!(
        r"(?i-u:exit code){s}*(?::|{s}){s}*(?-u:[1-9][0-9]*\b)"
    ))
    .expect("the pattern compiles")
});

/// `toolOutputIndicatesFailure`: some providers report completion even when a command's output
/// describes a failure.
pub fn tool_output_indicates_failure(text: &str) -> bool {
    FAILURE_HINT.is_match(text)
        && (FAILURE_NEEDLES.is_match(text)
            || (CANNOT_FIND_PATH.is_match(text) && DOES_NOT_EXIST.is_match(text))
            || (NOT_RECOGNIZED.is_match(text) && THE_TERM.is_match(text))
            || EXITED_WITH_CODE.is_match(text)
            || EXIT_CODE.is_match(text))
}

/// `commandIndicatesFailure`: whether a command failed. A reported exit code outranks text in
/// its output.
pub fn command_indicates_failure(
    exit_code: Option<f64>,
    output_indicates_failure: Option<bool>,
    output: Option<&str>,
) -> bool {
    if let Some(code) = exit_code {
        return code != 0.0;
    }
    output_indicates_failure == Some(true)
        || output.is_some_and(|output| tool_output_indicates_failure(utf16_prefix(output, 32_768)))
}
