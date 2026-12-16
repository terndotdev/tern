//! How an MCP tool call from another server reads in the timeline: its title, its server's logo
//! and the integration it belongs to. Ported from
//! `packages/provider-core/src/server/mcpToolPresentation.ts`.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::js::{DOT, collapse_space, js_trim, utf16_len};
use crate::tern_mcp_tools::resolve_tern_mcp_tool_definition;

const DEFAULT_MAX_LENGTH: usize = 160;
const MAX_URL_LENGTH: usize = 4096;

/// `normalizeMcpText(value, maxLength)`: the text trimmed with its white space collapsed, when
/// some is left and it fits.
pub fn normalize_mcp_text(value: Option<&Value>, max_length: usize) -> Option<String> {
    let text = collapse_space(js_trim(value?.as_str()?));
    (!text.is_empty() && utf16_len(&text) <= max_length).then_some(text)
}

/// `normalizeMcpHttpUrl`: an `http:` or `https:` URL as `URL.href` writes it, when it fits.
pub fn normalize_mcp_http_url(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    if utf16_len(text) > MAX_URL_LENGTH {
        return None;
    }
    let url = url::Url::parse(text).ok()?;
    let href = url.as_str();
    (matches!(url.scheme(), "https" | "http") && utf16_len(href) <= MAX_URL_LENGTH)
        .then(|| href.to_owned())
}

static QUALIFIED: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(
        clippy::expect_used,
        reason = "the fixed MCP name expression repeats DOT, a complete negated line-terminator class, in two captures"
    )]
    let compiled =
        Regex::new(&format!(r"^(?i-u:mcp)__({DOT}+?)__({DOT}+)$")).expect("the pattern compiles");
    compiled
});

