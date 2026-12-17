//! What Claude's tool calls are and what they returned, as upstream's `ClaudeAdapterV2.ts` reads
//! them: the call's kind, its input and output in the SDK's shapes, and the node and turn item
//! a call shows as (`buildToolCallArtifacts`).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};
use tern_server_provider::mcp_tool_presentation::mcp_tool_presentation;
use tern_server_provider::media_preview::is_workspace_image_preview_path;
use tern_server_provider::text_diff::{
    StructuredPatch, format_patch_file_headers_only, structured_patch,
};
use tern_server_provider::tool_activity::{
    dynamic_tool_title, format_read_tool_label, format_search_tool_label,
};
use tern_server_provider::tool_output::{mcp_tool_result_output, tool_output_images};
use tern_server_provider::{ids, schema};

use super::instance::DRIVER;

/// The kind of turn item a call shows as (`ClaudeToolItemType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemType {
    CommandExecution,
    FileChange,
    WebSearch,
    DynamicTool,
}

/// What a permission request for the call asks for (`ProviderRequestKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    Command,
    FileChange,
    FileRead,
}

/// `ClaudeToolClassification`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    pub normalized_name: String,
    pub item_type: ItemType,
    pub request_kind: RequestKind,
}

/// `normalizedClaudeToolName`.
fn normalized_name(tool_name: &str) -> String {
    tool_name
        .to_lowercase()
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '_' && *ch != '-')
        .collect()
}

/// `classifyClaudeNativeTool`.
pub fn classify(tool_name: &str) -> Classification {
    let normalized_name = normalized_name(tool_name);
    let (item_type, request_kind) = match normalized_name.as_str() {
        "bash" => (ItemType::CommandExecution, RequestKind::Command),
        "edit" | "multiedit" | "notebookedit" | "write" => {
            (ItemType::FileChange, RequestKind::FileChange)
        }
        "glob" | "grep" | "ls" | "read" => (ItemType::DynamicTool, RequestKind::FileRead),
        "webfetch" | "websearch" => (ItemType::WebSearch, RequestKind::Command),
        _ => (ItemType::DynamicTool, RequestKind::Command),
    };
    Classification {
        normalized_name,
        item_type,
        request_kind,
    }
}

/// `firstStringInputField`: the first of `keys` the input holds as nonblank text, trimmed.
pub fn first_string_field<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    let record = input.as_object()?;
    keys.iter().find_map(|key| {
        record
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

/// `jsonStringifyForTool`.
pub fn stringify(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        value => value.to_string(),
    }
}

/// `commandInputFromClaudeTool`.
fn command_input(tool_name: &str, input: &Value) -> String {
    first_string_field(input, &["command", "cmd", "script"])
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{tool_name}: {}", stringify(input)))
}

/// `fileNameFromClaudeTool`.
fn file_name(tool_name: &str, input: &Value) -> String {
    first_string_field(
        input,
        &["file_path", "notebook_path", "path", "filename", "fileName"],
    )
    .map(str::to_owned)
    .unwrap_or_else(|| format!("{tool_name} result"))
}

/// What a call returned (`ClaudeNativeToolOutput`).
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    None,
    /// A result block's `content`.
    ContentBlock(Value),
    /// The user frame's `tool_use_result`, with the block's content behind it.
    Structured {
        value: Value,
        fallback: Option<Value>,
    },
}

impl Output {
    /// `claudeNativeToolOutputValue`.
    pub fn value(&self) -> Option<Value> {
        match self {
            Self::None => None,
            Self::ContentBlock(value) => Some(value.clone()),
            Self::Structured { value, fallback } => {
                if tool_output_images(value).is_empty() {
                    mcp_tool_result_output(fallback.as_ref(), Some(value))
                } else {
                    Some(value.clone())
                }
            }
        }
    }

    /// `claudeNativeToolOutputText`.
    pub fn text(&self) -> String {
        self.value()
            .map(|value| stringify(&value))
            .unwrap_or_default()
    }

