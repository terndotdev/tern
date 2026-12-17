//! `buildAcpStandardToolTurnItem` from upstream's `adapter.ts`, with the path a tool call names
//! (`resolvedPathInfo`, `pathFromToolCall`).

use serde_json::{Map, Value};
use tern_server_acp_core::model::AcpToolCallState;
use tern_server_acp_core::model::{acp_tool_call_diff_unpreviewable, acp_tool_call_snippet_edit};
use tern_server_acp_core::policy::unknown_record;
use tern_server_provider::grep_output::parse_grep_output;
use tern_server_provider::media_preview::is_workspace_image_preview_path;
use tern_server_provider::tool_activity::{
    format_read_tool_label, format_search_tool_label, search_tool_label_parts,
};
use tern_server_wire::schema::{js_trim, utf16_len};

use super::ProjectedToolStatus;
use super::output::{acp_projected_command_exit_code, text_from_unknown};
use super::web_search::{acp_backend_web_search, web_search_label};

/// The first nonblank string at one of `keys`, trimmed.
fn first_trimmed<'a>(record: Option<&'a Map<String, Value>>, keys: &[&str]) -> Option<&'a str> {
    let record = record?;
    keys.iter().find_map(|key| {
        record
            .get(*key)
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|text| !text.is_empty())
    })
}

/// `resolvedPathInfo`: the path a tool call names, trimmed: its first location, or a path or URL
/// in its raw input; else its search query or pattern, marked as a query.
fn resolved_path_info(tool_call: &AcpToolCallState) -> Option<(String, bool)> {
    let locations = tool_call.data.get("locations").and_then(Value::as_array);
    let location = locations.into_iter().flatten().find_map(|location| {
        unknown_record(Some(location))
            .and_then(|location| location.get("path"))
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|path| !path.is_empty())
    });
    if let Some(path) = location {
        return Some((path.to_owned(), false));
    }
    let raw_input = unknown_record(tool_call.data.get("rawInput"));
    if let Some(path) = first_trimmed(raw_input, &["path", "filePath", "file_path", "url"]) {
        return Some((path.to_owned(), false));
    }
    first_trimmed(raw_input, &["query", "pattern"]).map(|query| (query.to_owned(), true))
}

/// `pathFromToolCall`.
pub(super) fn path_from_tool_call(tool_call: &AcpToolCallState) -> Option<String> {
    resolved_path_info(tool_call).map(|(path, _)| path)
}

/// What `emitTool` hands `buildAcpStandardToolTurnItem`.
pub(super) struct StandardToolInput<'a> {
    pub(super) base: Map<String, Value>,
    pub(super) tool_call: &'a AcpToolCallState,
    pub(super) status: ProjectedToolStatus,
    pub(super) title: Option<&'a str>,
    pub(super) raw_input: Option<&'a Value>,
    pub(super) raw_input_record: Option<&'a Map<String, Value>>,
    pub(super) raw_output: Option<&'a Value>,
    pub(super) changes: Vec<Map<String, Value>>,
    pub(super) path: Option<String>,
    pub(super) diff_text: Option<String>,
    pub(super) monitor_command: Option<&'a str>,
    pub(super) project_as_command_execution: bool,
    pub(super) input_variant: &'a str,
}

fn string(text: impl Into<String>) -> Value {
    Value::String(text.into())
}

fn set(item: &mut Map<String, Value>, key: &str, value: Value) {
    item.insert(key.to_owned(), value);
}

/// A `command_execution` item's own fields.
fn command_execution(item: &mut Map<String, Value>, input: &StandardToolInput<'_>) {
    let command = input
        .tool_call
        .command
        .as_deref()
        .or(input.monitor_command)
        .unwrap_or("");
    set(item, "type", string("command_execution"));
    set(item, "input", string(command));
    if let Some(output) = input.raw_output.and_then(text_from_unknown) {
        set(item, "output", string(output));
    }
    if let Some(exit_code) = acp_projected_command_exit_code(input.status, input.raw_output) {
        set(item, "exitCode", Value::Number(exit_code));
    }
}

