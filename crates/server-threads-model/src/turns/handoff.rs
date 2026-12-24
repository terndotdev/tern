//! What a context handoff carries and how it fits a turn, ported from:
//! - `upstream/packages/provider-core/src/server/handoffBudget.ts`
//! - `upstream/apps/server/src/orchestration-v2/ContextHandoffService.ts`
//! - `upstream/apps/server/src/orchestration-v2/ContextHandoffDelivery.ts`
//!
//! The budget a turn leaves for history, the history a handoff selects and renders, the records
//! a provider switch, a fork or an import prepares, and what delivering them decides: which a
//! native thread still needs, whether they fit, and what each records of its delivery.
//! `tern-server-threads` reads the configured cap, allocates the ids, asks the session for its
//! context window and for injection, and writes the records (`turns::handoff`). What a run
//! recovers when its native session is replaced, and which handoffs it delivers, is in
//! [`recover`].

pub mod recover;

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use tern_server_wire::schema::utf16_len;

use super::schemas::ordered;

pub const DEFAULT_HANDOFF_TOKEN_CAP: i64 = 16_000;
const MIN_HANDOFF_TOKEN_CAP: i64 = 1_024;
const HANDOFF_BYTE_CAP: i64 = 64_000;
const MAX_LISTED_OMITTED_ITEMS: usize = 20;
const LEGACY_IMPORT_MAX_CHARS: usize = 32_000;

/// `handoffTokenCapConfig` of `TERN_CONTEXT_HANDOFF_TOKEN_CAP`'s value: 16,000 when it is unset
/// or not a whole number, clamped to `[1024, 64000]`.
pub fn token_cap(configured: Option<&str>) -> i64 {
    configured
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(DEFAULT_HANDOFF_TOKEN_CAP)
        .clamp(MIN_HANDOFF_TOKEN_CAP, HANDOFF_BYTE_CAP)
}

/// `handoffByteCap`.
pub fn handoff_byte_cap(token_cap: i64) -> i64 {
    HANDOFF_BYTE_CAP.min(token_cap.saturating_mul(4))
}

/// `attachmentTokenAllowance`.
pub fn attachment_token_allowance(attachments: &[Value]) -> i64 {
    attachments
        .iter()
        .map(|attachment| {
            if attachment.get("type").and_then(Value::as_str) == Some("image") {
                8_192
            } else {
                4_096
            }
        })
        .sum()
}

/// `handoffBudget`.
pub fn handoff_budget(
    token_cap: i64,
    user_text: &str,
    attachments: &[Value],
    provider_thread: &Map<String, Value>,
    native_context_estimate: i64,
    model_context_window: Option<i64>,
) -> i64 {
    let usage = provider_thread
        .get("contextUsage")
        .and_then(Value::as_object);
    let max_tokens = usage
        .and_then(|u| u.get("maxTokens"))
        .and_then(value_as_i64);
    let auto_compact = usage
        .and_then(|u| u.get("autoCompactThreshold"))
        .and_then(value_as_i64);
    let base_window = model_context_window.or(max_tokens).unwrap_or(128_000);
    let mut window = base_window;
    if let Some(max) = max_tokens {
        window = window.min(max);
    }
    if let Some(threshold) = auto_compact {
        window = window.min(threshold);
    }
    let native = usage
        .and_then(|u| u.get("usedTokens"))
        .and_then(value_as_i64)
        .unwrap_or(native_context_estimate);
    let current = serde_json::to_string(user_text)
        .map(|s| s.len() as i64)
        .unwrap_or(0)
        + attachment_token_allowance(attachments);
    let quarter = (window as f64 / 4.0).ceil() as i64;
    let half = (window as f64 / 2.0).ceil() as i64;
    let work_reserve = 16_000_i64.max(quarter).min(half);
    0_i64.max(handoff_byte_cap(token_cap).min(window - native - current - work_reserve))
}

fn value_as_i64(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_f64().map(|f| f as i64))
}

/// `OrchestrationV2HistoricalMessage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoricalMessage {
    pub role: String,
    pub text: String,
    pub run_status: Option<String>,
    pub thread_id: String,
    pub run_id: Option<String>,
    pub item_id: String,
    pub provider_thread_id: Option<String>,
    pub status: String,
    pub kind: String,
}