    /// `claudeFileChangeText`: an edit's structured patch as a diff.
    fn file_change_text(&self) -> String {
        let Self::Structured { value, .. } = self else {
            return self.text();
        };
        let Some(path) = value["filePath"].as_str() else {
            return self.text();
        };
        let Some(hunks) = structured_hunks(&value["structuredPatch"]) else {
            return self.text();
        };
        let patch = match value["content"].as_str() {
            Some(content) if hunks.is_empty() && value["type"] == "create" => {
                structured_patch("/dev/null", path, "", content, 4, None)
            }
            _ => Some(StructuredPatch {
                old_file_name: path.to_owned(),
                new_file_name: path.to_owned(),
                old_header: None,
                new_header: None,
                hunks,
            }),
        };
        match patch {
            Some(patch) if !patch.hunks.is_empty() => format_patch_file_headers_only(&patch),
            _ => String::new(),
        }
    }

    /// `claudeCommandOutputText`: stdout then stderr, on their own lines.
    fn command_text(&self) -> String {
        let value = self.value();
        if let Some(record) = value.as_ref().and_then(Value::as_object) {
            let stdout = record.get("stdout").and_then(Value::as_str);
            let stderr = record.get("stderr").and_then(Value::as_str);
            if stdout.is_some() || stderr.is_some() {
                let out = stdout.filter(|text| !text.trim().is_empty()).unwrap_or("");
                let err = stderr.filter(|text| !text.trim().is_empty()).unwrap_or("");
                // Claude trims each stream's trailing newline, so stderr may need one to start
                // its line.
                let text = if !out.is_empty() && !err.is_empty() && !out.ends_with('\n') {
                    format!("{out}\n{err}")
                } else {
                    format!("{out}{err}")
                };
                if !text.is_empty() {
                    return text;
                }
                return match self {
                    Self::Structured {
                        fallback: Some(fallback),
                        ..
                    } => subagent_result_text(&Self::ContentBlock(fallback.clone())),
                    _ => String::new(),
                };
            }
        }
        self.text()
    }
}

/// The SDK's `structuredPatch` hunks, when they have its shape.
fn structured_hunks(value: &Value) -> Option<Vec<tern_server_provider::text_diff::Hunk>> {
    value
        .as_array()?
        .iter()
        .map(|hunk| {
            let number = |name: &str| hunk[name].as_f64().map(|number| number as usize);
            Some(tern_server_provider::text_diff::Hunk {
                old_start: number("oldStart")?,
                old_lines: number("oldLines")?,
                new_start: number("newStart")?,
                new_lines: number("newLines")?,
                lines: hunk["lines"]
                    .as_array()?
                    .iter()
                    .map(|line| line.as_str().map(str::to_owned))
                    .collect::<Option<_>>()?,
            })
        })
        .collect()
}

#[expect(
    clippy::unwrap_used,
    reason = "the fixed short regex uses supported syntax"
)]
static TOOLS_USED_NOTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*<tools-used-before-summary>[^<]*</tools-used-before-summary>\s*").unwrap()
});
#[expect(
    clippy::unwrap_used,
    reason = "the fixed short regex uses supported syntax"
)]
static HAND_BACK_FRAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\[Subagent hand-back\] The text below is the final report of a subagent [^\n]* The report follows:\n").unwrap()
});
#[expect(
    clippy::unwrap_used,
    reason = "the fixed short regex uses supported syntax"
)]
static USAGE_TRAILER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\n)<usage>[^<]*</usage>\s*$").unwrap());
/// `CLAUDE_AGENT_ID_TRAILER` without its backreference, which [`strip_agent_id_trailer`] checks.
#[expect(
    clippy::unwrap_used,
    reason = "the fixed short regex uses supported syntax"
)]
static AGENT_ID_TRAILER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|\n)agentId: ([\w-]+) \(use SendMessage with to: '([\w-]+)'[^\n]*\)\s*$")
        .unwrap()
});
#[expect(
    clippy::unwrap_used,
    reason = "the fixed short regex uses supported syntax"
)]
static INDENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^ {2}").unwrap());

