//! The file changes an ACP tool call names and the patch it shows, ported from upstream's
//! `adapter.ts` (`structuredFileChanges`, `acpToolCallSnippetEdit`,
//! `acpToolCallDiffUnpreviewable` and `acpToolCallDiffPatch`).

use serde_json::{Map, Value};
use tern_server_provider::text_diff::{format_patch_file_headers_only, structured_patch};
use tern_server_wire::schema::{is_js_whitespace, js_trim};

use crate::model::AcpToolCallState;
use crate::policy::unknown_record;

/// Bound diff search to protect the event loop; empty-sided diffs need no search.
pub(crate) const ACP_V1_DIFF_MAX_EDITS: usize = 1_000;

/// The trimmed string at `key`, or `""`.
fn trimmed_field<'a>(record: Option<&'a Map<String, Value>>, key: &str) -> &'a str {
    record
        .and_then(|record| record.get(key))
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or("")
}

/// The `diff` blocks of a tool call's content.
fn diff_blocks(content: Option<&Value>) -> Vec<&Map<String, Value>> {
    content
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|diff| diff.get("type").and_then(Value::as_str) == Some("diff"))
        .collect()
}

/// `structuredFileChanges`: every change a `diff` block lists with an operation and a path, as
/// `{ operation, path, oldPath?, fileType?, mimeType? }`, trimmed.
pub fn structured_file_changes(tool_call: &AcpToolCallState) -> Vec<Map<String, Value>> {
    let Some(content) = tool_call.data.get("content") else {
        return Vec::new();
    };
    if !content.is_array() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for diff in diff_blocks(Some(content)) {
        let Some(changes) = diff.get("changes").and_then(Value::as_array) else {
            continue;
        };
        for candidate in changes {
            let change = unknown_record(Some(candidate));
            let operation = trimmed_field(change, "operation");
            let path = trimmed_field(change, "path");
            if operation.is_empty() || path.is_empty() {
                continue;
            }
            let mut entry = Map::new();
            entry.insert("operation".to_owned(), Value::String(operation.to_owned()));
            entry.insert("path".to_owned(), Value::String(path.to_owned()));
            for key in ["oldPath", "fileType", "mimeType"] {
                let value = trimmed_field(change, key);
                if !value.is_empty() {
                    entry.insert(key.to_owned(), Value::String(value.to_owned()));
                }
            }
            out.push(entry);
        }
    }
    out
}

/// `acpToolCallSnippetEdit`: the recorded `(oldStr, newStr)` of the one `diff` block when its
/// patch is a `snippet`, which has no known location, so no view numbers it from line 1.
pub fn acp_tool_call_snippet_edit(content: Option<&Value>) -> Option<(String, String)> {
    let diffs = diff_blocks(content);
    let [diff] = diffs.as_slice() else {
        return None;
    };
    let format = unknown_record(diff.get("patch"))
        .and_then(|patch| patch.get("format"))
        .and_then(Value::as_str);
    if format != Some("snippet") {
        return None;
    }
    let old_text = diff.get("oldText").and_then(Value::as_str)?;
    let new_text = diff.get("newText").and_then(Value::as_str)?;
    Some((old_text.to_owned(), new_text.to_owned()))
}

/// `acpToolCallDiffUnpreviewable`: whether a flavor marked a diff `omitted` (too large) or
/// `snippet` (line unknown); the checkpoint diff shows it instead.
pub fn acp_tool_call_diff_unpreviewable(content: Option<&Value>) -> bool {
    content
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|entry| {
            let format = unknown_record(Some(entry))
                .and_then(|entry| unknown_record(entry.get("patch")))
                .and_then(|patch| patch.get("format"))
                .and_then(Value::as_str);
            matches!(format, Some("omitted" | "snippet"))
        })
}

/// `JSON.stringify(text)`.
fn json_string(text: &str) -> String {
    #[expect(
        clippy::expect_used,
        reason = "serializing a string to an in-memory buffer is infallible"
    )]
    let encoded = serde_json::to_string(text).expect("a string serializes");
    encoded
}

