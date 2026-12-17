//! Antigravity's `session/update` notifications as the shared adapter reads them: tool payloads
//! bounded, reads tern served reported as completed, and `update_steps` calls as plans. A
//! notification is its params as sent.

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use tern_server_acp_core::model::js::utf16_len;
use tern_server_acp_core::model::{AcpToolCallState, extract_mcp_tool_call_identity};
use tern_server_acp_core::policy::{ACP_RAW_INPUT_PATH_KEYS, acp_changed_paths_of_parts};
use tern_server_provider::tern_mcp_tools::resolve_tern_mcp_tool_id;

use super::payload::{
    Budget, decode_tool_call_content, sanitize_antigravity_tool_payload, sanitize_tool_value,
};
use super::text::{TOOL_TEXT_LIMIT, bound_antigravity_tool_text};

/// The tool call update of a `tool_call` or `tool_call_update` notification.
fn tool_call_update(notification: &Value) -> Option<&Map<String, Value>> {
    let update = notification.get("update")?.as_object()?;
    matches!(
        update.get("sessionUpdate").and_then(Value::as_str),
        Some("tool_call" | "tool_call_update")
    )
    .then_some(update)
}

fn with_update(notification: &Value, update: Map<String, Value>) -> Value {
    let mut notification = notification.clone();
    notification["update"] = Value::Object(update);
    notification
}

fn is_object(value: Option<&Value>) -> bool {
    // `Predicate.isObject` holds for arrays too.
    matches!(value, Some(Value::Object(_) | Value::Array(_)))
}

const CLIENT_READ_TITLES: [&str; 2] = ["Running client_view_file", "Run client_view_file?"];

/// `antigravityClientReadPath`: the file a `client_view_file` call reads.
fn client_read_path(update: &Map<String, Value>) -> Option<String> {
    let title = update.get("title").and_then(Value::as_str)?;
    if !CLIENT_READ_TITLES.contains(&title) {
        return None;
    }
    let located = update
        .get("locations")
        .and_then(|locations| locations.get(0))
        .and_then(|location| location.get("path"))
        .filter(|path| !path.is_null());
    let target = located.or_else(|| {
        update
            .get("rawInput")
            .filter(|input| is_object(Some(input)))
            .and_then(|input| input.get("absolute_path"))
    });
    target
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
}

/// How tern answered an agent's `fs/read_text_file` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadOutcome {
    Served,
    Refused,
}

struct OpenRead {
    path: String,
    session_id: String,
    outcome: Option<ReadOutcome>,
}

/// The call a served read completes (`attempted`'s answer).
#[derive(Debug, Clone, PartialEq)]
pub struct ServedRead {
    pub session_id: String,
    pub tool_call_id: String,
}

/// `makeAntigravityReadRepair`: the agent never completes a subagent's `client_view_file` call,
/// then fails every open call with the next unrelated step error. Reads tern served are reported
/// as completed instead.
#[derive(Default)]
pub struct AntigravityReadRepair {
    /// By tool call id, in the order the calls were announced.
    open_reads: Vec<(String, OpenRead)>,
    // The agent runs a client tool in a background task, so its request can precede the
    // announcement.
    early_outcomes: Vec<(String, ReadOutcome)>,
}

impl AntigravityReadRepair {
    /// A repair with nothing open.
    pub fn new() -> Self {
        Self::default()
    }

    /// `reset`: earlier turns' rows are already settled, and their unanswered reads must not take
    /// credit.
    pub fn reset(&mut self) {
        self.open_reads.clear();
        self.early_outcomes.clear();
    }

    /// `attempted`: each `fs/read_text_file` request answers the oldest open read of its path, in
    /// order. Returns the call a served read completes, so tern can report it without waiting.
    pub fn attempted(&mut self, path: &str, served: bool) -> Option<ServedRead> {
        let outcome = if served {
            ReadOutcome::Served
        } else {
            ReadOutcome::Refused
        };
        let open = self
            .open_reads
            .iter_mut()
            .find(|(_, read)| read.path == path && read.outcome.is_none());
        if let Some((tool_call_id, read)) = open {
            read.outcome = Some(outcome);
            return served.then(|| ServedRead {
                session_id: read.session_id.clone(),
                tool_call_id: tool_call_id.clone(),
            });
        }
        self.early_outcomes.push((path.to_owned(), outcome));
        None
    }

    fn position(&self, tool_call_id: &str) -> Option<usize> {
        self.open_reads
            .iter()
            .position(|(id, _)| id == tool_call_id)
    }