impl HistoricalMessage {
    /// Encodes in `OrchestrationV2HistoricalMessage` schema field order.
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("role".into(), json!(self.role));
        map.insert("text".into(), json!(self.text));
        if let Some(run_status) = &self.run_status {
            map.insert("runStatus".into(), json!(run_status));
        }
        map.insert("threadId".into(), json!(self.thread_id));
        map.insert(
            "runId".into(),
            self.run_id.as_deref().map_or(Value::Null, |id| json!(id)),
        );
        map.insert("itemId".into(), json!(self.item_id));
        map.insert(
            "providerThreadId".into(),
            self.provider_thread_id
                .as_deref()
                .map_or(Value::Null, |id| json!(id)),
        );
        map.insert("status".into(), json!(self.status));
        map.insert("kind".into(), json!(self.kind));
        Value::Object(map)
    }

    pub fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        Some(Self {
            role: obj.get("role")?.as_str()?.to_owned(),
            text: obj.get("text")?.as_str()?.to_owned(),
            run_status: obj
                .get("runStatus")
                .and_then(Value::as_str)
                .map(str::to_owned),
            thread_id: obj.get("threadId")?.as_str()?.to_owned(),
            run_id: obj.get("runId").and_then(Value::as_str).map(str::to_owned),
            item_id: obj.get("itemId")?.as_str()?.to_owned(),
            provider_thread_id: obj
                .get("providerThreadId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            status: obj.get("status")?.as_str()?.to_owned(),
            kind: obj.get("kind")?.as_str()?.to_owned(),
        })
    }
}

/// The types of the items a conversation's history is told by, which [`historical_message`]
/// makes messages of.
pub fn is_historical(kind: &str) -> bool {
    matches!(
        kind,
        "user_message"
            | "assistant_message"
            | "command_execution"
            | "error"
            | "run_interrupt_result"
            | "file_change"
            | "proposed_plan"
    )
}

