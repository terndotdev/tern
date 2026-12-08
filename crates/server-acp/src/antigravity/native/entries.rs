//! A child's transcript as the subagent timeline's entries (`transcriptToSubagentEntries`):
//! thinking, typed tool calls paired with their results, follow-up user messages, assistant
//! messages and errors. Lengths and cuts count UTF-16 code units, as upstream's do.

use serde_json::{Map, Value, json};
use tern_server_provider::failure::{date_millis, iso_string};
use tern_server_provider::js::{is_js_whitespace, js_trim_start};

use super::transcript::{
    STEP_TEXT_CAP, TranscriptStep, TranscriptToolCall, cap_text, decode_steps, tool_arguments,
};
use crate::adapter::flavor::{TranscriptEntry, TranscriptKind};
use crate::antigravity::payload::sanitize_antigravity_tool_payload;
use crate::antigravity::swarm::js_spread;
use crate::antigravity::text::bound_antigravity_tool_text;
use crate::model::js::js_trim;
use crate::model::{AcpToolCallState, AcpToolCallStatus, OutputIdentity};

const REASONING_TEXT_CAP: usize = 16_000;
const ASSISTANT_TEXT_CAP: usize = 32_000;
const TOOL_OUTPUT_CAP: usize = 8_000;

const READ_TOOL_NAMES: [&str; 5] = [
    "read_file",
    "view_file",
    "view_file_outline",
    "view_code_item",
    "list_dir",
];
const EDIT_TOOL_NAMES: [&str; 5] = [
    "edit_file",
    "write_file",
    "write_to_file",
    "replace_file_content",
    "multi_replace_file_content",
];
const EXECUTE_TOOL_NAMES: [&str; 3] = ["run_command", "bash", "shell"];
const FILE_SEARCH_TOOL_NAMES: [&str; 4] = ["grep_search", "find_by_name", "glob", "ripgrep"];
const WEB_SEARCH_TOOL_NAMES: [&str; 2] = ["search_web", "web_search"];
const WEB_FETCH_TOOL_NAMES: [&str; 2] = ["read_url_content", "fetch_url"];
const NON_TOOL_RESULT_STEP_TYPES: [&str; 5] = [
    "PLANNER_RESPONSE",
    "SYSTEM_MESSAGE",
    "USER_INPUT",
    "CHECKPOINT",
    "ERROR_MESSAGE",
];

/// `parseTranscriptTimestamp`: the time as ISO text, when it reads as a date.
fn parse_timestamp(value: Option<&str>) -> Option<String> {
    date_millis(value?).map(iso_string)
}

/// `stringField`: the first of `keys` holding a string that is not blank, trimmed.
fn string_field(record: Option<&Map<String, Value>>, keys: &[&str]) -> Option<String> {
    let record = record?;
    keys.iter().find_map(|key| {
        let text = js_trim(record.get(*key)?.as_str()?);
        (!text.is_empty()).then(|| text.to_owned())
    })
}

/// `rawStringField`: the first of `keys` holding a string, as it is.
fn raw_string_field(record: Option<&Map<String, Value>>, keys: &[&str]) -> Option<String> {
    let record = record?;
    keys.iter()
        .find_map(|key| record.get(*key)?.as_str().map(str::to_owned))
}

/// `deliveredSystemMessageBody`: the body of the first `<SYSTEM_MESSAGE>` whose `[Message]`
/// starts on a new line. A linear scan, since transcript content is untrusted and can be
/// hundreds of KiB.
fn delivered_system_message_body(content: &str) -> Option<String> {
    const OPEN_TAG: &str = "<SYSTEM_MESSAGE>";
    let mut search = 0;
    while let Some(found) = content[search..].find(OPEN_TAG) {
        let open = search + found;
        let mut start = open + OPEN_TAG.len();
        let mut saw_newline = false;
        for c in content[start..].chars() {
            if !is_js_whitespace(c) {
                break;
            }
            saw_newline |= c == '\n';
            start += c.len_utf8();
        }
        search = open + 1;
        if !saw_newline || !content[start..].starts_with("[Message]") {
            continue;
        }
        let end = content[start..]
            .find("</SYSTEM_MESSAGE>")
            .map_or(content.len(), |close| start + close);
        return Some(js_trim(&content[start..end]).to_owned());
    }
    None
}

