//! Permission requests and the tool calls they name, ported from upstream's `runtimeModel.ts`:
//! what a request asks about (`parsePermissionRequest`), what an id-only request takes from its
//! tracked tool call, and which tool calls had a notification dropped before it was read.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use super::js::{as_record, js_trim};
use super::tool_call::{
    AcpToolCallState, AcpToolCallStatus, ToolCallInput, extract_tool_call_command,
    make_tool_call_state, normalize_tool_kind,
};
use crate::policy::AcpChangedPaths;

/// What a permission request asks about (`AcpPermissionRequest`).
#[derive(Clone, Debug, PartialEq)]
pub struct AcpPermissionRequest {
    /// The ACP tool kind, or `unknown`.
    pub kind: String,
    /// The command or title the user approves, as the agent sent it.
    pub detail: Option<String>,
    /// The tool call the request names.
    pub tool_call: Option<AcpToolCallState>,
}

/// What a `session/request_permission` request asks about (`parsePermissionRequest`). `params` is
/// the request's params as sent.
pub fn parse_permission_request(params: &Value) -> AcpPermissionRequest {
    let request_tool_call = params.get("toolCall").unwrap_or(&Value::Null);
    let input = ToolCallInput {
        name: None,
        meta: None,
        ..ToolCallInput::of_update(request_tool_call)
    };
    let tool_call = make_tool_call_state(input, Some(AcpToolCallStatus::Pending));
    let kind = normalize_tool_kind(input.kind).unwrap_or_else(|| "unknown".to_owned());
    // The person approves the command or title as the agent sent it, so the card gets its edges
    // too: a trailing carriage return is part of what would run.
    let sent_title = input.title.and_then(Value::as_str);
    let command_detail = tool_call.as_ref().and_then(|tool_call| {
        let command = tool_call.command.as_ref()?;
        Some(
            extract_tool_call_command(input.raw_input, sent_title, tool_call.kind.as_deref(), true)
                .unwrap_or_else(|| command.clone()),
        )
    });
    let title_detail = tool_call.as_ref().and_then(|tool_call| {
        let title = tool_call.title.as_ref()?;
        Some(if sent_title.is_some_and(|sent| js_trim(sent) == title) {
            sent_title.unwrap_or_default().to_owned()
        } else {
            title.clone()
        })
    });
    let detail = command_detail
        .or(title_detail)
        .or_else(|| {
            tool_call
                .as_ref()
                .and_then(|tool_call| tool_call.detail.clone())
        })
        .or_else(|| {
            params
                .get("sessionId")
                .and_then(Value::as_str)
                .map(|session_id| format!("Session {session_id}"))
        });
    AcpPermissionRequest {
        kind,
        detail: detail.filter(|detail| !detail.is_empty()),
        tool_call,
    }
}

/// `{ ...params, toolCall: { ...params.toolCall, ...additions } }`: the request with fields set on
/// its tool call, each keeping its place when the tool call already has it.
fn with_tool_call_fields(params: &Value, fields: Vec<(&str, Value)>) -> Value {
    let mut out = params.as_object().cloned().unwrap_or_default();
    let mut tool_call = as_record(params.get("toolCall"))
        .cloned()
        .unwrap_or_default();
    for (key, value) in fields {
        tool_call.insert(key.to_owned(), value);
    }
    out.insert("toolCall".to_owned(), Value::Object(tool_call));
    Value::Object(out)
}

/// The request with the title, execute kind and raw input of its tracked tool call where it left
/// them out (`withTrackedPermissionToolCall`). ACP lets a permission request name its tool call by
/// id only; omitted (not null) fields come from the tracked call.
pub fn with_tracked_permission_tool_call(
    params: &Value,
    tracked: Option<&AcpToolCallState>,
) -> Value {
    let Some(tracked) = tracked else {
        return params.clone();
    };
    let tool_call = params.get("toolCall");
    let absent = |key: &str| tool_call.and_then(|tool_call| tool_call.get(key)).is_none();
    let mut fields = Vec::new();
    if absent("title")
        && let Some(title) = tracked.data.get("title").filter(|title| title.is_string())
    {
        fields.push(("title", title.clone()));
    }
    // Unrecognised kinds map to command approvals, so only a tracked execute kind may grant
    // execution.
    if absent("kind") && tracked.kind.as_deref() == Some("execute") {
        fields.push(("kind", Value::String("execute".to_owned())));
    }
    if absent("rawInput")
        && let Some(raw_input) = tracked.data.get("rawInput")
    {
        fields.push(("rawInput", raw_input.clone()));
    }
    with_tool_call_fields(params, fields)
}

