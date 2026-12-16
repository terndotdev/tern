//! The references a tool's output may carry to a file the thread renders: an HTML page
//! (`readHtmlRenderReference` in `packages/shared/src/htmlRender.ts`) and an MCP app
//! (`readMcpAppReference` and `claudeMcpToolName` in `packages/shared/src/mcpApp.ts`).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::js::{js_trim, utf16_len, utf16_prefix};

/// `HTML_RENDER_TOOL_NAME`: tern's tool that shows an HTML page in the thread.
pub const HTML_RENDER_TOOL_NAME: &str = "html_render";
/// `MCP_APP_OUTPUT_KEY`: where a tool's output names the MCP app it rendered.
pub const MCP_APP_OUTPUT_KEY: &str = "ternMcpApp";
/// The name it had before, which stored items still use.
const FORMER_MCP_APP_OUTPUT_KEY: &str = "t3McpApp";

/// The MCP app a tool's output names, under either key.
pub fn mcp_app_entry(output: &Map<String, Value>) -> Option<&Value> {
    output
        .get(MCP_APP_OUTPUT_KEY)
        .or_else(|| output.get(FORMER_MCP_APP_OUTPUT_KEY))
}
/// `MCP_APP_RESOURCE_SCHEME`.
pub const MCP_APP_RESOURCE_SCHEME: &str = "ui://";

const HTML_RENDER_MIN_HEIGHT: f64 = 80.0;
const HTML_RENDER_MAX_HEIGHT: f64 = 2000.0;
const HTML_RENDER_MAX_TITLE_LENGTH: usize = 200;
const MAX_MEASURED_HEIGHTS: usize = 24;
const MAX_DOMAINS: usize = 32;
const MAX_DOMAIN_LENGTH: usize = 256;
const MAX_NAME_LENGTH: usize = 256;
const MAX_RESOURCE_URI_LENGTH: usize = 4096;

/// `Math.round`, which rounds halves up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `clampHtmlRenderHeight`, as JavaScript prints the number.
fn clamp_height(height: f64) -> Value {
    let clamped = js_round(height).clamp(HTML_RENDER_MIN_HEIGHT, HTML_RENDER_MAX_HEIGHT);
    Value::from(clamped as i64)
}

/// `readMeasuredHeights`: every entry valid, sorted by width, or none.
fn measured_heights(value: Option<&Value>) -> Option<Value> {
    let entries = value?.as_array()?;
    if entries.is_empty() || entries.len() > MAX_MEASURED_HEIGHTS {
        return None;
    }
    let mut heights: Vec<(f64, Value)> = Vec::with_capacity(entries.len());
    for entry in entries {
        let pair = entry.as_array().filter(|pair| pair.len() == 2)?;
        let width = pair[0]
            .as_f64()
            .filter(|width| width.fract() == 0.0 && *width >= 1.0 && *width <= 10_000.0)?;
        let height = pair[1].as_f64().filter(|height| height.is_finite())?;
        heights.push((width, clamp_height(height)));
    }
    // `Array.prototype.sort` is stable, as `sort_by` is.
    heights.sort_by(|left, right| left.0.total_cmp(&right.0));
    Some(Value::Array(
        heights
            .into_iter()
            .map(|(width, height)| Value::Array(vec![Value::from(width as i64), height]))
            .collect(),
    ))
}

/// `readHtmlRenderReference`: `{attachmentId, title, height, heights?}`, with the title trimmed
/// and cut to 200 units and the heights clamped.
pub fn read_html_render_reference(value: &Value) -> Option<Value> {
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
    let title = utf16_prefix(js_trim(title), HTML_RENDER_MAX_TITLE_LENGTH);
    let mut render = Map::new();
    render.insert("attachmentId".to_owned(), attachment_id.into());
    render.insert(
        "title".to_owned(),
        if title.is_empty() { "HTML" } else { title }.into(),
    );
    render.insert("height".to_owned(), clamp_height(height));
    if let Some(heights) = measured_heights(object.get("heights")) {
        render.insert("heights".to_owned(), heights);
    }
    Some(Value::Object(render))
}

/// `DOMAIN_PATTERN`: a scheme-qualified origin, with an optional `*.` subdomain wildcard.
fn is_domain(domain: &str) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed expression uses literal schemes, escaped dots and a wildcard, and ASCII classes for hosts and bounded ports"
    )]
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i-u)^(?:https?|wss?)://(?:\*\.)?[a-z0-9-]+(?:\.[a-z0-9-]+)*(?::[0-9]{1,5})?$",
        )
        .expect("the pattern compiles")
    });
    PATTERN.is_match(domain)
}

/// `boundedName`.
fn bounded_name<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|name| !js_trim(name).is_empty() && utf16_len(name) <= MAX_NAME_LENGTH)
}

/// `readMcpAppReference`: `{attachmentId, server, tool, resourceUri, csp?, permissions?,
/// prefersBorder?}`, keeping only well-formed origins and known permissions.
pub fn read_mcp_app_reference(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let attachment_id = bounded_name(object, "attachmentId")?;
    let server = bounded_name(object, "server")?;
    let tool = bounded_name(object, "tool")?;
    let resource_uri = object
        .get("resourceUri")
        .and_then(Value::as_str)
        .filter(|uri| {
            utf16_len(uri) <= MAX_RESOURCE_URI_LENGTH && uri.starts_with(MCP_APP_RESOURCE_SCHEME)
        })?;
    let mut app = Map::new();
    app.insert("attachmentId".to_owned(), attachment_id.into());
    app.insert("server".to_owned(), server.into());
    app.insert("tool".to_owned(), tool.into());
    app.insert("resourceUri".to_owned(), resource_uri.into());
    if let Some(csp) = object.get("csp").and_then(Value::as_object) {
        let mut read = Map::new();
        for key in [
            "connectDomains",
            "resourceDomains",
            "frameDomains",
            "baseUriDomains",
        ] {
            let Some(Value::Array(domains)) = csp.get(key) else {
                continue;
            };
            let domains: Vec<Value> = domains
                .iter()
                .filter(|domain| {
                    domain.as_str().is_some_and(|domain| {
                        utf16_len(domain) <= MAX_DOMAIN_LENGTH && is_domain(domain)
                    })
                })
                .take(MAX_DOMAINS)
                .cloned()
                .collect();
            if !domains.is_empty() {
                read.insert(key.to_owned(), Value::Array(domains));
            }
        }
        if !read.is_empty() {
            app.insert("csp".to_owned(), Value::Object(read));
        }
    }
    if let Some(permissions) = object.get("permissions").and_then(Value::as_object) {
        let mut read = Map::new();
        for key in ["camera", "microphone", "geolocation", "clipboardWrite"] {
            if permissions.get(key).is_some_and(Value::is_object) {
                read.insert(key.to_owned(), Value::Object(Map::new()));
            }
        }
        if !read.is_empty() {
            app.insert("permissions".to_owned(), Value::Object(read));
        }
    }
    if let Some(Value::Bool(prefers)) = object.get("prefersBorder") {
        app.insert("prefersBorder".to_owned(), Value::Bool(*prefers));
    }
    Some(Value::Object(app))
}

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
pub fn claude_mcp_tool_name(server: &str, tool: &str) -> String {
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