/// `/^diff --git /m.test(text)`: whether a line starts with a Git header, lines split at every
/// JavaScript line terminator.
fn has_git_header(text: &str) -> bool {
    const HEADER: &str = "diff --git ";
    text.starts_with(HEADER)
        || text
            .match_indices(['\n', '\r', '\u{2028}', '\u{2029}'])
            .any(|(index, terminator)| text[index + terminator.len()..].starts_with(HEADER))
}

/// The patch of one `diff` block, and the path to give it a Git header when another has one.
fn diff_block_patch(diff: &Map<String, Value>) -> Option<(String, Option<&str>)> {
    if let Some(text) = unknown_record(diff.get("patch"))
        .and_then(|patch| patch.get("text"))
        .and_then(Value::as_str)
    {
        let format = unknown_record(diff.get("patch"))
            .and_then(|patch| patch.get("format"))
            .and_then(Value::as_str);
        let change = match diff.get("changes").and_then(Value::as_array) {
            Some(changes) if changes.len() == 1 => unknown_record(changes.first()),
            _ => None,
        };
        let hunks = text.trim_start_matches(is_js_whitespace);
        let change_path = change
            .and_then(|change| change.get("path"))
            .and_then(Value::as_str);
        if let (Some("git_patch"), true, Some(change), Some(path)) =
            (format, hunks.starts_with("@@ "), change, change_path)
        {
            let old_path = change
                .get("oldPath")
                .and_then(Value::as_str)
                .unwrap_or(path);
            let operation = change.get("operation").and_then(Value::as_str);
            let quoted_old = json_string(&format!("a/{old_path}"));
            let quoted_new = json_string(&format!("b/{path}"));
            let before = if operation == Some("add") {
                "/dev/null"
            } else {
                &quoted_old
            };
            let after = if operation == Some("delete") {
                "/dev/null"
            } else {
                &quoted_new
            };
            return Some((
                format!("diff --git {quoted_old} {quoted_new}\n--- {before}\n+++ {after}\n{hunks}"),
                None,
            ));
        }
        return Some((text.to_owned(), None));
    }
    let path = diff.get("path").and_then(Value::as_str)?;
    let new_text = diff.get("newText").and_then(Value::as_str)?;
    let old_text = diff.get("oldText").and_then(Value::as_str);
    // `oldText && diff.newText`: both nonempty.
    let max_edit_length = (old_text.is_some_and(|old| !old.is_empty()) && !new_text.is_empty())
        .then_some(ACP_V1_DIFF_MAX_EDITS);
    let structured = structured_patch(
        if old_text.is_none() {
            "/dev/null"
        } else {
            path
        },
        path,
        old_text.unwrap_or(""),
        new_text,
        3,
        max_edit_length,
    )?;
    if structured.hunks.is_empty() {
        return None;
    }
    Some((format_patch_file_headers_only(&structured), Some(path)))
}

/// `acpToolCallDiffPatch`: the unified diff of a tool call's `diff` blocks: each block's patch
/// text, with Git headers for a bare hunk of one known change, or a patch made from its recorded
/// old and new text. Once any section has a Git header, every made one gets its own, since diff
/// parsers split at Git headers. `None` when a block is unpreviewable or none has a patch.
pub fn acp_tool_call_diff_patch(content: Option<&Value>) -> Option<String> {
    if !content.is_some_and(Value::is_array) || acp_tool_call_diff_unpreviewable(content) {
        return None;
    }
    let patches: Vec<(String, Option<&str>)> = diff_blocks(content)
        .into_iter()
        .filter_map(diff_block_patch)
        .collect();
    if patches.is_empty() {
        return None;
    }
    let git_header = patches.iter().any(|(text, _)| has_git_header(text));
    let sections: Vec<String> = patches
        .into_iter()
        .map(|(text, path)| match path {
            Some(path) if git_header => format!(
                "diff --git {} {}\n{text}",
                json_string(&format!("a/{path}")),
                json_string(&format!("b/{path}")),
            ),
            _ => text,
        })
        .collect();
    Some(sections.join("\n"))
}
