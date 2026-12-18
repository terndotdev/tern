//! What the wire keeps of a tool's output: `compactDynamicToolOutput` and
//! `commandIndicatesFailure` in `packages/shared/src/toolOutput.ts`, with the HTML render and
//! MCP app references they read (`htmlRender.ts`, `mcpApp.ts`).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::js;
use crate::turn_item::{
    FORMER_MCP_APP_OUTPUT_KEY, MCP_APP_OUTPUT_KEY, mcp_app_entry, mcp_app_reference,
};
use tern_server_wire::schema::{js_trim, utf16_len};

const MAX_PARSED_BYTES: usize = 16_384;
pub(crate) const MAX_METADATA_BYTES: usize = 8_192;
pub(crate) const MAX_ID_LENGTH: usize = 256;
pub(crate) const MAX_THREADS: usize = 100;
const MAX_PULL_REQUEST_ITEMS: usize = 100;
const MAX_CONTENT_BLOCKS: usize = 32;
const MAX_ENVELOPE_DEPTH: usize = 4;
const MAX_ENVELOPE_NODES: i64 = 128;
const SEND_TO_USER_MAX_LENGTH: usize = 4_000;
const TERMINAL_OUTPUT_MARKER: &str = "\nCommand output:\n";

struct Budget {
    remaining_bytes: usize,
    remaining_nodes: i64,
    exceeded: bool,
}

struct Envelope {
    data: Option<Map<String, Value>>,
    failed: bool,
}

const NOTHING: Envelope = Envelope {
    data: None,
    failed: false,
};

/// `readResult`.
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

/// `Number.isSafeInteger`, as the number JavaScript would print.
fn safe_integer(value: &Value) -> Option<Value> {
    let number = value.as_f64()?;
    (number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0)
        .then(|| Value::from(number as i64))
}

/// `readEntries`: all or nothing.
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

/// `compactDynamicToolOutput`.
pub fn compact_dynamic_tool_output(value: Option<&Value>) -> Option<Value> {
    let mut budget = Budget {
        remaining_bytes: MAX_PARSED_BYTES,
        remaining_nodes: MAX_ENVELOPE_NODES,
        exceeded: false,
    };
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
                output.insert(key.to_owned(), count);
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
                .map(|outcome| serde_json::json!({ "outcome": outcome }))
        });
        if let Some(guides) = guides {
            output.insert("guides".to_owned(), Value::Array(guides));
        }
        let checks = read_entries(data.get("checks"), |entry| match entry.get("rerun") {
            Some(Value::Bool(rerun)) => Some(serde_json::json!({ "rerun": rerun })),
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
        if let Some(render) = data.get("htmlRender").and_then(html_render_reference) {
            output.insert("htmlRender".to_owned(), render);
        }
        if let Some(app) = mcp_app_entry(data).and_then(mcp_app_reference) {
            output.insert(MCP_APP_OUTPUT_KEY.to_owned(), Value::Object(app));
        }
        let nested = data
            .get("thread")
            .and_then(Value::as_object)
            .and_then(|thread| bounded_id(thread.get("threadId")));
        if let Some(thread_id) = nested {
            output.insert(
                "thread".to_owned(),
                serde_json::json!({ "threadId": thread_id }),
            );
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
                output.shift_remove("threadId");
                output.shift_remove("status");
            }
        }
    }
    let oversized = |output: &Map<String, Value>| js::object_bytes(output) > MAX_METADATA_BYTES;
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

const HTML_RENDER_MIN_HEIGHT: f64 = 80.0;
const HTML_RENDER_MAX_HEIGHT: f64 = 2000.0;
const HTML_RENDER_MAX_TITLE_LENGTH: usize = 200;
const MAX_MEASURED_HEIGHTS: usize = 24;

/// `Math.round`, which rounds halves up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `clampHtmlRenderHeight`, as JavaScript prints the number.
fn clamp_height(height: f64) -> Value {
    let clamped = js_round(height).clamp(HTML_RENDER_MIN_HEIGHT, HTML_RENDER_MAX_HEIGHT);
    Value::from(clamped as i64)
}