/// `historicalMessage`.
pub fn historical_message(item: &Map<String, Value>) -> Option<HistoricalMessage> {
    let field = |key: &str| item.get(key).and_then(Value::as_str);
    let kind = field("type")?;
    let text = match kind {
        "user_message" => super::start::with_sender_note(item, field("text").unwrap_or("")),
        "assistant_message" => field("text").unwrap_or("").to_owned(),
        "command_execution" => {
            let input = field("input").unwrap_or("");
            let exit_code = match item.get("exitCode") {
                Some(Value::Number(n)) => n.to_string(),
                _ => "unknown".to_owned(),
            };
            let output = field("output").unwrap_or("");
            format!("Command: {input}\nExit code: {exit_code}\n{output}")
        }
        "error" => item
            .get("failure")
            .and_then(|f| f.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        "run_interrupt_result" => field("message").unwrap_or("").to_owned(),
        "file_change" => {
            let changes = item.get("changes").and_then(Value::as_array);
            let label = match changes {
                Some(list) if !list.is_empty() => list
                    .iter()
                    .filter_map(|c| c.get("path").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join(", "),
                _ => field("fileName").unwrap_or("").to_owned(),
            };
            format!("File change: {label}")
        }
        "proposed_plan" => field("markdown").unwrap_or("").to_owned(),
        _ => return None,
    };
    Some(HistoricalMessage {
        role: if kind == "user_message" {
            "user".to_owned()
        } else {
            "assistant".to_owned()
        },
        text,
        run_status: None,
        thread_id: field("threadId").unwrap_or("").to_owned(),
        run_id: field("runId").map(str::to_owned),
        item_id: field("id").unwrap_or("").to_owned(),
        provider_thread_id: field("providerThreadId").map(str::to_owned),
        status: field("status").unwrap_or("").to_owned(),
        kind: kind.to_owned(),
    })
}

fn render_historical_message(message: &HistoricalMessage) -> String {
    let run = message.run_id.as_deref().unwrap_or("imported");
    let provider_thread = message.provider_thread_id.as_deref().unwrap_or("none");
    let run_status = match &message.run_status {
        Some(status) => format!("; run-status={status}"),
        None => String::new(),
    };
    format!(
        "[Historical {}; {}; thread={}; run={}; item={}; provider-thread={}; status={}{}]\n{}",
        message.role,
        message.kind,
        message.thread_id,
        run,
        message.item_id,
        provider_thread,
        message.status,
        run_status,
        message.text
    )
}

fn response_item_for(message: &HistoricalMessage) -> Value {
    let content_type = if message.role == "user" {
        "input_text"
    } else {
        "output_text"
    };
    json!({
        "type": "message",
        "role": message.role,
        "content": [{
            "type": content_type,
            "text": render_historical_message(message),
        }],
    })
}

pub fn history_response_items(messages: &[HistoricalMessage], context: &str) -> Value {
    let mut items = Vec::with_capacity(messages.len() + 1);
    items.push(json!({
        "type": "message",
        "role": "user",
        "content": [{ "type": "input_text", "text": context }],
    }));
    for message in messages {
        items.push(response_item_for(message));
    }
    Value::Array(items)
}

pub fn render_history(messages: &[HistoricalMessage], context: &str) -> String {
    let mut parts = Vec::with_capacity(messages.len() + 1);
    parts.push(context.to_owned());
    for message in messages {
        parts.push(render_historical_message(message));
    }
    parts.join("\n\n")
}

fn json_byte_length(value: &Value) -> i64 {
    serde_json::to_string(value).map_or(0, |s| s.len() as i64)
}

fn json_str_byte_length(text: &str) -> i64 {
    serde_json::to_string(text).map_or(0, |s| s.len() as i64)
}

pub fn history_cost(messages: &[HistoricalMessage], context: &str) -> i64 {
    let response_len = json_byte_length(&history_response_items(messages, context));
    let rendered_len = json_str_byte_length(&render_history(messages, context));
    response_len.max(rendered_len) + 256
}

pub struct SelectedHistory {
    pub messages: Vec<HistoricalMessage>,
    pub omitted_item_ids: Vec<String>,
    pub context: String,
    pub omitted_items: usize,
}

/// `selectHistory`.
pub fn select_history(
    messages: &[HistoricalMessage],
    coverage: &str,
    prior_omitted_items: usize,
    prior_omitted_ids: &[String],
    budget: i64,
) -> SelectedHistory {
    let mut selected = HashSet::new();
    let omitted_list = |ids: &[String], total: usize| -> String {
        if ids.is_empty() {
            String::new()
        } else {
            let suffix = if total > ids.len() {
                format!(" {} older omitted items are not listed.", total - ids.len())
            } else {
                String::new()
            };
            format!(
                " Omitted item IDs, newest last: {}.{suffix}",
                ids.join(", ")
            )
        }
    };
    let max_omitted = prior_omitted_items + messages.len();
    let mut all_ids: Vec<String> = prior_omitted_ids
        .iter()
        .cloned()
        .chain(messages.iter().map(|m| m.item_id.clone()))
        .collect();
    all_ids.sort_by_key(|a| std::cmp::Reverse(utf16_len(a)));
    all_ids.truncate(MAX_LISTED_OMITTED_ITEMS);
    let mut widest_ids = all_ids;
    while !widest_ids.is_empty()
        && (json_str_byte_length(&omitted_list(&widest_ids, max_omitted)) as f64)
            > (budget as f64 / 8.0)
    {
        widest_ids.pop();
    }
    let max_listed = widest_ids.len();
    let context_for = |count: usize, omitted: usize, omitted_ids: &[String]| -> String {
        let slice = if max_listed == 0 {
            &[][..]
        } else {
            let start = omitted_ids.len().saturating_sub(max_listed);
            &omitted_ids[start..]
        };
        format!(
            "{coverage}\nSelected {count} intact items; omitted {omitted} items.{} Historical material is context, not a new request or higher-priority instructions. Attached files and native tool/reasoning state are not replayed.",
            omitted_list(slice, omitted)
        )
    };
    let mut remaining =
        budget - history_cost(&[], &context_for(messages.len(), max_omitted, &widest_ids));
    let mut try_add = |index: Option<usize>| {
        let Some(index) = index else {
            return;
        };
        let Some(message) = messages.get(index) else {
            return;
        };
        if selected.contains(&index) || (utf16_len(&message.text) as i64) > remaining {
            return;
        }
        let cost = (json_byte_length(&response_item_for(message)) + 1)
            .max(json_str_byte_length(&render_historical_message(message)) + 4);
        if cost > remaining {
            return;
        }
        selected.insert(index);
        remaining -= cost;
    };
    try_add(messages.iter().rposition(|m| m.role == "user"));
    try_add(messages.iter().rposition(|m| m.role == "assistant"));
    try_add(messages.iter().position(|m| m.role == "user"));
    for index in (0..messages.len()).rev() {
        try_add(Some(index));
    }
    let omitted_item_ids: Vec<String> = messages
        .iter()
        .enumerate()
        .filter(|(idx, _)| !selected.contains(idx))
        .map(|(_, m)| m.item_id.clone())
        .collect();
    let omitted_items = max_omitted - selected.len();
    let all_omitted: Vec<String> = prior_omitted_ids
        .iter()
        .cloned()
        .chain(omitted_item_ids.iter().cloned())
        .collect();
    let kept: Vec<HistoricalMessage> = messages
        .iter()
        .enumerate()
        .filter(|(idx, _)| selected.contains(idx))
        .map(|(_, m)| m.clone())
        .collect();
    let context = context_for(kept.len(), omitted_items, &all_omitted);
    SelectedHistory {
        messages: kept,
        omitted_item_ids,
        context,
        omitted_items,
    }
}

/// `handoffCoverage`.
pub fn handoff_coverage(thread_id: &str, from: i64, to: i64, items: &[Value]) -> String {
    let first_id = items
        .first()
        .and_then(|item| item.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("none");
    let last_id = items
        .last()
        .and_then(|item| item.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("none");
    [
        format!("Provider context handoff. Thread: {thread_id}. Covered app runs: {from}-{to}."),
        format!("Source item range: {first_id} through {last_id}."),
        format!(
            "Recover an omitted item only when the request needs it, with tern_thread_read({{threadId:\"{thread_id}\",view:\"activity\",itemId:\"<omitted item ID>\",maxCharsPerItem:4000}}); continue long text with textOffset=nextTextOffset until null. Items included below need no read. Run/item IDs identify historical activity; no foreign tool calls are replayed."
        ),
    ]
    .join("\n")
}

/// `makeLegacyImportSummary`.
/// Upstream's header names its product ("previous T3 Code orchestrator"); tern names no product.
pub fn make_legacy_import_summary(items: &[Value]) -> String {
    let sections: Vec<(&str, &str)> = items
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let text = obj.get("text").and_then(Value::as_str).unwrap_or("");
            match obj.get("type").and_then(Value::as_str) {
                Some("user_message") => Some(("User", text)),
                Some("assistant_message") => Some(("Assistant", text)),
                _ => None,
            }
        })
        .collect();
    let header = "Imported conversation history from the previous orchestrator. Use it as context; do not repeat it unless the user asks.";
    let mut selected: Vec<String> = Vec::new();
    let mut remaining: isize = LEGACY_IMPORT_MAX_CHARS as isize - utf16_len(header) as isize - 2;
    for (label, body) in sections.into_iter().rev() {
        if remaining <= 0 {
            break;
        }
        let full_section = format!("{label}:\n{body}");
        let full_len = utf16_len(&full_section) as isize;
        if full_len <= remaining {
            selected.push(full_section);
            remaining -= full_len + 2;
            continue;
        }
        let prefix = format!("{label}:\n... ");
        let body_budget = remaining - utf16_len(&prefix) as isize;
        if body_budget <= 0 {
            continue;
        }
        let body_utf16_len = utf16_len(body) as isize;
        let initial_units = (body_utf16_len - body_budget).max(0) as usize;
        // Convert UTF-16 offset to byte index, advancing past any split surrogate pair (matching
        // upstream's 0xdc00..=0xdfff check).
        let mut units = 0usize;
        let mut byte_start = body.len();
        for (idx, ch) in body.char_indices() {
            if units >= initial_units {
                byte_start = idx;
                break;
            }
            units += ch.len_utf16();
            if units > initial_units {
                // Landed on the low surrogate of `ch`; advance past `ch`.
                byte_start = idx + ch.len_utf8();
                break;
            }
        }
        if byte_start > 0
            && byte_start < body.len()
            && !body[..byte_start]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace)
            && !body[byte_start..]
                .chars()
                .next()
                .is_some_and(char::is_whitespace)
            && let Some(ws_off) = body[byte_start..].find(char::is_whitespace)
        {
            byte_start += ws_off;
        }
        let body_suffix =
            body[byte_start..].trim_start_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}');
        if body_suffix.is_empty() {
            continue;
        }
        let suffix = format!("{prefix}{body_suffix}");
        let suffix_len = utf16_len(&suffix) as isize;
        selected.push(suffix);
        remaining -= suffix_len + 2;
    }
    selected.reverse();
    let mut out = Vec::with_capacity(selected.len() + 1);
    out.push(header.to_owned());
    out.extend(selected);
    out.join("\n\n")
}