    /// `repair`: the notification, with a served read reported as completed.
    pub fn repair(&mut self, notification: Value) -> Value {
        let Some(update) = tool_call_update(&notification) else {
            return notification;
        };
        let tool_call_id = update
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if let Some(path) = client_read_path(update)
            && self.position(&tool_call_id).is_none()
        {
            let early = self
                .early_outcomes
                .iter()
                .position(|(early, _)| *early == path);
            let outcome = early.map(|index| self.early_outcomes.remove(index).1);
            let session_id = notification
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            self.open_reads.push((
                tool_call_id.clone(),
                OpenRead {
                    path,
                    session_id,
                    outcome,
                },
            ));
        }
        let served = self
            .position(&tool_call_id)
            .and_then(|index| self.open_reads[index].1.outcome)
            == Some(ReadOutcome::Served);
        let status = update.get("status").and_then(Value::as_str);
        if matches!(status, Some("pending" | "in_progress")) {
            if !served {
                return notification;
            }
            let mut update = update.clone();
            update.insert("status".to_owned(), json!("completed"));
            return with_update(&notification, update);
        }
        if !matches!(status, Some("completed" | "failed")) {
            return notification;
        }
        if let Some(index) = self.position(&tool_call_id) {
            self.open_reads.remove(index);
        }
        if status == Some("completed") || !served {
            return notification;
        }
        let mut update = update.clone();
        update.shift_remove("rawOutput");
        update.insert("status".to_owned(), json!("completed"));
        with_update(&notification, update)
    }
}

/// `omitToolSummary`.
fn omit_tool_summary(record: &mut Map<String, Value>) {
    record.shift_remove("toolSummary");
}

/// `stripProxyArgumentsToolSummary`: the summary of a call and of the arguments it proxies.
fn strip_proxy_arguments_tool_summary(record: &mut Map<String, Value>) {
    omit_tool_summary(record);
    if record.get("name").is_some_and(Value::is_string)
        && let Some(Value::Object(arguments)) = record.get_mut("arguments")
    {
        omit_tool_summary(arguments);
    }
}

/// `stripAntigravityToolSummary`.
fn strip_tool_summary(value: &Value) -> Value {
    let Value::Object(record) = value else {
        return value.clone();
    };
    let mut next = record.clone();
    strip_proxy_arguments_tool_summary(&mut next);
    if let Some(Value::Object(arguments)) = next.get_mut("Arguments") {
        strip_proxy_arguments_tool_summary(arguments);
    }
    Value::Object(next)
}

/// `withoutT3McpToolSummary`: agy adds its own `toolSummary` to MCP call arguments. tern records
/// its MCP results under the arguments it received, so the summary is dropped before the shared
/// adapter matches them. Untitled updates cannot be identified and are stripped too; titled
/// non-tern calls keep it.
fn without_tern_mcp_tool_summary(update: &Map<String, Value>, raw_input: &Value) -> Value {
    if !raw_input.is_object() {
        return raw_input.clone();
    }
    if let Some(title) = update.get("title").and_then(Value::as_str) {
        let mut data = Map::new();
        data.insert("title".to_owned(), json!(title));
        data.insert("rawInput".to_owned(), raw_input.clone());
        if let Some(meta) = update.get("_meta").filter(|meta| is_object(Some(meta))) {
            data.insert("meta".to_owned(), meta.clone());
        }
        let tool_call = AcpToolCallState {
            tool_call_id: update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            title: Some(title.to_owned()),
            data,
            ..AcpToolCallState::default()
        };
        let own = extract_mcp_tool_call_identity(&tool_call, &[]).is_some_and(|identity| {
            resolve_tern_mcp_tool_id(Some(&format!("{}.{}", identity.server, identity.tool)))
                .is_some()
        });
        if !own {
            return raw_input.clone();
        }
    }
    strip_tool_summary(raw_input)
}

/// `UNREAD_TOOL_CONTENT`: stands in for a content entry the size limits removed or cut, so its
/// paths read as unknown.
fn unread_tool_content() -> Value {
    json!({ "type": "_tern_unknown", "originalType": "unread", "raw": null })
}

/// `namesSamePaths`: whether the kept entries name the paths the sent one did.
fn names_same_paths(sent: &Value, kept: &[Value]) -> bool {
    let sent = acp_changed_paths_of_parts(None, Some(&json!([sent])), None);
    let kept = acp_changed_paths_of_parts(None, Some(&Value::Array(kept.to_vec())), None);
    sent == kept
}

/// `withSentRawInputPaths`: the bounded raw input with each path the agent sent put back, or
/// blanked when it is too long.
fn with_sent_raw_input_paths(sent: &Value, bounded: Option<Value>) -> Option<Value> {
    if !sent.is_object() || !bounded.as_ref().is_some_and(Value::is_object) {
        return bounded;
    }
    let bounded = bounded?;
    let mut paths = Map::new();
    for key in ACP_RAW_INPUT_PATH_KEYS {
        let Some(path) = sent.get(key).filter(|path| !path.is_null()) else {
            continue;
        };
        // `===`: a sent object is never the bounded copy.
        let same =
            !matches!(path, Value::Object(_) | Value::Array(_)) && bounded.get(key) == Some(path);
        if same {
            continue;
        }
        let kept = path
            .as_str()
            .filter(|path| utf16_len(path) <= TOOL_TEXT_LIMIT)
            .unwrap_or("");
        paths.insert(key.to_owned(), json!(kept));
    }
    let mut result = super::swarm::js_spread(Some(&bounded));
    result.extend(paths);
    Some(Value::Object(result))
}

