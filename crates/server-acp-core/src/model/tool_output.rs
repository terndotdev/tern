//! How much of a tool call's output is kept, ported from upstream's `runtimeModel.ts`: agents
//! resend cumulative output, so content text and raw output are cut to a tail, and content
//! entries are reduced to what a card shows.

use serde_json::{Map, Value, json};

use super::content::acp_content_block_display_text;
use super::js::{bounded_trimmed, js_slice, js_trim, utf16_len};

/// The most UTF-16 code units of tool call output text that are kept.
pub const TOOL_CALL_CONTENT_MAX_CHARS: usize = 8_000;
/// What the kept tail of cut output starts with.
pub const TOOL_CALL_CONTENT_TRUNCATION_MARKER: &str = "[Earlier output truncated]\n\n";

/// The raw output fields that can hold cumulative text.
pub const RAW_OUTPUT_TEXT_FIELDS: [&str; 4] = ["content", "stdout", "stderr", "output"];

/// The tail to keep, or `None` when the text fits or an adapter already bounded it. The tail is
/// whole characters: a tail starting inside a surrogate pair drops that half, as upstream does.
fn retained_tool_call_output_tail(text: &str) -> Option<String> {
    let length = utf16_len(text);
    let marker_length = TOOL_CALL_CONTENT_TRUNCATION_MARKER.len();
    if length <= TOOL_CALL_CONTENT_MAX_CHARS
        || (text.starts_with(TOOL_CALL_CONTENT_TRUNCATION_MARKER)
            && length <= TOOL_CALL_CONTENT_MAX_CHARS + marker_length)
    {
        return None;
    }
    let mut units = 0;
    let mut start = text.len();
    for (index, c) in text.char_indices().rev() {
        if units + c.len_utf16() > TOOL_CALL_CONTENT_MAX_CHARS {
            break;
        }
        units += c.len_utf16();
        start = index;
    }
    Some(text[start..].to_owned())
}

fn bound_tool_call_output_text(text: &str) -> String {
    match retained_tool_call_output_tail(text) {
        None => text.to_owned(),
        Some(tail) => format!("{TOOL_CALL_CONTENT_TRUNCATION_MARKER}{tail}"),
    }
}

/// The raw output with its long text fields cut to a tail, and whether any was cut. rawOutput can
/// duplicate cumulative output and bypass content limits.
pub fn bound_tool_call_raw_output(raw_output: &Value) -> (Value, bool) {
    let Some(record) = raw_output.as_object() else {
        return (raw_output.clone(), false);
    };
    let mut changed = false;
    let mut bounded = record.clone();
    for field in RAW_OUTPUT_TEXT_FIELDS {
        if let Some(value) = record.get(field).and_then(Value::as_str)
            && utf16_len(value) > TOOL_CALL_CONTENT_MAX_CHARS
        {
            bounded.insert(
                field.to_owned(),
                Value::String(bound_tool_call_output_text(value)),
            );
            changed = true;
        }
    }
    (Value::Object(bounded), changed)
}

/// The text of a `content` entry holding a text block (`toolCallContentText`).
pub fn tool_call_content_text(entry: &Value) -> Option<&str> {
    if entry.get("type").and_then(Value::as_str) != Some("content") {
        return None;
    }
    let content = entry.get("content")?;
    if content.get("type").and_then(Value::as_str) != Some("text") {
        return None;
    }
    content.get("text").and_then(Value::as_str)
}

fn text_entry(text: String) -> Value {
    json!({ "type": "content", "content": { "type": "text", "text": text } })
}

fn bound_tool_call_content_entries(content: &[Value]) -> Vec<Value> {
    content
        .iter()
        .map(|entry| match tool_call_content_text(entry) {
            Some(text) if utf16_len(text) > TOOL_CALL_CONTENT_MAX_CHARS => {
                let trimmed = js_trim(text);
                text_entry(bound_tool_call_output_text(if trimmed.is_empty() {
                    text
                } else {
                    trimmed
                }))
            }
            _ => entry.clone(),
        })
        .collect()
}

/// The text a tool call's content shows and its entries with long text bounded
/// (`extractTextContentFromToolCallContent`); both `None` when there is no content array.
pub struct ExtractedToolCallContent {
    pub text: Option<String>,
    pub content: Option<Vec<Value>>,
}

pub fn extract_text_content_from_tool_call_content(
    content: Option<&Value>,
) -> ExtractedToolCallContent {
    let Some(content) = content.and_then(Value::as_array) else {
        return ExtractedToolCallContent {
            text: None,
            content: None,
        };
    };
    let chunks: Vec<&str> = content
        .iter()
        .filter_map(tool_call_content_text)
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .collect();
    if chunks.is_empty() {
        return ExtractedToolCallContent {
            text: None,
            content: Some(bound_tool_call_content_entries(content)),
        };
    }
    let joined = chunks.join("\n");
    match retained_tool_call_output_tail(&joined) {
        None => ExtractedToolCallContent {
            text: Some(joined),
            content: Some(bound_tool_call_content_entries(content)),
        },
        Some(tail) => {
            let content = distribute_retained_tail_across_content(content, &tail);
            ExtractedToolCallContent {
                text: Some(format!("{TOOL_CALL_CONTENT_TRUNCATION_MARKER}{tail}")),
                content: Some(content),
            }
        }
    }
}

