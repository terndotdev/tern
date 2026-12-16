//! What a tool call shows when opened: its input as named fields, and its
//! result as text, with an MCP result's text blocks read out of their JSON.
//!
//! Ported from `toolCallLines`, `turnItemOutputText` and the helpers beside
//! them in `upstream/packages/client-runtime/src/work-log/itemDetail.ts`,
//! and from `compactDynamicToolOutput`, `mcpAppFromToolItem` and
//! `mcpToolResultOutput` in `upstream/packages/shared/src/toolOutput.ts`.
//! tern shows no image previews, so an image block reads `[image]`.

use serde_json::{Map, Value};

/// How deep text blocks may nest before they stop counting as text.
const MAX_TEXT_BLOCK_DEPTH: usize = 4;

/// What a tool call was given.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ToolInput {
    #[default]
    None,
    /// An object's fields in order, each value as text.
    Fields(Vec<(String, String)>),
    /// Anything else, as text.
    Text(String),
}

/// A tool call's input as upstream lists it: an object field by field,
/// anything else as its text.
pub fn input(value: Option<&Value>) -> ToolInput {
    let Some(value) = value else {
        return ToolInput::None;
    };
    if let Value::Object(fields) = value
        && !is_summarized(value)
    {
        let fields: Vec<(String, String)> = fields
            .iter()
            .map(|(key, value)| {
                let text = match value {
                    Value::String(text) if !text.is_empty() => text.clone(),
                    // An empty string or null can be the point of a call, so it shows.
                    value => value.to_string(),
                };
                (key.clone(), text)
            })
            .collect();
        return if fields.is_empty() {
            ToolInput::None
        } else {
            ToolInput::Fields(fields)
        };
    }
    format_value(value).map_or(ToolInput::None, ToolInput::Text)
}

/// Whether the stream sent a summary of the input in its place, which
/// fetching the item replaces.
pub fn is_summarized(value: &Value) -> bool {
    value.get("truncated") == Some(&Value::Bool(true))
        && value.get("summary").is_some_and(Value::is_string)
}

/// A tool call's result as text, or `None` when it has none to show. An MCP
/// app's result is read from beside the app.
pub fn output(value: Option<&Value>) -> Option<String> {
    let value = value?;
    match value {
        Value::Object(fields)
            if MCP_APP_KEYS.iter().any(|key| fields.contains_key(*key))
                && fields.contains_key("result") =>
        {
            match &fields["result"] {
                Value::Object(result) => format_value(&mcp_result_output(result)),
                result => format_value(result),
            }
        }
        value => format_value(value),
    }
}

/// What an MCP result shows: its structured content when it has some,
/// else its content blocks.
fn mcp_result_output(result: &Map<String, Value>) -> Value {
    let structured = result.get("structuredContent").filter(|value| match value {
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
        Value::Null => false,
        _ => true,
    });
    let content = result.get("content").cloned().unwrap_or(Value::Null);
    match structured {
        Some(structured) if has_images(&content) => serde_json::json!({
            "content": content,
            "structuredContent": structured,
        }),
        Some(structured) => structured.clone(),
        None => content,
    }
}

fn has_images(content: &Value) -> bool {
    let blocks: &[Value] = match content {
        Value::Array(blocks) => blocks,
        Value::Object(fields) => match fields.get("content") {
            Some(Value::Array(blocks)) => blocks,
            _ => std::slice::from_ref(content),
        },
        _ => std::slice::from_ref(content),
    };
    blocks.iter().any(is_image)
}

/// A raster image block of a type a provider accepts.
fn is_image(block: &Value) -> bool {
    if block.get("type").and_then(Value::as_str) != Some("image") {
        return false;
    }
    let mime = match block.get("source") {
        Some(source) if source.get("type").and_then(Value::as_str) != Some("base64") => {
            return false;
        }
        Some(source) => source.get("media_type"),
        None => block.get("mimeType"),
    };
    mime.and_then(Value::as_str).is_some_and(|mime| {
        matches!(
            mime.to_lowercase().as_str(),
            "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp"
        )
    })
}

/// `value` as text: text blocks joined, JSON in them indented, anything
/// else as indented JSON. `None` when nothing is left to show.
fn format_value(value: &Value) -> Option<String> {
    if value.is_null() {
        return None;
    }
    match text_from_blocks(value, 0) {
        Some(text) if text.trim().is_empty() => None,
        Some(text) => Some(pretty_json_text(&text)),
        None => format_json(value),
    }
}