/// `extractDeliveredSystemMessage`: the body an inter-agent
/// `<SYSTEM_MESSAGE>[Message] ... content=...</SYSTEM_MESSAGE>` delivered.
fn extract_delivered_system_message(content: Option<&str>) -> Option<String> {
    let content = content?;
    let inner = delivered_system_message_body(content).or_else(|| {
        js_trim_start(content)
            .starts_with("[Message]")
            .then(|| js_trim(content).to_owned())
    })?;
    const CONTENT_MARKER: &str = " content=";
    let index = inner.find(CONTENT_MARKER)?;
    let text = js_trim(&inner[index + CONTENT_MARKER.len()..]);
    (!text.is_empty()).then(|| text.to_owned())
}

/// `cleanToolResultContent`: a `GENERIC` output without agy's repeated `Created At:` and
/// `Completed At:` header lines.
fn clean_tool_result_content(content: Option<&str>) -> Option<String> {
    let content = content?;
    // `split(/\r?\n/)`.
    let pieces: Vec<&str> = content.split('\n').collect();
    let last = pieces.len() - 1;
    let lines: Vec<&str> = pieces
        .iter()
        .enumerate()
        .map(|(index, line)| {
            if index < last {
                line.strip_suffix('\r').unwrap_or(line)
            } else {
                line
            }
        })
        .collect();
    let is_header = |line: &str| {
        ["Created At:", "Completed At:"].iter().any(|prefix| {
            line.strip_prefix(prefix)
                .and_then(|rest| rest.chars().next())
                .is_some_and(is_js_whitespace)
        })
    };
    let skipped = lines.iter().take_while(|line| is_header(line)).count();
    let cleaned = lines[skipped..].join("\n");
    let cleaned = js_trim(&cleaned);
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

fn upper_status(step: &TranscriptStep) -> Option<String> {
    step.status
        .as_deref()
        .map(|status| js_trim(status).to_uppercase())
}

fn is_running(status: Option<&str>) -> bool {
    matches!(status, Some("RUNNING" | "PENDING" | "IN_PROGRESS"))
}

/// `transcriptStepToolStatus`: the call's status from its result step, and whether it shows as
/// interrupted.
fn tool_status(result: Option<&TranscriptStep>, finalize: bool) -> (AcpToolCallStatus, bool) {
    let unfinished = if finalize {
        (AcpToolCallStatus::Failed, true)
    } else {
        (AcpToolCallStatus::InProgress, false)
    };
    let Some(result) = result else {
        return unfinished;
    };
    let status = upper_status(result);
    match status.as_deref() {
        Some("ERROR" | "FAILED" | "CANCELED" | "CANCELLED") => (AcpToolCallStatus::Failed, false),
        status if is_running(status) => unfinished,
        _ => (AcpToolCallStatus::Completed, false),
    }
}

fn locations(path: &str) -> Value {
    json!([{ "path": path }])
}

/// `transcriptToolCallToAcpState`: a transcript's tool call as an ACP tool call, typed by its
/// name, and whether it shows as interrupted.
fn tool_call_state(
    tool_call_id: String,
    call: &TranscriptToolCall,
    result: Option<&TranscriptStep>,
    finalize: bool,
) -> (AcpToolCallState, bool) {
    let decoded_args = tool_arguments(call.args.as_ref());
    let raw_input = decoded_args.as_object();
    let (status, interrupted) = tool_status(result, finalize);
    let error_text = result
        .and_then(|step| step.error.as_deref())
        .map(js_trim)
        .filter(|text| !text.is_empty());
    let content_text = clean_tool_result_content(result.and_then(|step| step.content.as_deref()));
    let output_text = if status == AcpToolCallStatus::Failed {
        error_text.map(str::to_owned).or(content_text)
    } else {
        content_text.or_else(|| error_text.map(str::to_owned))
    };
    let bounded_output =
        output_text.map(|text| Value::String(bound_antigravity_tool_text(&text, TOOL_OUTPUT_CAP)));
    let sanitized_input = sanitize_antigravity_tool_payload(&decoded_args);
    let sanitized_record = sanitized_input
        .as_ref()
        .filter(|input| input.is_object() || input.is_array());
    let tool_summary = string_field(raw_input, &["toolSummary"]);
    let name = js_trim(&call.name).to_owned();
    let lower = name.to_lowercase();

    fn put(data: &mut Map<String, Value>, key: &str, value: Option<Value>) {
        if let Some(value) = value {
            data.insert(key.to_owned(), value);
        }
    }
    let mut data = Map::new();
    let mut state = AcpToolCallState {
        tool_call_id,
        status: Some(status),
        output_identity: OutputIdentity::fresh(),
        ..AcpToolCallState::default()
    };

    if READ_TOOL_NAMES.contains(&lower.as_str()) {
        let target = string_field(
            raw_input,
            &[
                "Path",
                "AbsolutePath",
                "File",
                "DirectoryPath",
                "path",
                "file_path",
                "filePath",
            ],
        );
        state.kind = Some("read".to_owned());
        if target.is_none() {
            state.title = Some(tool_summary.unwrap_or(name));
        }
        put(&mut data, "rawInput", sanitized_input);
        put(&mut data, "rawOutput", bounded_output);
        put(&mut data, "locations", target.as_deref().map(locations));
    } else if EDIT_TOOL_NAMES.contains(&lower.as_str()) {
        let target = string_field(
            raw_input,
            &[
                "Path",
                "TargetFile",
                "AbsolutePath",
                "path",
                "file_path",
                "filePath",
            ],
        );
        let old_text = raw_string_field(
            raw_input,
            &["Target", "TargetContent", "old_str", "oldText"],
        );
        let new_text = raw_string_field(
            raw_input,
            &[
                "Replacement",
                "ReplacementContent",
                "Content",
                "CodeContent",
                "new_str",
                "newText",
            ],
        );
        let diff = match (&target, new_text) {
            (Some(path), Some(new_text)) => {
                let mut diff = Map::new();
                diff.insert("type".to_owned(), json!("diff"));
                diff.insert("path".to_owned(), json!(path));
                if let Some(old_text) = old_text {
                    diff.insert(
                        "oldText".to_owned(),
                        json!(bound_antigravity_tool_text(&old_text, TOOL_OUTPUT_CAP)),
                    );
                }
                diff.insert(
                    "newText".to_owned(),
                    json!(bound_antigravity_tool_text(&new_text, TOOL_OUTPUT_CAP)),
                );
                Some(Value::Array(vec![Value::Object(diff)]))
            }
            _ => None,
        };
        state.kind = Some("edit".to_owned());
        if target.is_none() {
            state.title = Some(tool_summary.unwrap_or(name));
        }
        put(&mut data, "rawInput", sanitized_input);
        put(&mut data, "rawOutput", bounded_output);
        put(&mut data, "locations", target.as_deref().map(locations));
        put(&mut data, "content", diff);
    } else if EXECUTE_TOOL_NAMES.contains(&lower.as_str()) {
        let command = string_field(
            raw_input,
            &["CommandLine", "command_line", "commandLine", "command"],
        );
        let cwd = string_field(
            raw_input,
            &[
                "Cwd",
                "WorkingDirectory",
                "working_dir",
                "workingDir",
                "cwd",
            ],
        );
        state.kind = Some("execute".to_owned());
        state.title = Some(tool_summary.or_else(|| command.clone()).unwrap_or(name));
        state.command = command.clone();
        put(&mut data, "rawInput", sanitized_input);
        put(&mut data, "rawOutput", bounded_output);
        put(&mut data, "command", command.map(Value::String));
        put(&mut data, "cwd", cwd.map(Value::String));
    } else if FILE_SEARCH_TOOL_NAMES.contains(&lower.as_str()) {
        let query = string_field(raw_input, &["Query", "Pattern", "query", "pattern"]);
        let search_path = string_field(
            raw_input,
            &[
                "SearchPath",
                "SearchDirectory",
                "DirectoryPath",
                "path",
                "Path",
            ],
        );
        let mut normalized = js_spread(sanitized_record);
        if let Some(query) = &query {
            normalized.insert("query".to_owned(), json!(query));
            normalized.insert("pattern".to_owned(), json!(query));
        }
        if let Some(path) = &search_path {
            normalized.insert("path".to_owned(), json!(path));
        }
        state.kind = Some("search".to_owned());
        state.title = tool_summary;
        put(&mut data, "rawInput", Some(Value::Object(normalized)));
        put(&mut data, "rawOutput", bounded_output);
        put(
            &mut data,
            "locations",
            search_path.as_deref().map(locations),
        );
    } else if WEB_SEARCH_TOOL_NAMES.contains(&lower.as_str()) {
        let query = string_field(raw_input, &["query", "Query", "search_query", "q"]);
        let mut input = js_spread(sanitized_record);
        if let Some(query) = query {
            input.insert("query".to_owned(), json!(query));
        }
        state.kind = Some("search".to_owned());
        state.title = Some("Web search".to_owned());
        put(&mut data, "title", Some(json!("Web search")));
        put(&mut data, "rawInput", Some(Value::Object(input)));
        put(&mut data, "rawOutput", bounded_output);
    } else if WEB_FETCH_TOOL_NAMES.contains(&lower.as_str()) {
        let url = string_field(raw_input, &["Url", "url", "URL"]);
        state.kind = Some("fetch".to_owned());
        state.title = Some(tool_summary.unwrap_or(name));
        put(&mut data, "rawInput", sanitized_input);
        put(&mut data, "rawOutput", bounded_output);
        put(&mut data, "locations", url.as_deref().map(locations));
    } else {
        state.kind = Some("other".to_owned());
        state.title = Some(if name.starts_with("mcp_") {
            format!("Run {name}")
        } else {
            tool_summary.unwrap_or(name)
        });
        put(&mut data, "rawInput", sanitized_input);
        put(&mut data, "rawOutput", bounded_output);
    }
    state.data = data;
    (state, interrupted)
}

/// What a child's entries carry: its prompt, the prefix of its item ids, the label it shows
/// under when a call runs several children, and whether the call ended.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EntryOptions<'a> {
    pub prompt: &'a str,
    pub child_prefix: &'a str,
    pub child_label: Option<&'a str>,
    pub finalize: bool,
}

