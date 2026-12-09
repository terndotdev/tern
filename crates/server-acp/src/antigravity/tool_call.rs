//! An Antigravity tool call as the shared adapter reads it (`normalizeAntigravityToolCall`): its
//! native command fields, bounded data, edit previews and swarm titles, and which calls go on
//! after the prompt ends.

use serde_json::{Map, Value, json};
use tern_server_provider::media_preview::is_workspace_image_preview_path;

use super::edit_location::{
    AntigravityEditPatch, PreEditFileReader, antigravity_edit_patch, is_antigravity_snippet_patch,
    read_antigravity_pre_edit_file,
};
use super::payload::sanitize_antigravity_tool_payload;
use super::swarm::{js_spread, normalize_swarm_tool_presentation};
use super::text::{
    TOOL_TEXT_LIMIT, TOOL_TEXT_TRUNCATED, bound_antigravity_tool_text, bound_command_line,
    bound_command_text,
};
use crate::model::js::{js_trim, utf16_len};
use crate::model::{AcpToolCallState, AcpToolCallStatus, OutputIdentity};

// agy keeps its own `schedule` call in progress until the wake fires, then replies by itself.
const SCHEDULE_TITLES: [&str; 2] = ["Run schedule", "Running schedule"];

fn is_schedule(tool_call: &AcpToolCallState) -> bool {
    tool_call
        .title
        .as_deref()
        .is_some_and(|title| SCHEDULE_TITLES.contains(&title))
}

/// `antigravityToolOutlivesPrompt`: the agent goes on running a command or a scheduled wake after
/// its prompt ends, and replies by itself when it finishes. A daemon may never finish.
pub fn antigravity_tool_outlives_prompt(tool_call: &AcpToolCallState) -> bool {
    is_schedule(tool_call) || antigravity_command_outlives_prompt(tool_call)
}

/// `antigravityCommandOutlivesPrompt`: a non-daemon command the agent awaits; unlike a schedule,
/// it reports progress while it runs.
pub fn antigravity_command_outlives_prompt(tool_call: &AcpToolCallState) -> bool {
    if is_schedule(tool_call) {
        return false;
    }
    let daemon = tool_call
        .data
        .get("rawInput")
        .and_then(|input| input.get("IsDaemon"))
        == Some(&Value::Bool(true));
    tool_call.kind.as_deref() == Some("execute") && !daemon
}

const NATIVE_STRING_FIELDS: [&str; 12] = [
    "command",
    "CommandLine",
    "command_line",
    "commandLine",
    "cwd",
    "Cwd",
    "WorkingDirectory",
    "working_dir",
    "workingDir",
    "combinedOutput",
    "combined_output",
    "imagePath",
];
const NATIVE_INT_FIELDS: [&str; 2] = ["exitCode", "exit_code"];

fn is_safe_int(value: &Value) -> bool {
    value
        .as_f64()
        .is_some_and(|number| number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0)
}

/// `decodeNativeToolFields`: the record, when every native field it has is of its type.
fn decode_native_tool_fields(value: Option<&Value>) -> Option<&Map<String, Value>> {
    let record = value?.as_object()?;
    let fits = NATIVE_STRING_FIELDS
        .iter()
        .all(|key| record.get(*key).is_none_or(Value::is_string))
        && NATIVE_INT_FIELDS
            .iter()
            .all(|key| record.get(*key).is_none_or(is_safe_int));
    fits.then_some(record)
}

/// The first of the fields that is set, across the records in order (`a ?? b ?? ...`).
fn first_field<'a>(fields: &[(Option<&'a Map<String, Value>>, &str)]) -> Option<&'a Value> {
    fields
        .iter()
        .find_map(|(record, key)| record.and_then(|record| record.get(*key)))
}

/// `decodeURIComponent`, or `None` where it throws.
fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Whether `text` starts with a URL scheme (`/^[a-z][a-z\d+.-]*:/i`).
fn has_scheme(text: &str) -> bool {
    let mut bytes = text.bytes();
    if !bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic()) {
        return false;
    }
    for byte in bytes {
        if byte == b':' {
            return true;
        }
        if !(byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-')) {
            return false;
        }
    }
    false
}