fn text_from_blocks(value: &Value, depth: usize) -> Option<String> {
    if depth > MAX_TEXT_BLOCK_DEPTH {
        return None;
    }
    let fields = match value {
        Value::String(text) => return Some(text.clone()),
        Value::Array(blocks) => {
            let parts: Option<Vec<String>> = blocks
                .iter()
                .map(|block| text_from_blocks(block, depth + 1))
                .collect();
            return parts.map(|parts| {
                parts
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n")
            });
        }
        Value::Object(fields) => fields,
        _ => return None,
    };
    let kind = fields.get("type").and_then(Value::as_str);
    match kind {
        Some("text") => {
            if let Some(text) = fields.get("text").and_then(Value::as_str) {
                return Some(text.to_owned());
            }
        }
        // ACP tool calls wrap each content block in a `content` entry.
        Some("content") => {
            if let Some(content @ Value::Object(_)) = fields.get("content") {
                return text_from_blocks(content, depth + 1);
            }
        }
        Some("image") => return Some("[image]".to_owned()),
        Some("resource_link") => {
            if let Some(uri) = fields.get("uri").and_then(Value::as_str) {
                return Some(uri.to_owned());
            }
        }
        Some("resource") => {
            if let Some(Value::Object(resource)) = fields.get("resource") {
                if let Some(text) = resource.get("text").and_then(Value::as_str) {
                    return Some(text.to_owned());
                }
                if let Some(uri) = resource.get("uri").and_then(Value::as_str) {
                    return Some(uri.to_owned());
                }
            }
        }
        _ => {}
    }
    let keys: Vec<&str> = fields
        .keys()
        .map(String::as_str)
        .filter(|key| *key != "isError" && *key != "is_error")
        .collect();
    if keys == ["content"] {
        return text_from_blocks(&fields["content"], depth + 1);
    }
    if keys.len() == 2 && keys.contains(&"content") && keys.contains(&"structuredContent") {
        let content = &fields["content"];
        let text = text_from_blocks(content, depth + 1);
        let images: Vec<Value> = match content {
            Value::Array(blocks) => blocks
                .iter()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("image"))
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        let structured = format_json(&fields["structuredContent"]);
        let text_is_blank = text.as_deref().is_none_or(|text| text.trim().is_empty());
        if let Some(structured) = structured
            && (!images.is_empty() || text_is_blank)
        {
            let markers = text_from_blocks(&Value::Array(images), depth + 1);
            return Some(
                [Some(structured), markers]
                    .into_iter()
                    .flatten()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        return text;
    }
    None
}

/// `value` as indented JSON, or `None` for nothing, a blank string or an
/// empty object or list.
fn format_json(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) if text.trim().is_empty() => None,
        Value::Array(items) if items.is_empty() => None,
        Value::Object(fields) if fields.is_empty() => None,
        value => serde_json::to_string_pretty(value).ok(),
    }
}

/// Text that is JSON, or JSON lines, indented; any other text as it is.
fn pretty_json_text(text: &str) -> String {
    let trimmed = text.trim();
    if !trimmed.starts_with(['[', '{']) {
        return text.to_owned();
    }
    if let Ok(whole) = serde_json::from_str::<Value>(trimmed) {
        return if has_lossy_number(trimmed) {
            text.to_owned()
        } else {
            serde_json::to_string_pretty(&whole).unwrap_or_else(|_| text.to_owned())
        };
    }
    let documents: Option<Vec<Value>> = trimmed
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line.trim()).ok())
        .collect();
    match documents {
        Some(documents) if !has_lossy_number(trimmed) => documents
            .iter()
            .map(|document| serde_json::to_string_pretty(document).unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => text.to_owned(),
    }
}

/// Whether reformatting `json` would change a number: one too large to be
/// exact, too large to hold, or so small it reads as zero.
fn has_lossy_number(json: &str) -> bool {
    let bytes = json.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => {
                index += 1;
                while index < bytes.len() && bytes[index] != b'"' {
                    index += if bytes[index] == b'\\' { 2 } else { 1 };
                }
                index += 1;
            }
            b'-' | b'0'..=b'9' => {
                let start = index;
                index += 1;
                while index < bytes.len()
                    && matches!(bytes[index], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
                {
                    index += 1;
                }
                let token = &json[start..index];
                let mantissa = token.split(['e', 'E']).next().unwrap_or(token);
                let Ok(value) = token.parse::<f64>() else {
                    continue;
                };
                const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
                if !value.is_finite()
                    || (value.fract() == 0.0 && value.abs() > MAX_SAFE)
                    || (value == 0.0 && mantissa.bytes().any(|byte| matches!(byte, b'1'..=b'9')))
                {
                    return true;
                }
            }
            _ => index += 1,
        }
    }
    false
}

/// The key a tool's output keeps an MCP app under, beside its result.
/// Items stored before tern named it have the second.
const MCP_APP_KEYS: [&str; 2] = ["ternMcpApp", "t3McpApp"];

/// The MCP app a tool call returned, an interactive page upstream shows in
/// the conversation. Only an app of the tool that made the call counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpApp {
    pub server: String,
    pub tool: String,
}

