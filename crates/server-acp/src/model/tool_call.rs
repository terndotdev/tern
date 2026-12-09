//! An ACP tool call as tern keeps it, ported from upstream's `runtimeModel.ts`:
//! [`AcpToolCallState`], how one notification becomes a state (`makeToolCallState`) and how a later
//! one merges into it (`mergeToolCallState`).

use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use regex::Regex;
use serde_json::{Map, Value};
use tern_server_provider::tool_activity::{
    ToolActivityPresentationInput, derive_tool_activity_presentation, merge_tool_activity_data,
};

use super::js::{as_record, js_trim};
use super::tool_output::{
    bound_tool_call_raw_output, extract_text_content_from_tool_call_content,
    sanitize_acp_tool_call_content,
};
use crate::policy::{AcpChangedPaths, acp_changed_paths_of_parts, merge_acp_changed_paths};

/// A tool call's status as tern shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpToolCallStatus {
    /// Not started.
    Pending,
    /// Running.
    InProgress,
    /// Waiting on the user.
    RequiresAction,
    /// Done.
    Completed,
    /// Failed or cancelled.
    Failed,
}

impl AcpToolCallStatus {
    /// The wire string upstream uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "inProgress",
            Self::RequiresAction => "requiresAction",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    /// Whether the call has ended.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed)
    }
}

/// Which notification put the values at `data.content` and `data.rawOutput`, standing in for the
/// JavaScript object identity upstream compares with `===` when it decides whether a tool call's
/// output changed. Every notification that carries one gets a new token, and a merge keeps the
/// token of the value it keeps. It never takes part in equality.
#[derive(Clone, Copy, Debug, Default)]
pub struct OutputIdentity {
    content: Option<u64>,
    raw_output: Option<u64>,
}

impl PartialEq for OutputIdentity {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl OutputIdentity {
    /// New tokens for both values, for a state whose data was copied: a copy is never the very
    /// value another state holds, as a JavaScript copy is not.
    pub fn fresh() -> Self {
        Self {
            content: Some(fresh_identity()),
            raw_output: Some(fresh_identity()),
        }
    }
}

fn fresh_identity() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// An ACP tool call as tern keeps it (`AcpToolCallState`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AcpToolCallState {
    /// The call's id, trimmed.
    pub tool_call_id: String,
    /// The ACP tool kind, trimmed.
    pub kind: Option<String>,
    /// The summary the card shows.
    pub title: Option<String>,
    /// Its status.
    pub status: Option<AcpToolCallStatus>,
    /// The command it runs, when it is one.
    pub command: Option<String>,
    /// The detail the card shows.
    pub detail: Option<String>,
    /// The tool data the card and the rows read, keys in upstream's order.
    pub data: Map<String, Value>,
    /// Every path any notification of this call named, as sent, or unknown; `None` when none did.
    /// It only grows: `data.locations` is what the card shows and a later update replaces it.
    pub changed_paths: Option<AcpChangedPaths>,
    /// Where `data.content` and `data.rawOutput` came from; see [`OutputIdentity`].
    pub output_identity: OutputIdentity,
}

impl AcpToolCallState {
    /// The state as upstream serializes it.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert(
            "toolCallId".to_owned(),
            Value::String(self.tool_call_id.clone()),
        );
        let strings = [
            ("kind", self.kind.as_deref()),
            ("title", self.title.as_deref()),
            ("status", self.status.map(AcpToolCallStatus::as_str)),
            ("command", self.command.as_deref()),
            ("detail", self.detail.as_deref()),
        ];
        for (key, value) in strings {
            if let Some(value) = value {
                out.insert(key.to_owned(), Value::String(value.to_owned()));
            }
        }
        out.insert("data".to_owned(), Value::Object(self.data.clone()));
        if let Some(changed_paths) = &self.changed_paths {
            out.insert("changedPaths".to_owned(), changed_paths.to_json());
        }
        Value::Object(out)
    }

    /// Whether `data.content` is the very value `other` holds, as JavaScript's `===` reads it.
    pub fn same_content(&self, other: &Self) -> bool {
        js_identical(
            self.data.get("content"),
            self.output_identity.content,
            other.data.get("content"),
            other.output_identity.content,
        )
    }

    /// Whether `data.rawOutput` is the very value `other` holds, as JavaScript's `===` reads it.
    pub fn same_raw_output(&self, other: &Self) -> bool {
        js_identical(
            self.data.get("rawOutput"),
            self.output_identity.raw_output,
            other.data.get("rawOutput"),
            other.output_identity.raw_output,
        )
    }
}

