//! The text a tool call's output shows, its exit code and its MCP result, ported from upstream's
//! `adapter.ts` (`appendToolContentText`, `acpMcpToolCallOutput`, `nonEmptyText`,
//! `decodeByteText`, `textFromUnknown`, `commandExitCode`, `acpProjectedCommandExitCode`, and
//! `toolOutputText`, `setToolOutputText` and `appendToolOutputText` from `makeAcpAdapterV2`).

use serde_json::{Map, Number, Value};
use tern_server_provider::tool_output::mcp_tool_result_output;
use tern_server_wire::schema::js_trim;

use super::ProjectedToolStatus;
use crate::model::AcpToolCallState;
use crate::policy::unknown_record;

/// The keys [`text_from_unknown`] reads text from, in order.
const TEXT_KEYS: [&str; 9] = [
    "output_for_prompt",
    "stdout",
    "stderr",
    "output",
    "combinedOutput",
    "combined_output",
    "content",
    "text",
    "message",
];

/// `{ type: "text", text }` and its `{ type: "content", content }` block.
fn text_content_block(text: &str) -> Value {
    let mut content = Map::new();
    content.insert("type".to_owned(), Value::String("text".to_owned()));
    content.insert("text".to_owned(), Value::String(text.to_owned()));
    let mut block = Map::new();
    block.insert("type".to_owned(), Value::String("content".to_owned()));
    block.insert("content".to_owned(), Value::Object(content));
    Value::Object(block)
}

/// `appendToolContentText`: `text` added to the last text block of a tool's content, or as a new
/// text block when the last block is not one.
pub(crate) fn append_tool_content_text(content: Option<&Value>, text: &str) -> Value {
    let mut next = content
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let last = next.last().and_then(Value::as_object);
    let last_content = last
        .and_then(|last| last.get("content"))
        .and_then(Value::as_object);
    let joined = match (last, last_content) {
        (Some(last), Some(last_content))
            if last.get("type").and_then(Value::as_str) == Some("content")
                && last_content.get("type").and_then(Value::as_str) == Some("text") =>
        {
            last_content
                .get("text")
                .and_then(Value::as_str)
                .map(|previous| {
                    let mut content = last_content.clone();
                    content.insert(
                        "text".to_owned(),
                        Value::String(format!("{previous}{text}")),
                    );
                    let mut block = last.clone();
                    block.insert("content".to_owned(), Value::Object(content));
                    Value::Object(block)
                })
        }
        _ => None,
    };
    match joined {
        Some(block) => *next.last_mut().expect("the last block was read") = block,
        None => next.push(text_content_block(text)),
    }
    Value::Array(next)
}

/// `acpMcpToolCallOutput`: an MCP call's `{ result, error }` output as the item shows it: the
/// result's output, the error message with it, or the output as it came.
pub(crate) fn acp_mcp_tool_call_output(raw_output: &Value) -> Value {
    let Some(record) = raw_output.as_object() else {
        return raw_output.clone();
    };
    if !record.contains_key("result") && !record.contains_key("error") {
        return raw_output.clone();
    }
    // `Some(Value::Null)` is `null`, which `??` passes over and `=== undefined` does not.
    let result_output = unknown_record(record.get("result")).and_then(|result| {
        mcp_tool_result_output(result.get("content"), result.get("structuredContent"))
    });
    let error_message = unknown_record(record.get("error"))
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str);
    let Some(error_message) = error_message else {
        return result_output
            .filter(|output| !output.is_null())
            .unwrap_or_else(|| raw_output.clone());
    };
    let mut output = Map::new();
    output.insert("error".to_owned(), Value::String(error_message.to_owned()));
    if let Some(result) = result_output {
        output.insert("result".to_owned(), result);
    }
    Value::Object(output)
}