/// The MCP app in a tool call's output, if any.
pub fn mcp_app(tool_name: Option<&str>, output: Option<&Value>) -> Option<McpApp> {
    let mut budget = Budget::default();
    let data = read_result(output?, &mut budget, 0).data?;
    if budget.exceeded {
        return None;
    }
    let app = MCP_APP_KEYS.iter().find_map(|key| data.get(*key))?;
    let name = |key: &str| {
        app.get(key)
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty() && name.len() <= 256)
    };
    let (server, tool) = (name("server")?, name("tool")?);
    name("attachmentId")?;
    let uri = app.get("resourceUri").and_then(Value::as_str)?;
    if uri.len() > 4096 || !uri.starts_with("ui://") {
        return None;
    }
    let tool_name = tool_name?;
    (tool_name == format!("{server}.{tool}")
        || tool_name == crate::mcp::claude_tool_name(server, tool))
    .then(|| McpApp {
        server: server.to_owned(),
        tool: tool.to_owned(),
    })
}

/// A page an agent showed in the conversation with `html_render`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HtmlPage<'a> {
    /// The attachment that holds the page.
    pub attachment: &'a str,
    pub title: &'a str,
    /// How tall the agent found it, in CSS pixels, until it is measured.
    pub height: f32,
}

/// The least and the most a page is given until it is measured.
const PAGE_HEIGHTS: (f64, f64) = (80., 2_000.);

/// The page a finished call to `html_render` showed. The stream sends what
/// names the page with the call, so nothing is fetched for it.
pub fn html_page<'a>(tool_name: Option<&str>, output: Option<&'a Value>) -> Option<HtmlPage<'a>> {
    if crate::own_tools::tool(tool_name?) != Some("html_render") {
        return None;
    }
    let output = output?;
    if output.get("isError") == Some(&Value::Bool(true)) {
        return None;
    }
    let page = output.get("htmlRender")?;
    let attachment = page.get("attachmentId")?.as_str()?;
    let title = page.get("title")?.as_str()?.trim();
    let height = page.get("height")?.as_f64()?;
    (!attachment.is_empty() && attachment.len() <= 256).then_some(HtmlPage {
        attachment,
        title,
        height: height.clamp(PAGE_HEIGHTS.0, PAGE_HEIGHTS.1) as f32,
    })
}

/// How much of an output reading it may parse.
struct Budget {
    bytes: usize,
    nodes: usize,
    exceeded: bool,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            bytes: 16_384,
            nodes: 128,
            exceeded: false,
        }
    }
}

fn read_result<'a>(value: &'a Value, budget: &mut Budget, depth: usize) -> Read<'a> {
    use std::borrow::Cow;
    if depth > 4 || budget.nodes == 0 {
        budget.exceeded = true;
        return Read::default();
    }
    budget.nodes -= 1;
    match value {
        Value::String(text) => {
            if text.len() > budget.bytes {
                budget.exceeded = true;
                return Read::default();
            }
            budget.bytes -= text.len();
            match serde_json::from_str::<Value>(text) {
                Ok(parsed) => {
                    let read = read_result(&parsed, budget, depth + 1);
                    Read {
                        data: read.data.map(|data| Cow::Owned(data.into_owned())),
                    }
                }
                Err(_) => Read::default(),
            }
        }
        Value::Array(blocks) => {
            if blocks.len() > 32 {
                budget.exceeded = true;
                return Read::default();
            }
            let mut data = None;
            for block in blocks {
                let text = block.get("text");
                let inner = match text {
                    Some(text @ Value::Object(fields)) => fields.get("text").unwrap_or(text),
                    Some(text) => text,
                    None => &Value::Null,
                };
                let read = read_result(inner, budget, depth + 1);
                if data.is_none() {
                    data = read.data;
                }
                if budget.exceeded {
                    break;
                }
            }
            Read { data }
        }
        Value::Object(fields) => {
            match fields
                .get("structuredContent")
                .filter(|value| !value.is_null())
                .or_else(|| fields.get("content").filter(|value| !value.is_null()))
            {
                Some(content) => read_result(content, budget, depth + 1),
                None => Read {
                    data: Some(Cow::Borrowed(value)),
                },
            }
        }
        _ => Read::default(),
    }
}