fn js_identical(
    left: Option<&Value>,
    left_id: Option<u64>,
    right: Option<&Value>,
    right_id: Option<u64>,
) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(Value::Object(_) | Value::Array(_)), _)
        | (_, Some(Value::Object(_) | Value::Array(_))) => left_id.is_some() && left_id == right_id,
        (Some(Value::Number(left)), Some(Value::Number(right))) => left.as_f64() == right.as_f64(),
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// The fields of an ACP tool call that make a state, each `None` when absent; a JSON `null`
/// clears the field.
#[derive(Clone, Copy, Debug, Default)]
pub struct ToolCallInput<'a> {
    pub tool_call_id: &'a str,
    pub name: Option<&'a Value>,
    pub title: Option<&'a Value>,
    pub kind: Option<&'a Value>,
    pub status: Option<&'a Value>,
    pub raw_input: Option<&'a Value>,
    pub raw_output: Option<&'a Value>,
    pub content: Option<&'a Value>,
    pub locations: Option<&'a Value>,
    pub meta: Option<&'a Value>,
}

impl<'a> ToolCallInput<'a> {
    /// The fields of an ACP `ToolCallUpdate` object.
    pub fn of_update(update: &'a Value) -> Self {
        Self {
            tool_call_id: update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or(""),
            name: update.get("name"),
            title: update.get("title"),
            kind: update.get("kind"),
            status: update.get("status"),
            raw_input: update.get("rawInput"),
            raw_output: update.get("rawOutput"),
            content: update.get("content"),
            locations: update.get("locations"),
            meta: update.get("_meta"),
        }
    }
}

fn normalize_tool_call_status(
    raw: Option<&Value>,
    fallback: Option<AcpToolCallStatus>,
) -> Option<AcpToolCallStatus> {
    match raw.and_then(Value::as_str) {
        Some("pending") => Some(AcpToolCallStatus::Pending),
        Some("in_progress" | "inProgress") => Some(AcpToolCallStatus::InProgress),
        Some("completed") => Some(AcpToolCallStatus::Completed),
        Some("failed" | "cancelled") => Some(AcpToolCallStatus::Failed),
        _ => fallback,
    }
}

/// A command as sent, or its parts joined. `verbatim` keeps each string as the agent sent it: an
/// approval shows that text, edges included.
fn normalize_command_value(value: Option<&Value>, verbatim: bool) -> Option<String> {
    match value? {
        Value::String(value) if !js_trim(value).is_empty() => Some(if verbatim {
            value.clone()
        } else {
            js_trim(value).to_owned()
        }),
        Value::Array(entries) => {
            let parts: Vec<&str> = entries
                .iter()
                .filter_map(Value::as_str)
                .filter(|entry| !js_trim(entry).is_empty())
                .map(|entry| if verbatim { entry } else { js_trim(entry) })
                .collect();
            (!parts.is_empty()).then(|| parts.join(" "))
        }
        _ => None,
    }
}

static BACKTICK_COMMAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("`([^`]+)`").expect("valid regex"));

fn extract_command_from_title(title: Option<&str>, verbatim: bool) -> Option<String> {
    let title = title.filter(|title| !title.is_empty())?;
    let command = BACKTICK_COMMAND.captures(title)?.get(1)?.as_str();
    if js_trim(command).is_empty() {
        return None;
    }
    Some(if verbatim { command } else { js_trim(command) }.to_owned())
}

/// The command a tool call runs (`extractToolCallCommand`): its raw input's `command`, or
/// `executable` and `args`, or for an execute call a command in backticks in its title.
pub fn extract_tool_call_command(
    raw_input: Option<&Value>,
    title: Option<&str>,
    kind: Option<&str>,
    verbatim: bool,
) -> Option<String> {
    if let Some(raw_input) = as_record(raw_input) {
        if let Some(command) = normalize_command_value(raw_input.get("command"), verbatim) {
            return Some(command);
        }
        let executable = raw_input
            .get("executable")
            .and_then(Value::as_str)
            .map(js_trim)
            .unwrap_or("");
        let args = normalize_command_value(raw_input.get("args"), verbatim);
        match (executable.is_empty(), args) {
            (false, Some(args)) => return Some(format!("{executable} {args}")),
            (false, None) => return Some(executable.to_owned()),
            _ => {}
        }
    }
    // Only execute tools may treat titles as commands.
    if kind != Some("execute") {
        return None;
    }
    extract_command_from_title(title, verbatim)
}

fn file_path_from_tool_value(value: Option<&Value>) -> Option<&str> {
    let trimmed = js_trim(value?.as_str()?);
    (!trimmed.is_empty()).then_some(trimmed)
}