/// Whether `text` starts with a drive (`/^[a-z]:[\\/]/i`).
fn has_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// `localImagePath`: an image the tool saved on this machine, as a path.
fn local_image_path(image_path: Option<&str>) -> Option<String> {
    let image_path = image_path.filter(|path| !path.is_empty())?;
    if utf16_len(image_path) > TOOL_TEXT_LIMIT {
        return None;
    }
    let path = js_trim(image_path);
    if !is_workspace_image_preview_path(path) {
        return None;
    }
    if path
        .get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file://"))
    {
        let url = url::Url::parse(path).ok()?;
        if url
            .host_str()
            .is_some_and(|host| !host.is_empty() && host != "localhost")
        {
            return None;
        }
        let pathname = decode_uri_component(url.path())?;
        let bytes = pathname.as_bytes();
        let drive = bytes.len() >= 4
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
            && bytes[3] == b'/';
        return Some(if drive {
            pathname[1..].to_owned()
        } else {
            pathname
        });
    }
    (!has_scheme(path) || has_drive(path)).then(|| path.to_owned())
}

/// `hasTruncatedText`: whether bounding cut a text anywhere in the value.
fn has_truncated_text(value: Option<&Value>) -> bool {
    match value {
        Some(Value::String(text)) => text.starts_with(TOOL_TEXT_TRUNCATED),
        Some(Value::Object(object)) => object.values().any(|value| has_truncated_text(Some(value))),
        Some(Value::Array(entries)) => entries.iter().any(|value| has_truncated_text(Some(value))),
        _ => false,
    }
}

/// `{ ...entry, patch }`.
fn with_patch(entry: &Map<String, Value>, patch: Value) -> Value {
    let mut entry = entry.clone();
    entry.insert("patch".to_owned(), patch);
    Value::Object(entry)
}

/// `withAntigravityEditPatches`: the ACP adapter renders a diff's `patch.text` ahead of its bare
/// old and new snippets.
fn with_edit_patches(
    content: &[Value],
    data: &Map<String, Value>,
    read_pre_edit_file: Option<PreEditFileReader<'_>>,
) -> Vec<Value> {
    let omitted = || json!({ "format": "omitted" });
    content
        .iter()
        .map(|value| {
            let Some(entry) = value.as_object() else {
                return value.clone();
            };
            let path = match (entry.get("type"), entry.get("path")) {
                (Some(Value::String(kind)), Some(Value::String(path))) if kind == "diff" => path,
                _ => return value.clone(),
            };
            // Keep the first patch: once the edit runs, the file no longer holds the old text. A
            // later update's shared text budget can cut or drop it, and a cut patch would
            // misplace the hunk.
            if let Some(patch) = entry.get("patch") {
                let cut = matches!(patch, Value::Object(_) | Value::Array(_))
                    && patch.get("format").and_then(Value::as_str) != Some("omitted")
                    && !patch
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|text| !text.starts_with(TOOL_TEXT_TRUNCATED));
                return if cut {
                    with_patch(entry, omitted())
                } else {
                    value.clone()
                };
            }
            // Bounding keeps only the tail of long text, so a cut snippet cannot be located and a
            // cut old or new text would render the cut as file content.
            if [
                data.get("rawInput"),
                entry.get("oldText"),
                entry.get("newText"),
            ]
            .into_iter()
            .any(has_truncated_text)
            {
                return with_patch(entry, omitted());
            }
            match antigravity_edit_patch(
                path,
                data.get("rawInput"),
                data.get("locations"),
                read_pre_edit_file,
            ) {
                None => value.clone(),
                // A truncated patch would no longer parse, and bare snippets would render at
                // line 1.
                Some(AntigravityEditPatch::Omitted) => with_patch(entry, omitted()),
                Some(AntigravityEditPatch::Patch(text)) if utf16_len(&text) > TOOL_TEXT_LIMIT => {
                    with_patch(entry, omitted())
                }
                Some(AntigravityEditPatch::Patch(text)) => {
                    let patch = if is_antigravity_snippet_patch(&text) {
                        json!({ "format": "snippet", "text": text })
                    } else {
                        json!({ "text": text })
                    };
                    with_patch(entry, patch)
                }
            }
        })
        .collect()
}

/// `normalizeAntigravityToolCall`, reading the file an edit changes while the edit is pending.
pub fn normalize_antigravity_tool_call(tool_call: AcpToolCallState) -> AcpToolCallState {
    normalize_antigravity_tool_call_with(tool_call, &read_antigravity_pre_edit_file)
}