/// What reading an output found.
#[derive(Default)]
struct Read<'a> {
    data: Option<std::borrow::Cow<'a, Value>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_page_tern_showed_is_one() {
        let shown = json!({ "htmlRender": { "attachmentId": "a-html", "title": " Chart ", "height": 9000 } });
        let page = html_page(Some("mcp__tern__html_render"), Some(&shown)).unwrap();
        assert_eq!((page.title, page.height), ("Chart", 2_000.));
        assert_eq!(
            html_page(Some("mcp__other__html_render"), Some(&shown)),
            None
        );
        assert_eq!(
            html_page(Some("mcp__tern__html_preview"), Some(&shown)),
            None
        );
        let mut failed = shown;
        failed["isError"] = json!(true);
        assert_eq!(
            html_page(Some("mcp__tern__html_render"), Some(&failed)),
            None
        );
    }

    #[test]
    fn lists_an_object_input_field_by_field() {
        assert_eq!(
            input(Some(&json!({ "limit": 5, "query": "" }))),
            ToolInput::Fields(vec![
                ("limit".into(), "5".into()),
                ("query".into(), "\"\"".into()),
            ])
        );
        assert_eq!(input(Some(&json!({}))), ToolInput::None);
        assert_eq!(
            input(Some(&json!("ls -la"))),
            ToolInput::Text("ls -la".into())
        );
        assert_eq!(input(None), ToolInput::None);
        // A summary the stream sent in place of the input is not the input.
        let summary = json!({ "truncated": true, "summary": "{\"a\":" });
        assert!(is_summarized(&summary));
        assert_eq!(
            input(Some(&summary)),
            ToolInput::Text(serde_json::to_string_pretty(&summary).unwrap())
        );
    }

    #[test]
    fn reads_the_text_out_of_mcp_content() {
        let result = json!({
            "content": [
                { "type": "text", "text": "first" },
                { "type": "text", "text": "" },
                { "type": "resource_link", "uri": "file:///a.md" },
                { "type": "image", "mimeType": "image/png", "data": "AAAA" },
            ],
            "isError": false,
        });
        assert_eq!(
            output(Some(&result)).as_deref(),
            Some("first\nfile:///a.md\n[image]")
        );
        // ACP wraps each block.
        let acp = json!([{ "type": "content", "content": { "type": "text", "text": "hi" } }]);
        assert_eq!(output(Some(&acp)).as_deref(), Some("hi"));
    }

    #[test]
    fn indents_json_text_and_keeps_numbers_that_would_change() {
        let text = json!([{ "type": "text", "text": "{\"ok\":true}" }]);
        assert_eq!(output(Some(&text)).as_deref(), Some("{\n  \"ok\": true\n}"));
        let lines = json!("{\"a\":1}\n{\"b\":2}");
        assert_eq!(
            output(Some(&lines)).as_deref(),
            Some("{\n  \"a\": 1\n}\n\n{\n  \"b\": 2\n}")
        );
        let big = json!("{\"id\":12345678901234567890}");
        assert_eq!(
            output(Some(&big)).as_deref(),
            Some("{\"id\":12345678901234567890}")
        );
        let tiny = json!("[1e-400]");
        assert_eq!(output(Some(&tiny)).as_deref(), Some("[1e-400]"));
        assert_eq!(output(Some(&json!("   "))), None);
        assert_eq!(output(Some(&json!({}))), None);
    }

    #[test]
    fn prefers_structured_content_when_the_text_is_empty() {
        let result = json!({
            "content": [],
            "structuredContent": { "count": 2 },
        });
        assert_eq!(
            output(Some(&result)).as_deref(),
            Some("{\n  \"count\": 2\n}")
        );
        let both = json!({
            "content": [{ "type": "text", "text": "two" }],
            "structuredContent": { "count": 2 },
        });
        assert_eq!(output(Some(&both)).as_deref(), Some("two"));
    }

    fn app_output(server: &str, tool: &str) -> Value {
        json!({
            "t3McpApp": {
                "attachmentId": "a1",
                "server": server,
                "tool": tool,
                "resourceUri": "ui://view",
            },
            "result": {
                "content": [{ "type": "text", "text": "fallback" }],
                "structuredContent": { "points": [1, 2] },
            },
        })
    }

    #[test]
    fn finds_the_app_of_the_tool_that_made_the_call() {
        let output_value = app_output("charts", "show");
        let app = Some(McpApp {
            server: "charts".into(),
            tool: "show".into(),
        });
        assert_eq!(mcp_app(Some("mcp__charts__show"), Some(&output_value)), app);
        assert_eq!(mcp_app(Some("charts.show"), Some(&output_value)), app);
        // Another tool's app is not this call's.
        assert_eq!(
            mcp_app(Some("mcp__charts__other"), Some(&output_value)),
            None
        );
        let not_ui = json!({ "t3McpApp": {
            "attachmentId": "a1", "server": "charts", "tool": "show", "resourceUri": "https://x",
        }});
        assert_eq!(mcp_app(Some("charts.show"), Some(&not_ui)), None);
        assert_eq!(mcp_app(Some("charts.show"), None), None);
    }

    #[test]
    fn an_apps_result_shows_its_structured_content() {
        assert_eq!(
            output(Some(&app_output("charts", "show"))).as_deref(),
            Some("{\n  \"points\": [\n    1,\n    2\n  ]\n}")
        );
    }
}