/// The locations a card shows (`locationsFromToolCallInput`): the call's locations, its diffs'
/// paths and the path keys of its raw input and output, trimmed and each once. An empty or null
/// `locations` clears them.
fn locations_from_tool_call_input(input: &ToolCallInput<'_>) -> Option<Vec<Value>> {
    match input.locations {
        Some(Value::Null) => return Some(Vec::new()),
        Some(Value::Array(locations)) if locations.is_empty() => return Some(Vec::new()),
        _ => {}
    }
    let mut locations: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    if let Some(Value::Array(entries)) = input.locations {
        for location in entries {
            let Some(path) = file_path_from_tool_value(location.get("path")) else {
                continue;
            };
            if seen.iter().any(|seen| seen == path) {
                continue;
            }
            seen.push(path.to_owned());
            let mut location = location.as_object().cloned().unwrap_or_default();
            location.insert("path".to_owned(), Value::String(path.to_owned()));
            locations.push(Value::Object(location));
        }
    }
    let mut push_path = |value: Option<&Value>| {
        let Some(path) = file_path_from_tool_value(value) else {
            return;
        };
        if seen.iter().any(|seen| seen == path) {
            return;
        }
        seen.push(path.to_owned());
        let mut location = Map::new();
        location.insert("path".to_owned(), Value::String(path.to_owned()));
        locations.push(Value::Object(location));
    };
    if let Some(Value::Array(content)) = input.content {
        for entry in content {
            if entry.get("type").and_then(Value::as_str) == Some("diff")
                && let Some(path) = entry.get("path")
            {
                push_path(Some(path));
            }
        }
    }
    for record in [as_record(input.raw_input), as_record(input.raw_output)]
        .into_iter()
        .flatten()
    {
        for key in ["path", "filePath", "file_path"] {
            push_path(record.get(key));
        }
    }
    (!locations.is_empty()).then_some(locations)
}

/// The ACP tool kind, trimmed, when it is a nonblank string.
pub fn normalize_tool_kind(kind: Option<&Value>) -> Option<String> {
    let kind = js_trim(kind?.as_str()?);
    (!kind.is_empty()).then(|| kind.to_owned())
}

/// The `ToolLifecycleItemType` an ACP tool kind shows as.
fn canonical_item_type_from_acp_tool_kind(kind: Option<&str>) -> &'static str {
    match kind {
        Some("execute") => "command_execution",
        Some("edit" | "delete" | "move") => "file_change",
        Some("search" | "fetch") => "web_search",
        _ => "dynamic_tool_call",
    }
}

const TOOL_FALLBACK_SUMMARY: &str = "Tool";

/// The state one notification describes (`makeToolCallState`), or `None` for a blank id.
pub fn make_tool_call_state(
    input: ToolCallInput<'_>,
    fallback_status: Option<AcpToolCallStatus>,
) -> Option<AcpToolCallState> {
    let tool_call_id = js_trim(input.tool_call_id);
    if tool_call_id.is_empty() {
        return None;
    }
    let title = input
        .title
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|title| !title.is_empty());
    let kind = normalize_tool_kind(input.kind);
    let command = extract_tool_call_command(input.raw_input, title, kind.as_deref(), false);
    let extracted = extract_text_content_from_tool_call_content(input.content);
    let text_content = extracted.text;
    let normalized_title = title.filter(|title| {
        let lower = title.to_lowercase();
        lower != "terminal" && lower != "tool call"
    });
    let mut data = Map::new();
    data.insert(
        "toolCallId".to_owned(),
        Value::String(tool_call_id.to_owned()),
    );
    // ACP v2 clears a field set to null; mergeToolCallState consumes these markers.
    let clearable = [
        ("name", input.name),
        ("title", input.title),
        ("kind", input.kind),
        ("status", input.status),
        ("content", input.content),
        ("rawInput", input.raw_input),
        ("meta", input.meta),
    ];
    for (key, value) in clearable {
        if value.is_some_and(Value::is_null) {
            data.insert(key.to_owned(), Value::Null);
        }
    }
    if let Some(name) = input.name.filter(|name| !name.is_null()) {
        data.insert("name".to_owned(), name.clone());
    }
    if let Some(kind) = &kind {
        data.insert("kind".to_owned(), Value::String(kind.clone()));
    }
    if let Some(title) = title {
        // Identity checks need the verbatim title; presentation summarizes the state title.
        data.insert("title".to_owned(), Value::String(title.to_owned()));
    }
    if let Some(command) = &command {
        data.insert("command".to_owned(), Value::String(command.clone()));
    }
    if let Some(raw_input) = input.raw_input {
        data.insert("rawInput".to_owned(), raw_input.clone());
    }
    let meta = input.meta.filter(|meta| meta.is_object());
    if let Some(meta) = meta {
        // goose, qwen, and claude-acp may identify MCP calls only in metadata.
        data.insert("meta".to_owned(), meta.clone());
    }
    let mut output_identity = OutputIdentity::default();
    if let Some(raw_output) = input.raw_output {
        let (bounded, _) = bound_tool_call_raw_output(raw_output);
        if bounded.is_object() || bounded.is_array() {
            output_identity.raw_output = Some(fresh_identity());
        }
        data.insert("rawOutput".to_owned(), bounded);
    }
    if let Some(Value::Array(content)) = input.content {
        let entries = extracted.content.as_deref().unwrap_or(content);
        data.insert(
            "content".to_owned(),
            Value::Array(sanitize_acp_tool_call_content(entries)),
        );
        output_identity.content = Some(fresh_identity());
    }
    if let Some(locations) = locations_from_tool_call_input(&input) {
        data.insert("locations".to_owned(), Value::Array(locations));
    }
    let fallback_detail = command
        .as_deref()
        .or(normalized_title)
        .or(text_content.as_deref());
    let has_presentation_seed =
        title.is_some() || kind.is_some() || command.is_some() || text_content.is_some();
    let data = Value::Object(data);
    let presentation = has_presentation_seed.then(|| {
        derive_tool_activity_presentation(ToolActivityPresentationInput {
            item_type: Some(canonical_item_type_from_acp_tool_kind(kind.as_deref())),
            title,
            detail: fallback_detail,
            data: Some(&data),
            fallback_summary: Some(title.unwrap_or(TOOL_FALLBACK_SUMMARY)),
        })
    });
    let Value::Object(data) = data else {
        unreachable!("data is an object");
    };
    // A titleless update omits an unchanged title; the generic fallback must not replace it.
    let presentation_title = presentation
        .as_ref()
        .map(|presentation| presentation.summary.as_str())
        .filter(|summary| !(title.is_none() && *summary == TOOL_FALLBACK_SUMMARY))
        .filter(|summary| !summary.is_empty());
    let changed_paths = acp_changed_paths_of_parts(input.locations, input.content, input.raw_input);
    Some(AcpToolCallState {
        tool_call_id: tool_call_id.to_owned(),
        title: presentation_title.map(str::to_owned),
        status: normalize_tool_call_status(input.status, fallback_status),
        command,
        detail: presentation
            .as_ref()
            .and_then(|presentation| presentation.detail.clone())
            .filter(|detail| !detail.is_empty()),
        kind,
        data,
        changed_paths: changed_paths.is_worth_keeping().then_some(changed_paths),
        output_identity,
    })
}

