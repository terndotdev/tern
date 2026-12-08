//! Which tool call updates are worth sending on, ported from upstream's `runtimeModel.ts`:
//! bounded terminal tails still shift on each redraw, so updates that barely moved are coalesced.

use serde_json::Value;

use super::js::{as_record, utf16_len};
use super::tool_call::AcpToolCallState;
use super::tool_output::{RAW_OUTPUT_TEXT_FIELDS, tool_call_content_text};

const TOOL_CALL_UPDATE_MIN_DETAIL_GROWTH_CHARS: usize = 256;
const TOOL_CALL_UPDATE_COALESCE_LIMIT: usize = 10;

/// What [`decide_tool_call_update_emission`] weighs (`AcpToolCallEmitDecisionInput`).
#[derive(Clone, Copy, Debug)]
pub struct AcpToolCallEmitDecisionInput<'a> {
    /// The tracked state before this update.
    pub previous: Option<&'a AcpToolCallState>,
    /// The state after it.
    pub next: &'a AcpToolCallState,
    /// [`tool_call_progress_length`] of the last state sent on.
    pub last_emitted_detail_length: Option<usize>,
    /// Updates held back since then.
    pub skipped_since_emit: usize,
}

/// Whether to send the update on, and the count of held-back updates after it
/// (`AcpToolCallEmitDecision`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcpToolCallEmitDecision {
    /// Send it on.
    pub emit: bool,
    /// Updates held back since the last one sent.
    pub skipped_since_emit: usize,
}

fn tool_call_output_unchanged(previous: &AcpToolCallState, next: &AcpToolCallState) -> bool {
    previous.same_content(next) && previous.same_raw_output(next)
}

/// How far a tool call's output has come (`toolCallProgressLength`): the longest of its detail,
/// its content text and its raw output text, in UTF-16 code units. Command detail is static, so
/// stdout in content and raw output is measured too.
pub fn tool_call_progress_length(state: &AcpToolCallState) -> usize {
    let content_chars: usize = match state.data.get("content") {
        Some(Value::Array(content)) => content
            .iter()
            .filter(|entry| entry.is_object())
            .filter_map(tool_call_content_text)
            .map(utf16_len)
            .sum(),
        _ => 0,
    };
    let raw_output_chars: usize = as_record(state.data.get("rawOutput"))
        .map(|raw_output| {
            RAW_OUTPUT_TEXT_FIELDS
                .iter()
                .filter_map(|field| raw_output.get(*field).and_then(Value::as_str))
                .map(utf16_len)
                .sum()
        })
        .unwrap_or(0);
    state
        .detail
        .as_deref()
        .map_or(0, utf16_len)
        .max(content_chars)
        .max(raw_output_chars)
}

fn tool_call_content_texts(state: &AcpToolCallState) -> String {
    let Some(Value::Array(content)) = state.data.get("content") else {
        return String::new();
    };
    content
        .iter()
        .map(|entry| {
            if entry.is_object() {
                tool_call_content_text(entry).unwrap_or("")
            } else {
                ""
            }
        })
        .collect::<Vec<_>>()
        .join("\u{0}")
}

/// `JSON.stringify(value)`: `None` for `undefined`.
fn stringify(value: Option<&Value>) -> Option<String> {
    value.map(Value::to_string)
}

fn tool_call_locations_changed(previous: &AcpToolCallState, next: &AcpToolCallState) -> bool {
    stringify(previous.data.get("locations")) != stringify(next.data.get("locations"))
}

/// Whether anything a card shows of the output changed (`toolCallVisibleOutputChanged`): the
/// detail, the locations, the content text or the raw output.
pub fn tool_call_visible_output_changed(
    previous: &AcpToolCallState,
    next: &AcpToolCallState,
) -> bool {
    previous.detail != next.detail
        || tool_call_locations_changed(previous, next)
        || tool_call_content_texts(previous) != tool_call_content_texts(next)
        || stringify(previous.data.get("rawOutput")) != stringify(next.data.get("rawOutput"))
}

/// Whether to send a tool call update on (`decideToolCallUpdateEmission`): always when the call
/// ends, starts, or changes title, status or locations; never when nothing changed; otherwise
/// when the output grew or shrank by at least 256 characters or ten updates were held back.
pub fn decide_tool_call_update_emission(
    input: AcpToolCallEmitDecisionInput<'_>,
) -> AcpToolCallEmitDecision {
    let AcpToolCallEmitDecisionInput {
        previous,
        next,
        last_emitted_detail_length,
        skipped_since_emit,
    } = input;
    let emit = AcpToolCallEmitDecision {
        emit: true,
        skipped_since_emit: 0,
    };
    if next.status.is_some_and(|status| status.is_terminal()) {
        return emit;
    }
    let Some(previous) = previous else {
        return emit;
    };
    if previous.title != next.title
        || previous.status != next.status
        || tool_call_locations_changed(previous, next)
    {
        return emit;
    }
    if previous.detail == next.detail && tool_call_output_unchanged(previous, next) {
        return AcpToolCallEmitDecision {
            emit: false,
            skipped_since_emit,
        };
    }
    let progress_length = tool_call_progress_length(next);
    let grew_meaningfully = last_emitted_detail_length.is_none_or(|last| {
        progress_length.abs_diff(last) >= TOOL_CALL_UPDATE_MIN_DETAIL_GROWTH_CHARS
    });
    if grew_meaningfully || skipped_since_emit + 1 >= TOOL_CALL_UPDATE_COALESCE_LIMIT {
        return emit;
    }
    AcpToolCallEmitDecision {
        emit: false,
        skipped_since_emit: skipped_since_emit + 1,
    }
}