/// The entries with their text cut to the part of the joined text the tail keeps; text entries
/// the tail leaves out are dropped, and the first kept one starts with the truncation marker.
fn distribute_retained_tail_across_content(content: &[Value], tail: &str) -> Vec<Value> {
    struct TextRange<'a> {
        start: usize,
        end: usize,
        text: &'a str,
    }
    let mut ranges: Vec<Option<TextRange<'_>>> = Vec::with_capacity(content.len());
    let mut offset = 0;
    let mut seen_text = false;
    for entry in content {
        let text = tool_call_content_text(entry)
            .map(js_trim)
            .filter(|text| !text.is_empty());
        let Some(text) = text else {
            ranges.push(None);
            continue;
        };
        if seen_text {
            offset += 1;
        }
        seen_text = true;
        let start = offset;
        let end = offset + utf16_len(text);
        ranges.push(Some(TextRange { start, end, text }));
        offset = end;
    }
    let tail_start = offset.saturating_sub(utf16_len(tail));
    let mut marker_pending = true;
    let mut out = Vec::new();
    for (entry, range) in content.iter().zip(&ranges) {
        if tool_call_content_text(entry).is_none() {
            out.push(entry.clone());
            continue;
        }
        let Some(range) = range else {
            continue;
        };
        let overlap_start = range.start.max(tail_start);
        let overlap_end = range.end.min(offset);
        if overlap_end <= overlap_start {
            continue;
        }
        let mut piece = js_slice(
            range.text,
            overlap_start - range.start,
            overlap_end - range.start,
        );
        if marker_pending {
            piece = format!("{TOOL_CALL_CONTENT_TRUNCATION_MARKER}{piece}");
            marker_pending = false;
        }
        out.push(text_entry(piece));
    }
    out
}

/// The entries reduced to what a card shows (`sanitizeAcpToolCallContent`): content blocks become
/// their display text, diffs keep their paths and text, terminals their id, and content of a type
/// this client does not know only its bounded type name. An entry of no known type becomes `null`,
/// as the `undefined` upstream leaves serializes.
pub fn sanitize_acp_tool_call_content(content: &[Value]) -> Vec<Value> {
    content
        .iter()
        .map(|entry| match entry.get("type").and_then(Value::as_str) {
            Some("content") => text_entry(
                entry
                    .get("content")
                    .and_then(acp_content_block_display_text)
                    .unwrap_or_default(),
            ),
            Some("diff") => {
                let mut out = Map::new();
                out.insert("type".to_owned(), Value::String("diff".to_owned()));
                if let Some(changes) = entry.get("changes") {
                    out.insert("changes".to_owned(), changes.clone());
                    if let Some(patch) = entry.get("patch") {
                        out.insert("patch".to_owned(), patch.clone());
                    }
                } else {
                    for key in ["path", "oldText", "newText"] {
                        if let Some(value) = entry.get(key) {
                            out.insert(key.to_owned(), value.clone());
                        }
                    }
                }
                Value::Object(out)
            }
            Some("terminal") => {
                let mut out = Map::new();
                out.insert("type".to_owned(), Value::String("terminal".to_owned()));
                if let Some(id) = entry.get("terminalId") {
                    out.insert("terminalId".to_owned(), id.clone());
                }
                Value::Object(out)
            }
            Some("_tern_unknown") => {
                let original = bounded_trimmed(entry.get("originalType").and_then(Value::as_str), 128);
                json!({
                    "type": "_tern_unknown",
                    "originalType": if original.is_empty() { "unknown".to_owned() } else { original },
                    "raw": null,
                })
            }
            _ => Value::Null,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_whole_characters_in_a_tail() {
        let text = format!(
            "{}{}",
            "🙂".repeat(10),
            "x".repeat(TOOL_CALL_CONTENT_MAX_CHARS - 1)
        );
        let tail = retained_tool_call_output_tail(&text).expect("too long");
        assert_eq!(utf16_len(&tail), TOOL_CALL_CONTENT_MAX_CHARS - 1);
        assert!(tail.starts_with('x'));
        let bounded = format!("{TOOL_CALL_CONTENT_TRUNCATION_MARKER}{}", "y".repeat(8_000));
        assert_eq!(retained_tool_call_output_tail(&bounded), None);
    }

    #[test]
    fn bounds_long_raw_output_fields_only() {
        let raw = json!({ "stdout": "a".repeat(9_000), "exitCode": 0, "stderr": "short" });
        let (bounded, changed) = bound_tool_call_raw_output(&raw);
        assert!(changed);
        let stdout = bounded["stdout"].as_str().unwrap();
        assert!(stdout.starts_with(TOOL_CALL_CONTENT_TRUNCATION_MARKER));
        assert_eq!(
            utf16_len(stdout),
            8_000 + TOOL_CALL_CONTENT_TRUNCATION_MARKER.len()
        );
        assert_eq!(bounded["stderr"], "short");
        assert_eq!(
            bound_tool_call_raw_output(&json!({ "exitCode": 0 })),
            (json!({ "exitCode": 0 }), false)
        );
    }
}