/// `normalizeAntigravityToolCall` with the reader of the file an edit changes.
pub fn normalize_antigravity_tool_call_with(
    tool_call: AcpToolCallState,
    read_pre_edit_file: PreEditFileReader<'_>,
) -> AcpToolCallState {
    let input = decode_native_tool_fields(tool_call.data.get("rawInput"));
    let output = decode_native_tool_fields(tool_call.data.get("rawOutput"));
    let native_command = first_field(&[
        (input, "CommandLine"),
        (input, "command_line"),
        (input, "commandLine"),
        (input, "command"),
        (output, "commandLine"),
        (output, "command_line"),
    ])
    .and_then(Value::as_str)
    .or(tool_call.command.as_deref());
    let command = native_command
        .map(js_trim)
        .filter(|command| !command.is_empty())
        .map(|command| bound_command_line(command, TOOL_TEXT_LIMIT));
    let native_cwd = first_field(&[
        (input, "Cwd"),
        (input, "WorkingDirectory"),
        (input, "working_dir"),
        (input, "workingDir"),
        (input, "cwd"),
        (output, "workingDir"),
        (output, "working_dir"),
    ])
    .and_then(Value::as_str);
    let cwd = native_cwd
        .map(js_trim)
        .filter(|cwd| !cwd.is_empty())
        .map(|cwd| bound_antigravity_tool_text(cwd, TOOL_TEXT_LIMIT));
    let aggregated_output = first_field(&[(output, "combinedOutput"), (output, "combined_output")])
        .and_then(Value::as_str)
        .map(|output| bound_command_text(output, TOOL_TEXT_LIMIT));
    let exit_code = first_field(&[(output, "exitCode"), (output, "exit_code")])
        .and_then(Value::as_f64)
        .map(|code| json!(code as i64));
    let image_path =
        local_image_path(first_field(&[(output, "imagePath")]).and_then(Value::as_str));

    let mut data = match sanitize_antigravity_tool_payload(&Value::Object(tool_call.data.clone())) {
        Some(Value::Object(data)) => data,
        _ => Map::new(),
    };
    let kind = tool_call
        .kind
        .clone()
        .or_else(|| command.as_ref().map(|_| "execute".to_owned()));
    if let Some(kind) = &kind {
        data.insert("kind".to_owned(), json!(kind));
    }
    if let Some(command) = &command {
        data.insert("command".to_owned(), json!(command));
    }
    if let Some(cwd) = &cwd {
        data.insert("cwd".to_owned(), json!(cwd));
    }
    if let Some(image_path) = image_path {
        data.insert("imagePath".to_owned(), json!(image_path));
    }
    if kind.as_deref() == Some("edit") {
        let content = data
            .get("content")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let has_diff = content
            .iter()
            .any(|entry| entry.get("type").and_then(Value::as_str) == Some("diff"));
        // Full-access edits report only a path; without a hunk the checkpoint diff is the review.
        let content = if has_diff {
            let reader = (tool_call.status == Some(AcpToolCallStatus::Pending))
                .then_some(read_pre_edit_file);
            with_edit_patches(&content, &data, reader)
        } else {
            let mut content = content;
            content.push(json!({ "type": "diff", "patch": { "format": "omitted" } }));
            content
        };
        data.insert("content".to_owned(), Value::Array(content));
    }
    if kind.as_deref() == Some("execute") {
        let mut item = js_spread(data.get("item"));
        let fields = [
            ("command", command.clone().map(Value::String)),
            ("cwd", cwd.map(Value::String)),
            ("aggregatedOutput", aggregated_output.map(Value::String)),
            ("exitCode", exit_code),
        ];
        for (key, value) in fields {
            if let Some(value) = value {
                item.insert(key.to_owned(), value);
            }
        }
        data.insert("item".to_owned(), Value::Object(item));
    }
    let detail = match &command {
        Some(command) => Some(command.clone()),
        None => tool_call
            .detail
            .as_deref()
            .map(|detail| bound_antigravity_tool_text(detail, TOOL_TEXT_LIMIT)),
    };
    let normalized = AcpToolCallState {
        kind,
        command: command.or(tool_call.command.clone()),
        title: tool_call
            .title
            .as_deref()
            .map(|title| bound_antigravity_tool_text(title, TOOL_TEXT_LIMIT)),
        detail,
        data,
        // The bounded data is a new copy, so it is never the very content or output the call
        // held before, as upstream's copy is not.
        output_identity: OutputIdentity::fresh(),
        ..tool_call
    };
    normalize_swarm_tool_presentation(normalized)
}