/// The state after `next` (`mergeToolCallState`): a field `next` leaves out keeps its value, a
/// field it sets to null is cleared, and the changed paths of both are kept.
pub fn merge_tool_call_state(
    previous: Option<&AcpToolCallState>,
    next: &AcpToolCallState,
) -> AcpToolCallState {
    let next_kind = next.kind.clone().or_else(|| {
        next.data
            .get("kind")
            .and_then(Value::as_str)
            .map(str::to_owned)
    });
    let cleared = |key: &str| next.data.get(key).is_some_and(Value::is_null);
    let kind = if cleared("kind") {
        next_kind
    } else {
        next_kind.or_else(|| previous.and_then(|previous| previous.kind.clone()))
    };
    let title = if cleared("title") {
        next.title.clone()
    } else {
        next.title
            .clone()
            .or_else(|| previous.and_then(|previous| previous.title.clone()))
    };
    let status = if cleared("status") {
        next.status
    } else {
        next.status
            .or(previous.and_then(|previous| previous.status))
    };
    let command = next
        .command
        .clone()
        .or_else(|| previous.and_then(|previous| previous.command.clone()));
    let detail = next
        .detail
        .clone()
        .or_else(|| previous.and_then(|previous| previous.detail.clone()));
    let previous_data = previous.map(|previous| Value::Object(previous.data.clone()));
    let next_data = Value::Object(next.data.clone());
    let data = merge_tool_activity_data(previous_data.as_ref(), Some(&next_data))
        .unwrap_or_else(|| next.data.clone());
    let kept = |key: &str, next_id: Option<u64>, previous_id: Option<u64>| match next.data.get(key)
    {
        Some(Value::Null) => None,
        Some(_) => next_id,
        None => previous_id,
    };
    let output_identity = OutputIdentity {
        content: kept(
            "content",
            next.output_identity.content,
            previous.and_then(|previous| previous.output_identity.content),
        ),
        raw_output: kept(
            "rawOutput",
            next.output_identity.raw_output,
            previous.and_then(|previous| previous.output_identity.raw_output),
        ),
    };
    let changed_paths = merge_acp_changed_paths(
        previous.and_then(|previous| previous.changed_paths.as_ref()),
        next.changed_paths.as_ref(),
    );
    AcpToolCallState {
        tool_call_id: next.tool_call_id.clone(),
        kind: kind.filter(|kind| !kind.is_empty()),
        title: title.filter(|title| !title.is_empty()),
        status,
        command: command.filter(|command| !command.is_empty()),
        detail: detail.filter(|detail| !detail.is_empty()),
        data,
        changed_paths: changed_paths.is_worth_keeping().then_some(changed_paths),
        output_identity,
    }
}

#[cfg(test)]
mod tests;