/// `buildAcpStandardToolTurnItem`: the item a tool call becomes: a file change when it lists
/// structured changes, else by its kind a file read, a file or web search, a command, a file
/// change, a fetch, or a command or dynamic tool for any other kind.
pub(super) fn build_acp_standard_tool_turn_item(
    mut input: StandardToolInput<'_>,
) -> Map<String, Value> {
    let mut item = std::mem::take(&mut input.base);
    let tool_call = input.tool_call;
    let path = input.path.as_deref();
    let raw_input_record = input.raw_input_record;
    if let Some(first) = input.changes.first() {
        let file_name = first.get("path").cloned().unwrap_or(Value::Null);
        set(&mut item, "type", string("file_change"));
        set(&mut item, "fileName", file_name);
        let changes = input.changes.iter().cloned().map(Value::Object).collect();
        set(&mut item, "changes", Value::Array(changes));
        if let Some(diff) = &input.diff_text {
            set(&mut item, "diffStr", string(diff.as_str()));
        }
        return item;
    }
    match tool_call.kind.as_deref() {
        Some("read") => {
            let title = match path {
                Some(path) if !path.is_empty() => format_read_tool_label(path, 0),
                _ => input.title.unwrap_or("Read file").to_owned(),
            };
            set(&mut item, "title", string(title));
            set(&mut item, "type", string("dynamic_tool"));
            set(&mut item, "toolName", string("Read"));
            if let Some(path) = path
                && utf16_len(path) <= 4096
                && !path.contains(['\r', '\n'])
                && is_workspace_image_preview_path(path)
            {
                set(&mut item, "viewedImagePath", string(path));
            }
            let named = |path: &str| {
                ["path", "filePath", "file_path"].iter().any(|key| {
                    raw_input_record
                        .and_then(|record| record.get(*key))
                        .and_then(Value::as_str)
                        == Some(path)
                })
            };
            let mut read_input = raw_input_record.cloned().unwrap_or_default();
            if let Some(path) = path
                && !named(path)
            {
                read_input.insert("path".to_owned(), string(path));
            }
            set(&mut item, "input", Value::Object(read_input));
            if let Some(output) = input.raw_output {
                set(&mut item, "output", output.clone());
            }
        }
        Some("search") => {
            let data_title = tool_call.data.get("title");
            let search_title = data_title.and_then(Value::as_str).or(input.title);
            if let Some(search) =
                acp_backend_web_search(raw_input_record, input.raw_output, search_title)
            {
                let label = web_search_label(data_title, input.title.unwrap_or("Web search"));
                let title = match &search.query {
                    Some(query) => format!("{label}: {query}"),
                    None => label,
                };
                set(&mut item, "title", string(title));
                set(&mut item, "type", string("web_search"));
                if let Some(query) = search.query {
                    set(&mut item, "patterns", Value::Array(vec![string(query)]));
                }
                if !search.results.is_empty() {
                    let results = search
                        .results
                        .into_iter()
                        .map(|url| {
                            let mut result = Map::new();
                            result.insert("url".to_owned(), string(url));
                            Value::Object(result)
                        })
                        .collect();
                    set(&mut item, "results", Value::Array(results));
                }
                return item;
            }
            let path_is_query = resolved_path_info(tool_call).is_some_and(|(_, query)| query);
            let search_output = input.raw_output.and_then(text_from_unknown);
            let grep_results = match (path, &search_output) {
                (Some(path), Some(output)) => parse_grep_output(output, path),
                _ => None,
            };
            // `{ input: rawInputRecord }`, then `{ rawInput, input, pattern }`; an `undefined`
            // field reads as a missing one.
            let mut label_input = Map::new();
            if let Some(record) = raw_input_record {
                label_input.insert("input".to_owned(), Value::Object(record.clone()));
            }
            let pattern = search_tool_label_parts(Some(&label_input))
                .query
                .or_else(|| path.map(str::to_owned));
            if let Some(record) = raw_input_record {
                label_input.insert("rawInput".to_owned(), Value::Object(record.clone()));
            }
            if let Some(path) = path {
                label_input.insert("pattern".to_owned(), string(path));
            }
            let title = format_search_tool_label(Some(&label_input))
                .map(string)
                .or_else(|| input.title.map(string))
                .unwrap_or(Value::Null);
            set(&mut item, "title", title);
            set(&mut item, "type", string("file_search"));
            if let Some(pattern) = pattern {
                set(&mut item, "pattern", string(pattern));
            }
            if let Some(path) = path
                && !(path_is_query && search_output.is_none())
            {
                let results = match grep_results {
                    Some(results) => {
                        #[expect(
                            clippy::expect_used,
                            reason = "GrepOutputResult serializes only strings and an optional u64 with fixed object keys"
                        )]
                        let results =
                            serde_json::to_value(results).expect("grep results serialize");
                        results
                    }
                    None => {
                        let mut result = Map::new();
                        result.insert("fileName".to_owned(), string(path));
                        if let Some(output) = search_output {
                            result.insert("preview".to_owned(), string(output));
                        }
                        Value::Array(vec![Value::Object(result)])
                    }
                };
                set(&mut item, "results", results);
            }
        }
        Some("execute") => command_execution(&mut item, &input),
        Some("edit" | "delete" | "move") => {
            let content = tool_call.data.get("content");
            let file_name = path.or(tool_call.title.as_deref()).unwrap_or("File change");
            set(&mut item, "type", string("file_change"));
            set(&mut item, "fileName", string(file_name));
            if let Some((old_str, new_str)) = acp_tool_call_snippet_edit(content) {
                set(&mut item, "oldStr", string(old_str));
                set(&mut item, "newStr", string(new_str));
            } else if !acp_tool_call_diff_unpreviewable(content)
                && let Some(diff) = &input.diff_text
            {
                set(&mut item, "diffStr", string(diff.as_str()));
            }
        }
        Some("fetch") => {
            // Grok rawOutput.Content is unreadable by textFromUnknown; bounded content blocks
            // duplicate it.
            let snippet = tool_call
                .data
                .get("content")
                .and_then(text_from_unknown)
                .or_else(|| input.raw_output.and_then(text_from_unknown));
            set(&mut item, "type", string("web_search"));
            if let Some(path) = path {
                set(&mut item, "patterns", Value::Array(vec![string(path)]));
                let mut result = Map::new();
                result.insert("url".to_owned(), string(path));
                if let Some(snippet) = snippet {
                    result.insert("snippet".to_owned(), string(snippet));
                }
                set(
                    &mut item,
                    "results",
                    Value::Array(vec![Value::Object(result)]),
                );
            }
        }
        _ if input.project_as_command_execution => {
            command_execution(&mut item, &input);
            if input.input_variant == "monitor" {
                set(&mut item, "monitor", Value::Bool(true));
            }
        }
        _ => {
            let tool_name = tool_call
                .title
                .as_deref()
                .or(tool_call.kind.as_deref())
                .map(string)
                .unwrap_or(Value::Null);
            set(&mut item, "type", string("dynamic_tool"));
            set(&mut item, "toolName", tool_name);
            let dynamic_input = input
                .raw_input
                .filter(|value| !value.is_null())
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new()));
            set(&mut item, "input", dynamic_input);
            if let Some(output) = input.raw_output {
                set(&mut item, "output", output.clone());
            }
        }
    }
    item
}