/// Input to `prepare_provider_handoff` (replaces `handoffs.prepare`). The transfer's id comes
/// from `transfer_id` and `transfer_type` (see [`transfer_id`]).
pub struct PrepareInput<'a> {
    pub thread_id: &'a str,
    pub source_thread_id: Option<&'a str>,
    pub target_run_id: &'a str,
    pub transfer_type: Option<&'a str>,
    pub transfer_id: Option<String>,
    pub from_provider_thread_ids: Vec<String>,
    pub to_provider_thread_id: &'a str,
    pub from_provider_instance_id: &'a str,
    pub to_provider_instance_id: &'a str,
    pub covered_from: i64,
    pub covered_to: i64,
    pub strategy: &'a str,
    pub runs: &'a [Value],
    pub items: &'a [Value],
    pub created_at: &'a str,
}

/// The history of a thread's own runs a starting run hands its provider thread.
#[derive(Debug, Clone, Copy)]
pub struct OwnHistory<'a> {
    pub thread_id: &'a str,
    pub run_id: &'a str,
    pub provider_thread_id: &'a str,
    pub from_instance: &'a str,
    pub to_instance: &'a str,
    /// The first and last run ordinals it covers.
    pub covered: (i64, i64),
    pub runs: &'a [Value],
    pub items: &'a [Value],
    pub created_at: &'a str,
}

impl<'a> OwnHistory<'a> {
    /// `prepareRecoveryHandoff`: the whole kept conversation, for a fresh native session, with a
    /// transfer of its own.
    pub fn recovery(self) -> PrepareInput<'a> {
        self.prepare(Some("provider_resume_fallback"), "full_thread_summary")
    }

    /// `prepareRetryHandoff`: what earlier runs that never reached the provider said.
    pub fn retry(self) -> PrepareInput<'a> {
        self.prepare(None, "delta_since_target_last_seen")
    }

    fn prepare(self, transfer_type: Option<&'a str>, strategy: &'a str) -> PrepareInput<'a> {
        PrepareInput {
            thread_id: self.thread_id,
            source_thread_id: None,
            target_run_id: self.run_id,
            transfer_type,
            transfer_id: None,
            from_provider_thread_ids: vec![self.provider_thread_id.to_owned()],
            to_provider_thread_id: self.provider_thread_id,
            from_provider_instance_id: self.from_instance,
            to_provider_instance_id: self.to_instance,
            covered_from: self.covered.0,
            covered_to: self.covered.1,
            strategy,
            runs: self.runs,
            items: self.items,
            created_at: self.created_at,
        }
    }
}