/// `transcriptToSubagentEntries`: a child's transcript as the subagent timeline's entries
/// (thinking, typed tool calls paired with their results, follow-up user messages, assistant
/// messages and errors).
pub(crate) fn transcript_to_subagent_entries(
    contents: &str,
    options: EntryOptions<'_>,
) -> Vec<TranscriptEntry> {
    let steps = decode_steps(contents);
    let prefix = options.child_prefix;
    let label = options
        .child_label
        .map(js_trim)
        .filter(|label| !label.is_empty());
    let finalize = options.finalize;
    let launch_prompt = js_trim(options.prompt);
    let mut entries = Vec::new();
    let entry =
        |item_id: String, kind: TranscriptKind, created_at: Option<String>| TranscriptEntry {
            item_id,
            kind,
            created_at,
            child_key: None,
        };

    let mut index = 0;
    while index < steps.len() {
        let step = &steps[index];
        let created_at = parse_timestamp(step.created_at.as_deref());
        let at = |suffix: &str| format!("{prefix}step:{}:{suffix}", step.step_index);

        match step.step_type.as_str() {
            "CHECKPOINT" => {}
            "SYSTEM_MESSAGE" => {
                let launch = step.step_index == 0
                    && (launch_prompt.is_empty()
                        || step
                            .content
                            .as_deref()
                            .is_some_and(|content| content.contains(launch_prompt)));
                if !launch
                    && let Some(delivered) =
                        extract_delivered_system_message(step.content.as_deref())
                {
                    entries.push(entry(
                        at("user"),
                        TranscriptKind::UserMessage {
                            text: cap_text(&delivered, ASSISTANT_TEXT_CAP),
                        },
                        created_at,
                    ));
                }
            }
            "USER_INPUT" => {
                let text = step.content.as_deref().map(js_trim).unwrap_or_default();
                if !text.is_empty() {
                    entries.push(entry(
                        at("user"),
                        TranscriptKind::UserMessage {
                            text: cap_text(text, ASSISTANT_TEXT_CAP),
                        },
                        created_at,
                    ));
                }
            }
            "ERROR_MESSAGE" => {
                let message = js_trim(
                    step.error
                        .as_deref()
                        .or(step.content.as_deref())
                        .unwrap_or_default(),
                );
                if !message.is_empty() {
                    entries.push(entry(
                        at("error"),
                        TranscriptKind::Error {
                            message: cap_text(message, STEP_TEXT_CAP),
                        },
                        created_at,
                    ));
                }
            }
            "PLANNER_RESPONSE" => {
                let thinking = step.thinking.as_deref().map(js_trim).unwrap_or_default();
                if !thinking.is_empty() {
                    let running = !finalize && is_running(upper_status(step).as_deref());
                    entries.push(entry(
                        at("thinking"),
                        TranscriptKind::Reasoning {
                            text: cap_text(thinking, REASONING_TEXT_CAP),
                            running,
                            title: Some(match label {
                                Some(label) => format!("{label} · Thinking"),
                                None => "Thinking".to_owned(),
                            }),
                        },
                        created_at.clone(),
                    ));
                }
                let content = step.content.as_deref().map(js_trim).unwrap_or_default();
                if !content.is_empty() {
                    let capped = cap_text(content, ASSISTANT_TEXT_CAP);
                    entries.push(entry(
                        at("assistant"),
                        TranscriptKind::AssistantMessage {
                            text: match label {
                                Some(label) => format!("**{label}**\n\n{capped}"),
                                None => capped,
                            },
                        },
                        created_at.clone(),
                    ));
                }
                let calls = step.tool_calls.as_deref().unwrap_or_default();
                if !calls.is_empty() {
                    // Pair each tool call with the following tool result steps until the next
                    // turn boundary.
                    let mut results = Vec::new();
                    let mut cursor = index + 1;
                    while cursor < steps.len() && results.len() < calls.len() {
                        let candidate = &steps[cursor];
                        if candidate.step_type == "CHECKPOINT" {
                            cursor += 1;
                            continue;
                        }
                        if NON_TOOL_RESULT_STEP_TYPES.contains(&candidate.step_type.as_str()) {
                            break;
                        }
                        results.push(candidate);
                        cursor += 1;
                    }
                    for (call_index, call) in calls.iter().enumerate() {
                        let result = results.get(call_index).copied();
                        let item_id = at(&format!("tool:{call_index}"));
                        let (tool_call, interrupted) =
                            tool_call_state(item_id.clone(), call, result, finalize);
                        let result_at =
                            parse_timestamp(result.and_then(|step| step.created_at.as_deref()))
                                .or_else(|| created_at.clone());
                        entries.push(entry(
                            item_id,
                            TranscriptKind::Tool {
                                tool_call: Box::new(tool_call),
                                interrupted,
                            },
                            result_at,
                        ));
                    }
                    index = cursor;
                    continue;
                }
            }
            // Any standalone error step outside a planner response still shows.
            _ if upper_status(step).as_deref() == Some("ERROR") => {
                let message = step
                    .error
                    .clone()
                    .or_else(|| clean_tool_result_content(step.content.as_deref()))
                    .unwrap_or_default();
                let message = js_trim(&message);
                if !message.is_empty() {
                    entries.push(entry(
                        at("error"),
                        TranscriptKind::Error {
                            message: cap_text(message, STEP_TEXT_CAP),
                        },
                        created_at,
                    ));
                }
            }
            _ => {}
        }
        index += 1;
    }
    entries
}