/// `nonEmptyText`: the value trimmed when it is a nonblank string, else `fallback`.
pub(crate) fn non_empty_text(value: Option<&Value>, fallback: &str) -> String {
    value
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

/// `Number.isInteger(value)` for a JSON number.
fn integer_f64(number: &Number) -> Option<f64> {
    number
        .as_f64()
        .filter(|value| value.is_finite() && value.fract() == 0.0)
}

/// `decodeByteText`: a nonempty array of integers read as UTF-8 bytes, as `TextDecoder` reads
/// them: each wrapped to a byte, bad sequences replaced and a leading BOM dropped.
fn decode_byte_text(value: &Value) -> Option<String> {
    let entries = value.as_array().filter(|entries| !entries.is_empty())?;
    let bytes = entries
        .iter()
        .map(|entry| {
            let number = entry.as_number()?;
            if let Some(value) = number.as_i64() {
                return Some(value.rem_euclid(256) as u8);
            }
            if let Some(value) = number.as_u64() {
                return Some((value % 256) as u8);
            }
            integer_f64(number).map(|value| value.rem_euclid(256.0) as u8)
        })
        .collect::<Option<Vec<u8>>>()?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    (!text.is_empty()).then(|| text.to_owned())
}

/// `textFromUnknown`: the text a tool's output holds: the string itself, decoded bytes, the
/// nonempty texts of an array joined by line breaks, or the first text under the output keys of
/// a record, then under its `Result` or `result`.
pub(crate) fn text_from_unknown(value: &Value) -> Option<String> {
    if let Value::String(text) = value {
        return Some(text.clone());
    }
    if let Some(text) = decode_byte_text(value) {
        return Some(text);
    }
    match value {
        Value::Array(entries) => {
            let parts: Vec<String> = entries
                .iter()
                .filter_map(text_from_unknown)
                .filter(|text| !text.is_empty())
                .collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        Value::Object(record) => {
            for key in TEXT_KEYS {
                let Some(direct) = record.get(key) else {
                    continue;
                };
                if let Some(text) = direct.as_str().filter(|text| !text.is_empty()) {
                    return Some(text.to_owned());
                }
                if let Some(text) = decode_byte_text(direct) {
                    return Some(text);
                }
                if let Some(text) = text_from_unknown(direct).filter(|text| !text.is_empty()) {
                    return Some(text);
                }
            }
            let result = record
                .get("Result")
                .filter(|value| value.is_object())
                .or_else(|| record.get("result").filter(|value| value.is_object()))?;
            text_from_unknown(result)
        }
        _ => None,
    }
}

/// `commandExitCode`: the integer at `exitCode`, `exit_code` or `code`. An integer written with a
/// fraction (`0.0`) comes back as the integer JavaScript would print.
pub(crate) fn command_exit_code(value: Option<&Value>) -> Option<Number> {
    let record = unknown_record(value)?;
    ["exitCode", "exit_code", "code"]
        .into_iter()
        .find_map(|key| {
            let number = record.get(key)?.as_number()?;
            if number.is_i64() || number.is_u64() {
                return Some(number.clone());
            }
            let value = integer_f64(number)?;
            Some(if value.abs() < 9_007_199_254_740_992.0 {
                Number::from(value as i64)
            } else {
                number.clone()
            })
        })
}

/// `acpProjectedCommandExitCode`: the exit code only once the command ended. Mid-stream Grok Bash
/// re-reports carry exit code 0 while still in progress, and an interrupted tool must not keep
/// that stale success.
pub(crate) fn acp_projected_command_exit_code(
    status: ProjectedToolStatus,
    raw_output: Option<&Value>,
) -> Option<Number> {
    match status {
        ProjectedToolStatus::Completed | ProjectedToolStatus::Failed => {
            command_exit_code(raw_output)
        }
        _ => None,
    }
}

/// `toolOutputText`: the text a tool call's raw output holds, or `""`.
pub(crate) fn tool_output_text(tool_call: &AcpToolCallState) -> String {
    let raw_output = tool_call.data.get("rawOutput");
    if let Some(Value::String(text)) = raw_output {
        return text.clone();
    }
    if let Some(text) = raw_output
        .and_then(Value::as_object)
        .and_then(|record| record.get("text"))
        .and_then(Value::as_str)
    {
        return text.to_owned();
    }
    raw_output.and_then(text_from_unknown).unwrap_or_default()
}

/// `setToolOutputText`: the tool call with `{ type: "Text", text }` as its raw output.
///
/// Upstream makes a new object, which `===` tells apart from the old one; the caller refreshes
/// `output_identity` where that matters, since its raw output token is private to the model.
pub(crate) fn set_tool_output_text(
    mut tool_call: AcpToolCallState,
    text: &str,
) -> AcpToolCallState {
    let mut raw_output = Map::new();
    raw_output.insert("type".to_owned(), Value::String("Text".to_owned()));
    raw_output.insert("text".to_owned(), Value::String(text.to_owned()));
    tool_call
        .data
        .insert("rawOutput".to_owned(), Value::Object(raw_output));
    tool_call
}

/// `appendToolOutputText`: the tool call with `append_output` added to its output text.
pub(crate) fn append_tool_output_text(
    tool_call: AcpToolCallState,
    append_output: &str,
) -> AcpToolCallState {
    if append_output.is_empty() {
        return tool_call;
    }
    let text = format!("{}{append_output}", tool_output_text(&tool_call));
    set_tool_output_text(tool_call, &text)
}