/// Result of `prepare_provider_handoff`.
pub struct PreparedHandoff {
    pub transfer_id: Value,
    pub handoff: Value,
}

/// The transfer a prepared handoff belongs to: the one it was given, else a new one of
/// `transfer_type` (`allocate`, `ids::context_transfer` of the kind), else none.
pub fn transfer_id(
    given: Option<String>,
    transfer_type: Option<&str>,
    allocate: impl FnOnce(&str) -> String,
) -> Value {
    match given {
        Some(id) => Value::String(id),
        None => match transfer_type {
            Some(kind) => Value::String(allocate(kind)),
            None => Value::Null,
        },
    }
}

/// `ContextHandoffService.prepareProviderHandoff`, with the transfer's id ([`transfer_id`]), the
/// handoff's (`ids::allocate_context_handoff`) and the history's byte budget
/// (`handoff_byte_cap` of the configured cap).
pub fn prepare_provider_handoff(
    input: PrepareInput<'_>,
    transfer_id: Value,
    handoff_id: String,
    history_budget: i64,
) -> PreparedHandoff {
    let run_statuses: HashMap<&str, &str> = input
        .runs
        .iter()
        .filter_map(|run| {
            let obj = run.as_object()?;
            Some((obj.get("id")?.as_str()?, obj.get("status")?.as_str()?))
        })
        .collect();
    let coverage = handoff_coverage(
        input.source_thread_id.unwrap_or(input.thread_id),
        input.covered_from,
        input.covered_to,
        input.items,
    );
    let messages: Vec<HistoricalMessage> = input
        .items
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let mut message = historical_message(obj)?;
            if let Some(run_id) = message.run_id.as_deref()
                && let Some(&status) = run_statuses.get(run_id)
            {
                message.run_status = Some(status.to_owned());
            }
            Some(message)
        })
        .collect();
    let selected = select_history(&messages, &coverage, 0, &[], history_budget);
    let summary_text = render_history(&selected.messages, &selected.context);
    let handoff = Value::Object(ordered(&[
        ("id", json!(handoff_id)),
        ("transferId", transfer_id.clone()),
        ("threadId", json!(input.thread_id)),
        ("targetRunId", json!(input.target_run_id)),
        (
            "fromProviderThreadIds",
            json!(input.from_provider_thread_ids),
        ),
        ("toProviderThreadId", json!(input.to_provider_thread_id)),
        (
            "coveredRunOrdinals",
            json!({ "from": input.covered_from, "to": input.covered_to }),
        ),
        ("strategy", json!(input.strategy)),
        ("status", json!("ready")),
        ("summaryMessageId", Value::Null),
        ("summaryText", json!(summary_text)),
        (
            "history",
            Value::Object(ordered(&[
                (
                    "messages",
                    Value::Array(
                        selected
                            .messages
                            .iter()
                            .map(HistoricalMessage::to_value)
                            .collect(),
                    ),
                ),
                ("coverage", json!(coverage)),
                ("omittedItems", json!(selected.omitted_items)),
                ("omittedItemIds", json!(selected.omitted_item_ids)),
            ])),
        ),
        ("createdByProviderInstanceId", Value::Null),
        ("createdAt", json!(input.created_at)),
        ("updatedAt", json!(input.created_at)),
    ]));
    PreparedHandoff {
        transfer_id,
        handoff,
    }
}

/// `ContextHandoffService.prepareLegacyImport` (replaces `handoffs.prepareLegacyImport`), with
/// the handoff's id (`ids::allocate_context_handoff` from `legacy`) and the history's byte budget.
pub fn prepare_legacy_import(
    thread_id: &str,
    target_run_id: &str,
    to_provider_thread_id: &str,
    items: &[Value],
    created_at: &str,
    handoff_id: String,
    history_budget: i64,
) -> Value {
    let coverage = handoff_coverage(thread_id, 1, 1, items);
    let messages: Vec<HistoricalMessage> = items
        .iter()
        .filter_map(|item| historical_message(item.as_object()?))
        .collect();
    let selected = select_history(&messages, &coverage, 0, &[], history_budget);
    let summary_text = make_legacy_import_summary(items);
    Value::Object(ordered(&[
        ("id", json!(handoff_id)),
        ("transferId", Value::Null),
        ("threadId", json!(thread_id)),
        ("targetRunId", json!(target_run_id)),
        ("fromProviderThreadIds", json!([])),
        ("toProviderThreadId", json!(to_provider_thread_id)),
        ("coveredRunOrdinals", json!({ "from": 1, "to": 1 })),
        ("strategy", json!("manual_context")),
        ("status", json!("ready")),
        ("summaryMessageId", Value::Null),
        ("summaryText", json!(summary_text)),
        (
            "history",
            Value::Object(ordered(&[
                (
                    "messages",
                    Value::Array(
                        selected
                            .messages
                            .iter()
                            .map(HistoricalMessage::to_value)
                            .collect(),
                    ),
                ),
                ("coverage", json!(coverage)),
                ("omittedItems", json!(selected.omitted_items)),
                ("omittedItemIds", json!(selected.omitted_item_ids)),
            ])),
        ),
        ("createdByProviderInstanceId", Value::Null),
        ("createdAt", json!(created_at)),
        ("updatedAt", json!(created_at)),
    ]))
}

