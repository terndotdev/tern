//! The turn item a standard ACP tool call becomes, ported from `buildAcpStandardToolTurnItem` and
//! the helpers before it in upstream's `packages/provider-acp/src/server/adapter.ts`.
//!
//! - `standard_tool_item`: what `emitTool` reads of a tool call, then the item it builds.
//! - `output`: the text a tool's output shows, its exit code, and its MCP result.
//! - `diff`: the file changes a tool call names and the patch it shows.
//! - `web_search`: a search call an agent ran on the web.
//! - `build`: `buildAcpStandardToolTurnItem` itself.
//! - `text`: stop reasons that end a turn unfinished, and streamed text cut inside code.

mod build;
mod diff;
mod output;
mod text;
mod web_search;

#[cfg(test)]
mod tests;

use serde_json::{Map, Value};
use tern_server_wire::schema::js_trim;

use crate::model::{AcpToolCallState, AcpToolCallStatus};
use crate::policy::unknown_record;

pub(crate) use diff::{acp_tool_call_diff_patch, structured_file_changes};
pub(crate) use output::{
    acp_mcp_tool_call_output, append_tool_content_text, append_tool_output_text, command_exit_code,
    non_empty_text, set_tool_output_text, text_from_unknown,
};
pub(crate) use text::{acp_unfinished_stop_message, acp_unnamed_text_ends_inside_code};

/// The status a tool call's item and node show (`ProjectedToolStatus`): [`tool_status`] of its
/// ACP status, or `interrupted` after Stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectedToolStatus {
    Pending,
    Running,
    Waiting,
    Completed,
    Failed,
    Interrupted,
}

impl ProjectedToolStatus {
    /// The wire string.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }
}

/// `toolStatus`: an ACP tool call's status as an item shows it; a call with no status runs.
pub(crate) fn tool_status(status: Option<AcpToolCallStatus>) -> ProjectedToolStatus {
    match status {
        Some(AcpToolCallStatus::Completed) => ProjectedToolStatus::Completed,
        Some(AcpToolCallStatus::Failed) => ProjectedToolStatus::Failed,
        Some(AcpToolCallStatus::Pending) => ProjectedToolStatus::Pending,
        Some(AcpToolCallStatus::RequiresAction) => ProjectedToolStatus::Waiting,
        Some(AcpToolCallStatus::InProgress) | None => ProjectedToolStatus::Running,
    }
}

/// `nodeStatus`: the execution node's status, where a pending tool already runs.
pub(crate) fn node_status(status: ProjectedToolStatus) -> &'static str {
    match status {
        ProjectedToolStatus::Pending => "running",
        status => status.as_str(),
    }
}

/// Whether the status ends the tool, so its item gets a `completedAt` (`completedAtForStatus`).
pub(crate) fn is_completed_status(status: ProjectedToolStatus) -> bool {
    matches!(
        status,
        ProjectedToolStatus::Completed
            | ProjectedToolStatus::Failed
            | ProjectedToolStatus::Interrupted
    )
}

/// The trimmed string at `key`, when it is a nonblank string.
fn trimmed_nonblank<'a>(record: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
    record?
        .get(key)?
        .as_str()
        .map(js_trim)
        .filter(|text| !text.is_empty())
}

/// The turn item of a standard tool call: what `emitTool` reads of the call (its raw input and
/// output, file changes, path, patch and command) and then `buildAcpStandardToolTurnItem`.
///
/// `base` holds the item's common fields (`id` through `updatedAt`); the result is `{...base,
/// type, ...}` with the fields upstream leaves `undefined` omitted. Keys are not in upstream's
/// schema order.
pub(crate) fn standard_tool_item(
    base: Map<String, Value>,
    tool_call: &AcpToolCallState,
    status: ProjectedToolStatus,
    title: Option<&str>,
) -> Map<String, Value> {
    let data = &tool_call.data;
    let raw_input = data.get("rawInput");
    // `toolCall.data.rawOutput ?? toolCall.data.content`.
    let raw_output = data
        .get("rawOutput")
        .filter(|value| !value.is_null())
        .or_else(|| data.get("content"));
    let changes = structured_file_changes(tool_call);
    let path = changes
        .first()
        .and_then(|change| change.get("path"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| build::path_from_tool_call(tool_call));
    let diff_text = acp_tool_call_diff_patch(data.get("content"))
        .or_else(|| raw_output.and_then(text_from_unknown));
    let raw_input_record = unknown_record(raw_input);
    let input_variant = raw_input_record
        .and_then(|record| record.get("variant"))
        .and_then(Value::as_str)
        .map(|variant| js_trim(variant).to_lowercase())
        .unwrap_or_default();
    let raw_output_record = unknown_record(raw_output);
    let output_command = trimmed_nonblank(raw_output_record, "command");
    let monitor_command = trimmed_nonblank(raw_input_record, "command").or(output_command);
    let output_is_bash_result = raw_output_record
        .and_then(|record| record.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| js_trim(kind).to_lowercase() == "bash")
        && command_exit_code(raw_output).is_some();
    let project_as_command_execution = input_variant == "monitor" || output_is_bash_result;
    build::build_acp_standard_tool_turn_item(build::StandardToolInput {
        base,
        tool_call,
        status,
        title,
        raw_input,
        raw_input_record,
        raw_output,
        changes,
        path,
        diff_text,
        monitor_command,
        project_as_command_execution,
        input_variant: &input_variant,
    })
}