fn strip_agent_id_trailer(text: &str) -> String {
    match AGENT_ID_TRAILER.captures(text) {
        Some(captures) if captures[1] == captures[2] => {
            let whole = captures.get_match();
            format!("{}{}", &text[..whole.start()], &text[whole.end()..])
        }
        _ => text.to_owned(),
    }
}

/// `claudeSubagentRawResultText`: a result's text blocks, or its text.
fn subagent_raw_result_text(output: &Output) -> String {
    let value = output.value();
    let content = match &value {
        Some(Value::Array(blocks)) => Some(blocks),
        Some(Value::Object(record)) => record.get("content").and_then(Value::as_array),
        _ => None,
    };
    if let Some(blocks) = content {
        let text = blocks
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            return text;
        }
    }
    output.text()
}

/// `claudeSubagentResultText`: a foreground agent's report without the notes Claude Code wraps
/// it in for the parent model.
pub fn subagent_result_text(output: &Output) -> String {
    let raw = subagent_raw_result_text(output);
    let unwrapped = TOOLS_USED_NOTE.replace(&raw, "");
    let unwrapped = USAGE_TRAILER.replace(&unwrapped, "");
    let unwrapped = strip_agent_id_trailer(&unwrapped);
    let report = HAND_BACK_FRAME.replace(&unwrapped, "");
    if report == unwrapped {
        report.into_owned()
    } else {
        INDENT.replace_all(&report, "").into_owned()
    }
}

/// `isClaudeSubagentAsyncLaunchAck`: a background `Agent` launch answers at once; its
/// `task_notification` reports how it ended.
pub fn is_async_launch_ack(output: &Output) -> bool {
    if let Some(Value::Object(value)) = output.value()
        && (value.get("isAsync") == Some(&Value::Bool(true))
            || value.get("status").and_then(Value::as_str) == Some("async_launched"))
    {
        return true;
    }
    // A framed foreground report may itself start with this text; only the bare ACK counts.
    TOOLS_USED_NOTE
        .replace(&subagent_raw_result_text(output), "")
        .starts_with("Async agent launched successfully.")
}

/// `WEB_FETCH_SNIPPET_MAX_CHARS`, in UTF-16 units.
const WEB_FETCH_SNIPPET_MAX_CHARS: usize = 8_000;

/// The first `max` UTF-16 units of `text`, never half a surrogate pair
/// (`withoutTrailingHighSurrogate(text.slice(0, max))`).
pub(crate) fn utf16_prefix(text: &str, max: usize) -> &str {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > max {
            return &text[..index];
        }
    }
    text
}

/// `isClaudeWebSearchOutput`.
fn is_web_search_output(value: &Value) -> bool {
    value["query"].is_string()
        && value["results"].is_array()
        && value["durationSeconds"].is_number()
}

/// `webSearchPatternsFromClaudeTool`.
fn web_search_patterns(input: &Value, output: &Output) -> Vec<String> {
    let value = output.value();
    first_string_field(input, &["query", "url", "pattern"])
        .map(str::to_owned)
        .or_else(|| {
            value
                .as_ref()
                .filter(|value| is_web_search_output(value))
                .and_then(|value| value["query"].as_str())
                .map(str::to_owned)
        })
        .filter(|pattern| !pattern.trim().is_empty())
        .into_iter()
        .collect()
}

/// `webSearchResultsFromClaudeOutput`.
fn web_search_results(output: &Output) -> Vec<Value> {
    let Some(value) = output.value().filter(is_web_search_output) else {
        return Vec::new();
    };
    value["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|result| !result.is_string())
        .flat_map(|result| result["content"].as_array().cloned().unwrap_or_default())
        .map(|content| json!({ "title": content["title"], "url": content["url"] }))
        .collect()
}

/// A tool result block (`ClaudeToolResultContentBlock`) by its type.
const RESULT_TYPES: [(&str, &str); 9] = [
    ("tool_result", "tool"),
    ("mcp_tool_result", "mcp_tool"),
    ("bash_code_execution_tool_result", "bash_code_execution"),
    ("code_execution_tool_result", "code_execution"),
    ("advisor_tool_result", "advisor"),
    (
        "text_editor_code_execution_tool_result",
        "text_editor_code_execution",
    ),
    ("tool_search_tool_result", "tool_search"),
    ("web_fetch_tool_result", "web_fetch"),
    ("web_search_tool_result", "web_search"),
];

/// `toolNameFromClaudeToolResult`.
pub fn tool_name_from_result(block: &Value) -> &'static str {
    let kind = block["type"].as_str().unwrap_or_default();
    RESULT_TYPES
        .iter()
        .find(|(result, _)| *result == kind)
        .map_or("tool", |(_, name)| name)
}