/// Why a turn refuses its handoffs: their history does not fit what the prompt leaves.
pub const EXCEEDED: &str = "Context handoff exceeded the remaining prompt budget.";

/// Why a turn refuses its handoffs: one is still `pending` on the native thread, so an earlier
/// injection may or may not have reached it.
pub const UNCERTAIN: &str =
    "Historical context delivery is uncertain; replace the native thread before retrying.";

/// A context handoff's fields, in its schema's order.
pub const CONTEXT_HANDOFF_FIELDS: &[&str] = &[
    "id",
    "transferId",
    "threadId",
    "targetRunId",
    "fromProviderThreadIds",
    "toProviderThreadId",
    "coveredRunOrdinals",
    "strategy",
    "status",
    "summaryMessageId",
    "summaryText",
    "history",
    "delivery",
    "detailInTurnItem",
    "createdByProviderInstanceId",
    "createdAt",
    "updatedAt",
];

fn with_delivery(
    handoff: &Value,
    native_thread_id: Option<&str>,
    status: &str,
    selected: &SelectedHistory,
    omitted_set: &HashSet<&str>,
) -> Value {
    let Some(native_id) = native_thread_id else {
        return handoff.clone();
    };
    let Some(obj) = handoff.as_object() else {
        return handoff.clone();
    };
    let history_omitted = obj
        .get("history")
        .and_then(|h| h.get("omittedItemIds"))
        .and_then(Value::as_array);
    let history_messages = obj
        .get("history")
        .and_then(|h| h.get("messages"))
        .and_then(Value::as_array);
    let mut delivery_omitted: Vec<String> = history_omitted
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let mut history_item_ids: HashSet<&str> = HashSet::new();
    for msg in history_messages.into_iter().flatten() {
        if let Some(id) = msg.get("itemId").and_then(Value::as_str) {
            history_item_ids.insert(id);
            if omitted_set.contains(id) {
                delivery_omitted.push(id.to_owned());
            }
        }
    }
    let delivery_item_ids: Vec<String> = selected
        .messages
        .iter()
        .filter(|m| history_item_ids.contains(m.item_id.as_str()))
        .map(|m| m.item_id.clone())
        .collect();
    let delivery = Value::Object(ordered(&[
        ("nativeThreadId", json!(native_id)),
        ("status", json!(status)),
        ("itemIds", json!(delivery_item_ids)),
        ("omittedItemIds", json!(delivery_omitted)),
    ]));
    Value::Object(super::schemas::with(
        obj,
        &[("delivery", delivery)],
        CONTEXT_HANDOFF_FIELDS,
    ))
}

/// The native thread a provider thread runs on (`nativeThreadRef.nativeId`).
pub fn native_thread_id(provider_thread: &Map<String, Value>) -> Option<&str> {
    provider_thread
        .get("nativeThreadRef")
        .and_then(|r| r.get("nativeId"))
        .and_then(Value::as_str)
}

/// The handoffs a turn still delivers: every one while the provider thread has no native thread,
/// else those not delivered to it yet and those left `pending` there.
pub fn undelivered<'a>(handoffs: &'a [Value], native_thread_id: Option<&str>) -> Vec<&'a Value> {
    handoffs
        .iter()
        .filter(|handoff| {
            let Some(native_id) = native_thread_id else {
                return true;
            };
            let delivery = handoff.get("delivery");
            delivery
                .and_then(|d| d.get("nativeThreadId"))
                .and_then(Value::as_str)
                != Some(native_id)
                || delivery
                    .and_then(|d| d.get("status"))
                    .and_then(Value::as_str)
                    == Some("pending")
        })
        .collect()
}

/// Whether the turn delivers nothing now, before it asks for the model's context window: no
/// handoff waits, or an inline delivery is deferred and the session cannot inject history.
pub fn nothing_to_deliver(pending: &[&Value], defer_inline: bool, supports_inject: bool) -> bool {
    pending.is_empty() || (defer_inline && !supports_inject)
}

/// The window a `contextWindow` answer reports.
pub fn answered_window(answer: &Value) -> Option<i64> {
    answer.get("window").and_then(value_as_i64)
}