/// `[_-]+` as one space.
fn spaced(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_run = false;
    for c in text.chars() {
        if c == '_' || c == '-' {
            if !in_run {
                out.push(' ');
            }
            in_run = true;
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out
}

/// A key `??` would pass over: missing or `null`.
fn present<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    object.get(key).filter(|value| !value.is_null())
}

/// `mcpToolPresentation`: `{title?, toolIcon?, toolSource?}` for a call to another MCP server's
/// tool, from the call's `toolName`, `serverName`, `title`, `serverDisplayName`, `iconUrl`,
/// `iconUrlDark` and `source`. Empty for tern's own tools, which present themselves.
pub fn mcp_tool_presentation(input: &Value) -> Value {
    let empty = Map::new();
    let input = input.as_object().unwrap_or(&empty);
    // `typeof source === "object"`, which arrays pass too; they hold none of its keys.
    let source = input.get("source").and_then(Value::as_object);
    let source_field = |key: &str| source.and_then(|source| source.get(key));
    let tool_name = input.get("toolName");
    let qualified = tool_name
        .and_then(Value::as_str)
        .and_then(|name| QUALIFIED.captures(name));
    let qualified_part = |index: usize| {
        qualified
            .as_ref()
            .and_then(|captures| captures.get(index))
            .map(|part| Value::String(part.as_str().to_owned()))
    };
    let server_value = present(input, "serverName")
        .cloned()
        .or_else(|| qualified_part(1))
        .or_else(|| input.get("serverDisplayName").cloned());
    let server = normalize_mcp_text(server_value.as_ref(), DEFAULT_MAX_LENGTH);
    let tool_value = qualified_part(2).or_else(|| tool_name.cloned());
    let tool = normalize_mcp_text(tool_value.as_ref(), DEFAULT_MAX_LENGTH);
    if let (Some(server), Some(tool)) = (&server, &tool)
        && resolve_tern_mcp_tool_definition(Some(&format!("{server}.{tool}")), None).is_some()
    {
        return Value::Object(Map::new());
    }
    let title = normalize_mcp_text(input.get("title"), DEFAULT_MAX_LENGTH).or_else(|| {
        match (&server, &tool) {
            (Some(_), Some(tool)) => {
                normalize_mcp_text(Some(&Value::String(spaced(tool))), DEFAULT_MAX_LENGTH)
            }
            _ => None,
        }
    });
    let mut presentation = Map::new();
    let Some(server) = server else {
        if let Some(title) = title {
            presentation.insert("title".to_owned(), title.into());
        }
        return Value::Object(presentation);
    };
    let name = normalize_mcp_text(input.get("serverDisplayName"), DEFAULT_MAX_LENGTH)
        .or_else(|| normalize_mcp_text(source_field("name"), DEFAULT_MAX_LENGTH))
        .or_else(|| normalize_mcp_text(Some(&Value::String(spaced(&server))), DEFAULT_MAX_LENGTH))
        .unwrap_or_else(|| server.clone());
    let logo_url = normalize_mcp_http_url(input.get("iconUrl"))
        .or_else(|| normalize_mcp_http_url(source_field("logoUrl")));
    let logo_url_dark = normalize_mcp_http_url(input.get("iconUrlDark"))
        .or_else(|| normalize_mcp_http_url(source_field("logoUrlDark")));
    let icon = logo_url.map(|logo_url| {
        let mut icon = Map::new();
        icon.insert("_tag".to_owned(), "themed-logo".into());
        icon.insert("logoUrl".to_owned(), logo_url.into());
        if let Some(logo_url_dark) = logo_url_dark {
            icon.insert("logoUrlDark".to_owned(), logo_url_dark.into());
        }
        Value::Object(icon)
    });
    if let Some(title) = title {
        presentation.insert("title".to_owned(), title.into());
    }
    if let Some(icon) = &icon {
        presentation.insert("toolIcon".to_owned(), icon.clone());
    }
    let mut tool_source = Map::new();
    tool_source.insert(
        "key".to_owned(),
        format!("mcp:{}", server.to_lowercase()).into(),
    );
    tool_source.insert("name".to_owned(), name.into());
    tool_source.insert("kind".to_owned(), "integration".into());
    if let Some(icon) = icon {
        tool_source.insert("icon".to_owned(), icon);
    }
    presentation.insert("toolSource".to_owned(), Value::Object(tool_source));
    Value::Object(presentation)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn ignores_an_invalid_logo() {
        for icon_url in [
            "javascript:alert(1)".to_owned(),
            "file:///tmp/logo.png".to_owned(),
            "not a URL".to_owned(),
            format!("https://example.com/{}", "x".repeat(4096)),
        ] {
            assert_eq!(
                mcp_tool_presentation(&json!({
                    "serverName": "weather",
                    "toolName": "get_weather",
                    "iconUrl": icon_url,
                    "title": "x".repeat(161),
                })),
                json!({
                    "title": "get weather",
                    "toolSource": { "key": "mcp:weather", "name": "weather", "kind": "integration" },
                })
            );
        }
    }

    #[test]
    fn reads_the_server_from_a_claude_name_and_keeps_a_valid_logo() {
        assert_eq!(
            mcp_tool_presentation(&json!({
                "toolName": "mcp__Linear-App__create_issue",
                "iconUrl": "https://linear.app/logo.png",
                "source": { "name": "Linear", "logoUrlDark": "https://linear.app/dark.png" },
            }))
            .to_string(),
            json!({
                "title": "create issue",
                "toolIcon": { "_tag": "themed-logo", "logoUrl": "https://linear.app/logo.png", "logoUrlDark": "https://linear.app/dark.png" },
                "toolSource": {
                    "key": "mcp:linear-app",
                    "name": "Linear",
                    "kind": "integration",
                    "icon": { "_tag": "themed-logo", "logoUrl": "https://linear.app/logo.png", "logoUrlDark": "https://linear.app/dark.png" },
                },
            })
            .to_string()
        );
    }

    #[test]
    fn leaves_terns_own_tools_and_bare_names_to_present_themselves() {
        assert_eq!(
            mcp_tool_presentation(&json!({ "toolName": "mcp__tern__html_render" })),
            json!({})
        );
        assert_eq!(
            mcp_tool_presentation(&json!({ "toolName": "Read" })),
            json!({})
        );
        assert_eq!(
            mcp_tool_presentation(&json!({ "toolName": "Read", "title": " Read  a file " })),
            json!({ "title": "Read a file" })
        );
    }
}