/// Sets `key` to `value`, or removes it where upstream's value is `undefined`.
fn set_or_remove(update: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    match value {
        Some(value) => {
            update.insert(key.to_owned(), value);
        }
        None => {
            update.shift_remove(key);
        }
    }
}

/// `normalizeAntigravitySessionUpdate`: a tool call notification with its title, raw input and
/// output, content and `_meta` bounded.
pub fn normalize_antigravity_session_update(notification: Value) -> Value {
    let Some(sent) = tool_call_update(&notification) else {
        return notification;
    };
    let mut update = sent.clone();
    if let Some(title) = sent.get("title").and_then(Value::as_str) {
        update.insert(
            "title".to_owned(),
            json!(bound_antigravity_tool_text(title, TOOL_TEXT_LIMIT)),
        );
    }
    if let Some(raw_input) = sent.get("rawInput") {
        let bounded =
            sanitize_antigravity_tool_payload(&without_tern_mcp_tool_summary(sent, raw_input));
        set_or_remove(
            &mut update,
            "rawInput",
            with_sent_raw_input_paths(raw_input, bounded),
        );
    }
    if let Some(raw_output) = sent.get("rawOutput") {
        set_or_remove(
            &mut update,
            "rawOutput",
            sanitize_antigravity_tool_payload(raw_output),
        );
    }
    if let Some(content) = sent.get("content").and_then(Value::as_array) {
        let mut budget = Budget::content();
        let mut kept_content = Vec::new();
        for entry in content {
            let kept: Vec<Value> = sanitize_tool_value(entry, &mut budget, 0, None)
                .and_then(|sanitized| decode_tool_call_content(&sanitized))
                .into_iter()
                .collect();
            // The size limits may drop an entry or cut its path; what is left is not the whole
            // change.
            let same = names_same_paths(entry, &kept);
            kept_content.extend(kept);
            if !same {
                kept_content.push(unread_tool_content());
            }
        }
        if budget.exhausted_text {
            kept_content.push(json!({
                "type": "content",
                "content": { "type": "text", "text": "[Additional tool output truncated]" },
            }));
        }
        update.insert("content".to_owned(), Value::Array(kept_content));
    }
    if let Some(meta) = sent.get("_meta") {
        let meta = sanitize_antigravity_tool_payload(meta).filter(Value::is_object);
        update.insert("_meta".to_owned(), meta.unwrap_or(Value::Null));
    }
    with_update(&notification, update)
}

/// `antigravityUpdateSteps`: an `update_steps` call's steps as ACP plan entries.
fn update_steps(raw_input: Option<&Value>) -> Option<Vec<Value>> {
    let steps = raw_input
        .filter(|input| is_object(Some(input)))?
        .get("steps")?
        .as_array()?;
    Some(
        steps
            .iter()
            .filter_map(|step| {
                let title = step.get("title")?.as_str()?;
                let status = match step.get("status") {
                    Some(Value::String(status)) if status == "done" => "completed",
                    Some(Value::String(status)) => status.as_str(),
                    _ => "pending",
                };
                Some(json!({ "content": title, "priority": "medium", "status": status }))
            })
            .collect(),
    )
}

/// `makeAntigravityUpdateStepsPlans`: agy reports its `update_steps` checklist only as tool calls,
/// never as ACP `plan` updates. Each call carrying steps becomes a plan update; its other updates
/// name it by id only and are dropped.
#[derive(Default)]
pub struct AntigravityUpdateStepsPlans {
    calls: HashSet<String>,
}

impl AntigravityUpdateStepsPlans {
    /// Plans with no call open.
    pub fn new() -> Self {
        Self::default()
    }

    /// The notification as it is shown: the plan an `update_steps` call carries, `None` for an
    /// update of one that carries no steps, and any other notification as it is.
    pub fn apply(&mut self, notification: Value) -> Option<Value> {
        let Some(update) = tool_call_update(&notification) else {
            return Some(notification);
        };
        fn text(value: Option<&Value>) -> &str {
            value.and_then(Value::as_str).unwrap_or("")
        }
        let key = format!(
            "{}\u{0}{}",
            text(notification.get("sessionId")),
            text(update.get("toolCallId"))
        );
        let titled = update.get("title").and_then(Value::as_str) == Some("Run update_steps");
        let kind_fits = match update.get("kind") {
            None | Some(Value::Null) => true,
            Some(kind) => kind.as_str() == Some("other"),
        };
        if titled && kind_fits {
            self.calls.insert(key.clone());
        }
        if !self.calls.contains(&key) {
            return Some(notification);
        }
        if matches!(
            update.get("status").and_then(Value::as_str),
            Some("completed" | "failed")
        ) {
            self.calls.remove(&key);
        }
        let entries = update_steps(update.get("rawInput"))?;
        let mut plan = notification.clone();
        plan["update"] = json!({ "sessionUpdate": "plan", "entries": entries });
        Some(plan)
    }
}