/// `isClaudeToolResultError`.
pub fn is_result_error(block: &Value) -> bool {
    match block["type"].as_str() {
        Some("tool_result" | "mcp_tool_result") => block["is_error"] == true,
        _ => {
            let content = &block["content"];
            !content.is_array()
                && content["type"]
                    .as_str()
                    .is_some_and(|kind| kind.ends_with("_tool_result_error"))
        }
    }
}

/// `outputFromClaudeToolResult` as an [`Output`].
fn block_output(block: &Value) -> Output {
    match block.get("content") {
        Some(content) => Output::ContentBlock(content.clone()),
        None => Output::None,
    }
}

/// A content block that answers a tool call.
fn is_result_block(block: &Value) -> bool {
    block["tool_use_id"].is_string()
}

/// `claudeToolResultEntriesFromMessage`: the tool results a frame carries, each with its output.
/// A user frame with one result has its structured `tool_use_result` too.
pub fn result_entries(message: &Value) -> Vec<(Value, Output)> {
    let content = &message["message"]["content"];
    let blocks: Vec<&Value> = content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| is_result_block(block))
        .collect();
    match message["type"].as_str() {
        Some("assistant") => blocks
            .into_iter()
            .map(|block| (block.clone(), block_output(block)))
            .collect(),
        Some("user") => {
            let structured = (blocks.len() == 1)
                .then(|| message.get("tool_use_result"))
                .flatten();
            blocks
                .into_iter()
                .map(|block| {
                    let output = match structured {
                        Some(value) => Output::Structured {
                            value: value.clone(),
                            fallback: block.get("content").cloned(),
                        },
                        None => block_output(block),
                    };
                    (block.clone(), output)
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// `claudeToolUseBlocksFromAssistantMessage`.
pub fn tool_use_blocks(message: &Value) -> Vec<&Value> {
    if message["type"] != "assistant" {
        return Vec::new();
    }
    message["message"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| {
            block["id"].is_string() && block["name"].is_string() && block.get("input").is_some()
        })
        .collect()
}

/// A tool name with claude.ai's connector prefix taken off.
pub fn presented_tool_name(name: &str) -> String {
    match name.strip_prefix("mcp__claude_ai_") {
        Some(rest) => format!("mcp__{rest}"),
        None => name.to_owned(),
    }
}

/// `claudeToolPresentationsFromAssistantMessage`: the display names and icons the CLI attached,
/// by call id.
pub fn presentations(message: &Value) -> Map<String, Value> {
    let mut presentations = Map::new();
    let Some(meta) = message["tool_use_meta"]
        .as_array()
        .filter(|_| message["type"] == "assistant")
    else {
        return presentations;
    };
    let names: Map<String, Value> = tool_use_blocks(message)
        .into_iter()
        .filter_map(|block| {
            Some((
                block["id"].as_str()?.to_owned(),
                json!(presented_tool_name(block["name"].as_str()?)),
            ))
        })
        .collect();
    for entry in meta.iter().filter(|entry| entry.is_object()) {
        let Some(id) =
            tern_server_provider::mcp_tool_presentation::normalize_mcp_text(entry.get("id"), 512)
        else {
            continue;
        };
        let presentation = mcp_tool_presentation(&json!({
            "toolName": names.get(&id),
            "title": entry.get("display_name"),
            "serverDisplayName": entry.get("server_display_name"),
            "iconUrl": entry.get("icon_url"),
        }));
        presentations.insert(id, presentation);
    }
    presentations
}

/// `claudeToolNonExecutionKind`: why a call never ran, when the frame says.
pub fn non_execution_kind(message: &Value, tool_use_id: &str) -> Option<String> {
    message["tool_result_meta"]
        .as_array()?
        .iter()
        .find(|meta| meta["id"] == tool_use_id)?
        .get("non_execution_kind")?
        .as_str()
        .map(str::to_owned)
}

/// `parentToolUseIdFromSdkMessage`.
pub fn parent_tool_use_id(message: &Value) -> Option<&str> {
    match message["type"].as_str() {
        Some("assistant" | "user") => message["parent_tool_use_id"].as_str(),
        _ => None,
    }
}

/// What a call's node and turn item say (`buildToolCallArtifacts`' input).
pub struct Artifacts<'a> {
    pub turn: &'a TurnRefs<'a>,
    pub native_item_id: &'a str,
    pub tool_name: &'a str,
    pub classification: &'a Classification,
    pub input: &'a Value,
    pub ordinal: u64,
    pub output: &'a Output,
    pub status: &'a str,
    pub started_at: &'a str,
    pub updated_at: &'a str,
    pub presentation: Option<&'a Value>,
    pub non_execution_kind: Option<&'a str>,
}

/// Where a call shows: the turn's thread, or a subagent's child thread, which has no run and no
/// provider thread of its own.
pub struct TurnRefs<'a> {
    pub thread_id: &'a str,
    pub run_id: &'a Value,
    pub root_node_id: &'a Value,
    pub provider_thread_id: Option<&'a str>,
    pub provider_turn_id: Option<&'a str>,
}

/// `buildToolCallArtifacts`: the call's node and turn item.
pub fn build(input: &Artifacts<'_>) -> (Map<String, Value>, Map<String, Value>) {
    let completed_at = if input.status == "running" {
        Value::Null
    } else {
        json!(input.updated_at)
    };
    let node_id = ids::provider_item_node(DRIVER, input.native_item_id);
    let reference =
        json!({ "driver": DRIVER, "nativeId": input.native_item_id, "strength": "strong" });
    let turn = input.turn;
    let node = schema::node(&schema::object(json!({
        "id": node_id,
        "threadId": turn.thread_id,
        "runId": turn.run_id,
        "parentNodeId": turn.root_node_id,
        "rootNodeId": turn.root_node_id,
        "kind": "tool_call",
        "status": input.status,
        "countsForRun": false,
        "providerThreadId": turn.provider_thread_id,
        "providerTurnId": turn.provider_turn_id,
        "nativeItemRef": reference,
        "runtimeRequestId": null,
        "checkpointScopeId": null,
        "startedAt": input.started_at,
        "completedAt": completed_at,
    })));

    let name = input.classification.normalized_name.as_str();
    let read_path = matches!(name, "read" | "readfile")
        .then(|| first_string_field(input.input, &["file_path", "path"]))
        .flatten();
    let search_title = matches!(name, "grep" | "glob" | "ls")
        .then(|| {
            let mut data = Map::new();
            if input.input.is_object() {
                data.insert("input".into(), input.input.clone());
            }
            format_search_tool_label(Some(&data))
        })
        .flatten();
    let title = match read_path {
        Some(path) => Some(format_read_tool_label(path, 0)),
        None => search_title
            .or_else(|| dynamic_tool_title(Some(input.tool_name), Some(input.input), None))
            .or_else(|| {
                input
                    .presentation
                    .and_then(|presentation| presentation["title"].as_str())
                    .map(str::to_owned)
            }),
    };
    let mut item = Map::new();
    if let Some(kind) = input.non_execution_kind {
        item.insert("toolNonExecutionKind".into(), json!(kind));
    }
    item.extend(schema::object(json!({
        "id": ids::provider_item(DRIVER, input.native_item_id),
        "threadId": turn.thread_id,
        "runId": turn.run_id,
        "nodeId": node_id,
        "providerThreadId": turn.provider_thread_id,
        "providerTurnId": turn.provider_turn_id,
        "nativeItemRef": reference,
        "parentItemId": null,
        "ordinal": input.ordinal,
        "status": input.status,
        "title": title,
        "startedAt": input.started_at,
        "completedAt": completed_at,
        "updatedAt": input.updated_at,
    })));
    let output_text = match input.classification.item_type {
        ItemType::CommandExecution => input.output.command_text(),
        ItemType::FileChange => input.output.file_change_text(),
        _ => input.output.text(),
    };
    match input.classification.item_type {
        ItemType::CommandExecution => {
            item.insert("type".into(), json!("command_execution"));
            item.insert(
                "input".into(),
                json!(command_input(input.tool_name, input.input)),
            );
            if !output_text.is_empty() {
                item.insert("output".into(), json!(output_text));
            }
        }
        ItemType::FileChange => {
            item.insert("type".into(), json!("file_change"));
            item.insert(
                "fileName".into(),
                json!(file_name(input.tool_name, input.input)),
            );
            if !output_text.is_empty() {
                item.insert("diffStr".into(), json!(output_text));
            }
        }
        ItemType::WebSearch => {
            item.insert("type".into(), json!("web_search"));
            let patterns = web_search_patterns(input.input, input.output);
            if !patterns.is_empty() {
                item.insert("patterns".into(), json!(patterns));
            }
            let results = web_search_results(input.output);
            if !results.is_empty() {
                item.insert("results".into(), json!(results));
            } else if name == "webfetch" && !output_text.trim().is_empty() {
                let mut result = Map::new();
                if let Some(url) = first_string_field(input.input, &["url"]) {
                    result.insert("url".into(), json!(url));
                }
                result.insert(
                    "snippet".into(),
                    json!(utf16_prefix(&output_text, WEB_FETCH_SNIPPET_MAX_CHARS)),
                );
                item.insert("results".into(), json!([result]));
            }
        }
        ItemType::DynamicTool => {
            item.insert("type".into(), json!("dynamic_tool"));
            if let Some(presentation) = input.presentation {
                for key in ["toolIcon", "toolSource"] {
                    if let Some(value) = presentation.get(key) {
                        item.insert(key.into(), value.clone());
                    }
                }
            }
            item.insert("toolName".into(), json!(input.tool_name));
            let viewed = read_path.filter(|path| {
                path.encode_utf16().count() <= 4096
                    && !path.contains(['\r', '\n'])
                    && is_workspace_image_preview_path(path)
            });
            if let Some(path) = viewed {
                item.insert("viewedImagePath".into(), json!(path));
            }
            item.insert("input".into(), input.input.clone());
            if let Some(output) = input.output.value() {
                item.insert("output".into(), output);
            }
        }
    }
    (node, schema::turn_item(&item))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_shows_both_streams_and_a_create_its_diff() {
        let output = Output::Structured {
            value: json!({ "stdout": "built", "stderr": "warning: x\n" }),
            fallback: None,
        };
        assert_eq!(output.command_text(), "built\nwarning: x\n");
        let created = Output::Structured {
            value: json!({ "type": "create", "filePath": "/w/a.txt", "content": "hi\n", "structuredPatch": [] }),
            fallback: None,
        };
        let diff = created.file_change_text();
        assert!(diff.starts_with("--- /dev/null\n+++ /w/a.txt\n"));
        assert!(diff.contains("+hi"));
    }

    #[test]
    fn an_agent_report_loses_the_notes_for_its_parent() {
        let report = "<tools-used-before-summary>Read</tools-used-before-summary>\n[Subagent hand-back] The text below is the final report of a subagent x The report follows:\n  Done.\n  All good.\nagentId: a1 (use SendMessage with to: 'a1' to continue)";
        let output = Output::ContentBlock(json!([{ "type": "text", "text": report }]));
        assert_eq!(subagent_result_text(&output), "Done.\nAll good.");
        let other = Output::ContentBlock(json!("x\nagentId: a1 (use SendMessage with to: 'b2')"));
        assert!(subagent_result_text(&other).contains("agentId"));
    }

    #[test]
    fn a_snippet_never_splits_a_character() {
        let text = format!("{}😀", "a".repeat(7_999));
        assert_eq!(utf16_prefix(&text, 8_000), "a".repeat(7_999));
    }
}