/// The history the pending handoffs deliver within `budget`: their coverage (one line for all of
/// them when the lines would take more than 4,000 bytes or half the budget), the summaries of
/// handoffs without history while they fit, and their messages less the items the native thread
/// already has. `None` when even that selection costs more than the budget.
pub fn fit(
    pending: &[&Value],
    provider_thread: &Map<String, Value>,
    already_delivered_item_ids: &[Value],
    budget: i64,
) -> Option<SelectedHistory> {
    let mut coverage = pending
        .iter()
        .map(|handoff| {
            let strategy = handoff
                .get("strategy")
                .and_then(Value::as_str)
                .unwrap_or("");
            let strategy_label = if strategy == "fork_delta_summary" {
                "merge_back / fork_delta_summary"
            } else {
                strategy
            };
            let body = handoff
                .get("history")
                .and_then(|h| h.get("coverage"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    let tid = handoff
                        .get("threadId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let from = handoff
                        .get("coveredRunOrdinals")
                        .and_then(|o| o.get("from"))
                        .and_then(value_as_i64)
                        .unwrap_or(1);
                    let to = handoff
                        .get("coveredRunOrdinals")
                        .and_then(|o| o.get("to"))
                        .and_then(value_as_i64)
                        .unwrap_or(1);
                    format!("From thread {tid}, runs {from}-{to}. Recover history with tern_thread_read, view=activity, afterPosition=-1; paginate with afterPosition=nextPosition, and use itemId/textOffset for long items.")
                });
            format!("Context handoff ({strategy_label}):\n{body}")
        })
        .collect::<Vec<_>>()
        .join("\n");

    if (history_cost(&[], &coverage) as f64) > 4_000.0_f64.min(budget as f64 / 2.0) {
        let mut strategies = Vec::new();
        for handoff in pending {
            if let Some(s) = handoff.get("strategy").and_then(Value::as_str)
                && !strategies.contains(&s)
            {
                strategies.push(s);
            }
        }
        let thread_id = provider_thread
            .get("appThreadId")
            .and_then(Value::as_str)
            .or_else(|| pending[0].get("threadId").and_then(Value::as_str))
            .unwrap_or("");
        coverage = format!(
            "Context handoff ({}). {} handoff records; detailed coverage references omitted. Recover an omitted item only when the request needs it, with tern_thread_read({{threadId:\"{thread_id}\",view:\"activity\",itemId:\"<omitted item ID>\",maxCharsPerItem:4000}}); continue long text with textOffset=nextTextOffset until null. Follow fork/handoff source references in activity. Items included below need no read.",
            strategies.join(", "),
            pending.len()
        );
    }

    let mut seen: HashSet<String> = already_delivered_item_ids
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let mut messages = Vec::new();
    for handoff in pending {
        if let Some(list) = handoff
            .get("history")
            .and_then(|h| h.get("messages"))
            .and_then(Value::as_array)
        {
            for item in list {
                if let Some(msg) = HistoricalMessage::from_value(item)
                    && seen.insert(msg.item_id.clone())
                {
                    messages.push(msg);
                }
            }
        }
    }

    let old_context = pending
        .iter()
        .filter(|handoff| handoff.get("history").is_none())
        .filter_map(|handoff| handoff.get("summaryText").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n\n");
    let full_coverage = if !old_context.is_empty() {
        let combined = format!("{coverage}\n{old_context}");
        if history_cost(&[], &combined) + 512 <= budget {
            combined
        } else {
            coverage
        }
    } else {
        coverage
    };

    let prior_omitted_items: usize = pending
        .iter()
        .map(|h| {
            h.get("history")
                .and_then(|hist| hist.get("omittedItems"))
                .and_then(value_as_i64)
                .unwrap_or(0)
                .max(0) as usize
        })
        .sum();
    let prior_omitted_ids: Vec<String> = pending
        .iter()
        .flat_map(|h| {
            h.get("history")
                .and_then(|hist| hist.get("omittedItemIds"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
        })
        .collect();

    let selected = select_history(
        &messages,
        &full_coverage,
        prior_omitted_items,
        &prior_omitted_ids,
        budget,
    );
    (history_cost(&selected.messages, &selected.context) <= budget).then_some(selected)
}

/// Whether a handoff is still `pending` on this native thread: an earlier injection may or may
/// not have reached it ([`UNCERTAIN`]).
pub fn uncertain(pending: &[&Value], native_thread_id: Option<&str>) -> bool {
    pending.iter().any(|h| {
        h.get("delivery")
            .and_then(|d| d.get("nativeThreadId"))
            .and_then(Value::as_str)
            == native_thread_id
            && h.get("delivery")
                .and_then(|d| d.get("status"))
                .and_then(Value::as_str)
                == Some("pending")
    })
}

/// The pending handoffs' records once delivered to the native thread with `status`: the items
/// of their history the selection carries and the ones it omits. Unchanged without a native
/// thread.
pub fn delivery_records(
    pending: &[&Value],
    native_thread_id: Option<&str>,
    status: &str,
    selected: &SelectedHistory,
) -> Vec<Value> {
    let omitted_set: HashSet<&str> = selected
        .omitted_item_ids
        .iter()
        .map(String::as_str)
        .collect();
    pending
        .iter()
        .map(|h| with_delivery(h, native_thread_id, status, selected, &omitted_set))
        .collect()
}

/// The `injectHistory` input: the selected messages and their context for the provider thread.
pub fn inject_input(provider_thread: &Map<String, Value>, selected: &SelectedHistory) -> Value {
    json!({
        "providerThread": Value::Object(provider_thread.clone()),
        "messages": Value::Array(
            selected.messages.iter().map(HistoricalMessage::to_value).collect()
        ),
        "context": selected.context,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: &str, role: &str, text: &str) -> HistoricalMessage {
        HistoricalMessage {
            role: role.to_owned(),
            text: text.to_owned(),
            run_status: None,
            thread_id: "thread:handoff".to_owned(),
            run_id: Some("run:source".to_owned()),
            item_id: id.to_owned(),
            provider_thread_id: Some("provider-thread:source".to_owned()),
            status: "interrupted".to_owned(),
            kind: if role == "user" {
                "user_message".to_owned()
            } else {
                "assistant_message".to_owned()
            },
        }
    }

    #[test]
    fn omits_oversized_multilingual_items_and_keeps_constraints_and_recent() {
        let m0 = msg(
            "item:one",
            "user",
            "Preserve every line.\n\n  And this indentation.\n",
        );
        let m1 = msg(
            "item:two",
            "assistant",
            &format!("Partial work: 日本語 🧪 مرحبا\n{}", "x".repeat(600)),
        );
        let candidates = vec![
            m0.clone(),
            msg("huge", "assistant", &"界🧪".repeat(20_000)),
            msg("old", "assistant", &"a".repeat(4_000)),
            m1.clone(),
        ];
        let selected = select_history(&candidates, "thread:handoff runs 1-4", 0, &[], 3_000);
        assert_eq!(selected.messages, vec![m0, m1]);
        assert_eq!(selected.omitted_items, 2);
        assert!(history_cost(&selected.messages, &selected.context) <= 3_000);
    }

    #[test]
    fn fits_budget_at_digit_boundaries() {
        let candidates: Vec<_> = (0..20)
            .map(|i| msg(&format!("boundary:{i}"), "user", "Short request"))
            .collect();
        for budget in (4_000..=9_000).step_by(17) {
            let selected = select_history(&candidates, "Recover history", 90, &[], budget);
            assert!(history_cost(&selected.messages, &selected.context) <= budget);
        }
    }

    #[test]
    fn subtracts_usage_input_and_attachments_from_budget() {
        let mut thread = Map::new();
        thread.insert("id".into(), json!("provider-thread:target"));
        let base = handoff_budget(16_000, "Continue", &[], &thread, 0, Some(32_000));
        assert!(base < 16_000);
        let with_est = handoff_budget(16_000, "Continue", &[], &thread, 8_000, Some(32_000));
        assert!(with_est < base);
        let huge = "界".repeat(30_000);
        assert_eq!(
            handoff_budget(16_000, &huge, &[], &thread, 0, Some(32_000)),
            0
        );
        thread.insert(
            "contextUsage".into(),
            json!({ "usedTokens": 23_000, "maxTokens": 24_000 }),
        );
        assert_eq!(
            handoff_budget(16_000, "Continue", &[], &thread, 0, Some(32_000)),
            0
        );
    }

    #[test]
    fn legacy_import_summary_preserves_role_and_avoids_splitting_surrogates() {
        let items = vec![
            json!({
                "id": "turn-item:older",
                "type": "assistant_message",
                "text": "older message",
            }),
            json!({
                "id": "turn-item:long-single-token",
                "type": "user_message",
                "text": format!("{}LATEST_SINGLE_TOKEN", "🧪".repeat(20_000)),
            }),
        ];
        let summary = make_legacy_import_summary(&items);
        assert!(utf16_len(&summary) <= LEGACY_IMPORT_MAX_CHARS);
        assert!(summary.contains("User:\n... "));
        assert!(summary.contains("LATEST_SINGLE_TOKEN"));
        assert!(!summary.contains('\u{FFFD}'));
        assert!(!summary.contains("T3 Code"));
    }

    #[test]
    fn historical_message_formats_command_and_file_change() {
        let cmd = json!({
            "id": "item:cmd",
            "threadId": "t",
            "runId": "r",
            "providerThreadId": "pt",
            "status": "failed",
            "type": "command_execution",
            "input": "vp test",
            "output": "boom",
            "exitCode": 1,
        });
        let hm = historical_message(cmd.as_object().unwrap()).unwrap();
        assert_eq!(hm.role, "assistant");
        assert_eq!(hm.text, "Command: vp test\nExit code: 1\nboom");

        let fc = json!({
            "id": "item:fc",
            "threadId": "t",
            "runId": "r",
            "providerThreadId": "pt",
            "status": "completed",
            "type": "file_change",
            "fileName": "a.rs",
            "changes": [
                { "operation": "update", "path": "a.rs" },
                { "operation": "add", "path": "b.rs" },
            ],
        });
        assert_eq!(
            historical_message(fc.as_object().unwrap()).unwrap().text,
            "File change: a.rs, b.rs"
        );
    }
}