/// `readMeasuredHeights`.
fn measured_heights(value: Option<&Value>) -> Option<Value> {
    let entries = value?.as_array()?;
    if entries.is_empty() || entries.len() > MAX_MEASURED_HEIGHTS {
        return None;
    }
    let mut heights: Vec<(f64, Value)> = Vec::new();
    for entry in entries {
        let pair = entry.as_array().filter(|pair| pair.len() == 2)?;
        let width = pair[0]
            .as_f64()
            .filter(|width| width.fract() == 0.0 && *width >= 1.0 && *width <= 10_000.0)?;
        let height = pair[1].as_f64().filter(|height| height.is_finite())?;
        heights.push((width, clamp_height(height)));
    }
    heights.sort_by(|left, right| left.0.total_cmp(&right.0));
    Some(Value::Array(
        heights
            .into_iter()
            .map(|(width, height)| Value::Array(vec![Value::from(width as i64), height]))
            .collect(),
    ))
}

/// `readHtmlRenderReference`.
fn html_render_reference(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let attachment_id = object
        .get("attachmentId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && utf16_len(id) <= 256)?;
    let title = object.get("title").and_then(Value::as_str)?;
    let height = object
        .get("height")
        .and_then(Value::as_f64)
        .filter(|height| height.is_finite())?;
    let mut units = 0;
    let title: String = js_trim(title)
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= HTML_RENDER_MAX_TITLE_LENGTH
        })
        .collect();
    let mut render = Map::new();
    render.insert("attachmentId".to_owned(), attachment_id.into());
    render.insert(
        "title".to_owned(),
        if title.is_empty() {
            "HTML".into()
        } else {
            title.into()
        },
    );
    render.insert("height".to_owned(), clamp_height(height));
    if let Some(heights) = measured_heights(object.get("heights")) {
        render.insert("heights".to_owned(), heights);
    }
    Some(Value::Object(render))
}

fn failure_pattern(source: &str) -> Regex {
    #[expect(
        clippy::expect_used,
        reason = "The eight command patterns below are literals or interpolate only the fixed JS_SPACE class"
    )]
    Regex::new(source).expect("the pattern compiles")
}

static FAILURE_HINT: LazyLock<Regex> = LazyLock::new(|| {
    failure_pattern(
        r"(?i-u)enoent|no such|no files found|not found|commandnotfound|not recognized|cannot (?:find path|be found)|exit",
    )
});
static FAILURE_NEEDLES: LazyLock<Regex> = LazyLock::new(|| {
    failure_pattern(
        r"(?i-u)file not found|no files found|enoent|no such file|commandnotfoundexception|command not found|is not recognized as the name of a cmdlet|a parameter cannot be found that matches parameter name",
    )
});
static CANNOT_FIND_PATH: LazyLock<Regex> =
    LazyLock::new(|| failure_pattern(r"(?i-u)cannot find path"));
static DOES_NOT_EXIST: LazyLock<Regex> =
    LazyLock::new(|| failure_pattern(r"(?i-u)because it does not exist"));
static NOT_RECOGNIZED: LazyLock<Regex> =
    LazyLock::new(|| failure_pattern(r"(?i-u)is not recognized"));
static THE_TERM: LazyLock<Regex> = LazyLock::new(|| failure_pattern(r"(?i-u)the term '"));
// JavaScript's `\s` holds its Unicode white space; `\d`, `\b` and case folding without the
// `u` flag are ASCII.
const JS_SPACE: &str = r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";
static EXITED_WITH_CODE: LazyLock<Regex> = LazyLock::new(|| {
    failure_pattern(&format!(
        r"(?i-u:exit(?:ed)? with exit code){JS_SPACE}+(?-u:[1-9][0-9]*)"
    ))
});
static EXIT_CODE: LazyLock<Regex> = LazyLock::new(|| {
    failure_pattern(&format!(
        r"(?i-u:exit code){JS_SPACE}*(?::|{JS_SPACE}){JS_SPACE}*(?-u:[1-9][0-9]*\b)"
    ))
});

/// `toolOutputIndicatesFailure`.
fn output_indicates_failure(text: &str) -> bool {
    FAILURE_HINT.is_match(text)
        && (FAILURE_NEEDLES.is_match(text)
            || (CANNOT_FIND_PATH.is_match(text) && DOES_NOT_EXIST.is_match(text))
            || (NOT_RECOGNIZED.is_match(text) && THE_TERM.is_match(text))
            || EXITED_WITH_CODE.is_match(text)
            || EXIT_CODE.is_match(text))
}