/// The request with the changed paths of its tracked tool call added to its locations
/// (`withTrackedChangedPaths`), so policy reads one request and sees every path either of them
/// named. `tracked` must be the call of the session that sent the request. Paths the tracked call
/// could not fully name stay unknown here, through a location no path can be read from.
pub fn with_tracked_changed_paths(params: &Value, tracked: Option<&AcpToolCallState>) -> Value {
    let Some(seen) = tracked.and_then(|tracked| tracked.changed_paths.as_ref()) else {
        return params.clone();
    };
    if !seen.is_worth_keeping() {
        return params.clone();
    }
    let own = params
        .get("toolCall")
        .and_then(|tool_call| tool_call.get("locations"));
    let unreadable = || {
        let mut location = Map::new();
        location.insert("path".to_owned(), Value::String(String::new()));
        vec![Value::Object(location)]
    };
    let locations = match (seen, own) {
        (AcpChangedPaths::Unknown, _) => unreadable(),
        (_, Some(own)) if !own.is_null() && !own.is_array() => unreadable(),
        (AcpChangedPaths::Paths(paths), own) => {
            let mut locations = own.and_then(Value::as_array).cloned().unwrap_or_default();
            locations.extend(paths.iter().map(|path| {
                let mut location = Map::new();
                location.insert("path".to_owned(), Value::String(path.clone()));
                Value::Object(location)
            }));
            locations
        }
    };
    with_tool_call_fields(params, vec![("locations", Value::Array(locations))])
}

/// What can still be read of a dropped notification that may have described a tool call
/// (`unreadToolCallUpdate`): the session and tool call it named, each `None` when it is not a
/// nonempty string.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnreadToolCallUpdate {
    /// The session it named.
    pub session_id: Option<String>,
    /// The tool call it named.
    pub tool_call_id: Option<String>,
}

/// What can be read of a dropped notification of `method` with `payload`; `None` for a
/// notification of another method or of a kind that is not a tool call. A kind that cannot be read
/// counts, because it may have been one.
pub fn unread_tool_call_update(method: &str, payload: &Value) -> Option<UnreadToolCallUpdate> {
    if method != "session/update" {
        return None;
    }
    let update = payload
        .as_object()
        .and_then(|payload| payload.get("update"));
    let update = update.and_then(Value::as_object);
    if let Some(kind) = update
        .and_then(|update| update.get("sessionUpdate"))
        .and_then(Value::as_str)
        && !matches!(
            kind,
            "tool_call" | "tool_call_update" | "tool_call_content_chunk"
        )
    {
        return None;
    }
    let nonempty = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    Some(UnreadToolCallUpdate {
        session_id: nonempty(
            payload
                .as_object()
                .and_then(|payload| payload.get("sessionId")),
        ),
        tool_call_id: nonempty(update.and_then(|update| update.get("toolCallId"))),
    })
}

/// Past this many tool calls with an unread notification, every tool call counts as one.
pub const MAX_UNREAD_TOOL_CALLS: usize = 4096;

/// The tool calls of one provider session that had a notification dropped before it was read, so
/// the paths they changed are not all known (`makeAcpUnreadToolCalls`). Entries are never removed.
#[derive(Clone, Debug, Default)]
pub struct AcpUnreadToolCalls {
    /// Keyed by session; `None` holds notifications whose session could not be read, recorded for
    /// every session.
    by_session: HashMap<Option<String>, HashSet<String>>,
    size: usize,
}

impl AcpUnreadToolCalls {
    /// No unread tool calls.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the tool calls a dropped notification may have described: the one it named, or
    /// when it named none, `tracked_tool_call_ids`, the tool calls tracked for that session.
    pub fn add<'a>(
        &mut self,
        unread: &UnreadToolCallUpdate,
        tracked_tool_call_ids: impl IntoIterator<Item = &'a str>,
    ) {
        let ids = self
            .by_session
            .entry(unread.session_id.clone())
            .or_default();
        let named: Vec<&str> = match &unread.tool_call_id {
            Some(id) => vec![id.as_str()],
            None => tracked_tool_call_ids.into_iter().collect(),
        };
        for id in named {
            if ids.contains(id) {
                continue;
            }
            if self.size < MAX_UNREAD_TOOL_CALLS {
                ids.insert(id.to_owned());
            }
            self.size += 1;
        }
    }

    /// Whether the tool call of the session had a notification dropped.
    pub fn has(&self, session_id: &str, tool_call_id: &str) -> bool {
        self.size > MAX_UNREAD_TOOL_CALLS
            || self
                .by_session
                .get(&Some(session_id.to_owned()))
                .is_some_and(|ids| ids.contains(tool_call_id))
            || self
                .by_session
                .get(&None)
                .is_some_and(|ids| ids.contains(tool_call_id))
    }
}

/// The tracked tool call as policy should read it when one of its notifications was dropped
/// (`withUnknownChangedPaths`): its changed paths unknown.
pub fn with_unknown_changed_paths(
    tracked: Option<&AcpToolCallState>,
    tool_call_id: &str,
) -> AcpToolCallState {
    let mut state = tracked.cloned().unwrap_or_else(|| AcpToolCallState {
        tool_call_id: tool_call_id.to_owned(),
        ..AcpToolCallState::default()
    });
    state.changed_paths = Some(AcpChangedPaths::Unknown);
    state
}

#[cfg(test)]
mod tests;