/// The first `units` UTF-16 units of `text`, as `String.prototype.slice` takes them. A pair
/// cut in half is left out, where JavaScript keeps its first half; none of the patterns can
/// match a lone surrogate.
fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut count = 0;
    for (at, c) in text.char_indices() {
        count += c.len_utf16();
        if count > units {
            return &text[..at];
        }
    }
    text
}

/// `commandIndicatesFailure` over a stored command item.
pub fn command_indicates_failure(item: &Map<String, Value>) -> bool {
    if let Some(code) = item.get("exitCode").filter(|code| !js::is_undefined(code)) {
        return code.as_f64() != Some(0.0);
    }
    item.get("outputIndicatesFailure") == Some(&Value::Bool(true))
        || item
            .get("output")
            .and_then(Value::as_str)
            .is_some_and(|output| output_indicates_failure(utf16_prefix(output, 32_768)))
}

/// `OPENCODE_CODE_MODE_TOOL_NAME`: OpenCode's code mode runs every tool through one.
const OPENCODE_CODE_MODE_TOOL_NAME: &str = "execute";

/// `claudeMcpToolNamePart`: each UTF-16 unit outside `[a-zA-Z0-9_-]` becomes `_`.
fn claude_mcp_tool_name_part(name: &str) -> String {
    name.chars()
        .flat_map(|c| {
            let kept = c.is_ascii_alphanumeric() || c == '_' || c == '-';
            let units = if kept { 1 } else { c.len_utf16() };
            std::iter::repeat_n(if kept { c } else { '_' }, units)
        })
        .collect()
}

/// `claudeMcpToolName`: Claude Code's `mcp__<server>__<tool>`, collapsing and trimming `_` in
/// `claude.ai ` connector names.
fn claude_mcp_tool_name(server: &str, tool: &str) -> String {
    let part = claude_mcp_tool_name_part(server);
    let server = if server.starts_with("claude.ai ") {
        let mut collapsed = String::with_capacity(part.len());
        for c in part.chars() {
            if !(c == '_' && collapsed.ends_with('_')) {
                collapsed.push(c);
            }
        }
        let collapsed = collapsed.strip_prefix('_').unwrap_or(&collapsed);
        collapsed.strip_suffix('_').unwrap_or(collapsed).to_owned()
    } else {
        part
    };
    format!("mcp__{server}__{}", claude_mcp_tool_name_part(tool))
}

/// The file an agent tool's item rendered for its thread, as `threadHtmlRenderAttachmentIds`
/// reads one item: `htmlRenderFromToolItem`, then `mcpAppFromToolItem`, then
/// `previewRecordingIdFromToolItem`. The caller keeps only the thread's own ids.
pub fn rendered_attachment_id(tool_name: Option<&str>, output: Option<&Value>) -> Option<String> {
    let tool = tool_name.and_then(crate::shell::tools::tern_tool_id);
    let compact = compact_dynamic_tool_output(output);
    let field = |key: &str| compact.as_ref().and_then(|compact| compact.get(key));
    let html_render = (tool_name == Some(OPENCODE_CODE_MODE_TOOL_NAME)
        || tool == Some("html_render"))
        && field("isError").is_none();
    if html_render
        && let Some(id) = field("htmlRender").and_then(|render| render["attachmentId"].as_str())
    {
        return Some(id.to_owned());
    }
    if let Some(app) = field(MCP_APP_OUTPUT_KEY)
        .or_else(|| field(FORMER_MCP_APP_OUTPUT_KEY))
        .and_then(Value::as_object)
    {
        let (server, tool) = (
            app["server"].as_str().unwrap_or_default(),
            app["tool"].as_str().unwrap_or_default(),
        );
        if tool_name.is_some_and(|name| {
            name == format!("{server}.{tool}") || name == claude_mcp_tool_name(server, tool)
        }) {
            return app["attachmentId"].as_str().map(str::to_owned);
        }
    }
    if tool != Some("preview_recording_stop") {
        return None;
    }
    let mut budget = Budget {
        remaining_bytes: MAX_PARSED_BYTES,
        remaining_nodes: MAX_ENVELOPE_NODES,
        exceeded: false,
    };
    let result = read_result(output, &mut budget, 0);
    if result.failed || budget.exceeded {
        return None;
    }
    bounded_id(result.data.as_ref().and_then(|data| data.get("id")))
}
