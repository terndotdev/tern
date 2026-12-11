//! What the wire leaves out of a thread's records (`orchestration-v2/WireProjection.ts`):
//! command output, tool output beyond its compact summary, file diffs, long subagent text,
//! checkpoint file lists past 200 files, and context handoff bodies.
//!
//! Records are kept as upstream stored them, which its encoder wrote in each schema's field
//! order. A key upstream adds lands where the schema puts it (`js::reorder`).

use serde_json::{Map, Value};

use super::js;
use super::tool_output::{command_indicates_failure, compact_dynamic_tool_output};
use crate::turn_item::truncate;
use tern_server_wire::schema::js_trim;

const MAX_WIRE_CHECKPOINT_FILES: usize = 200;
const MAX_DETAIL_STRING_BYTES: usize = 32_768;
const MAX_DYNAMIC_VALUE_BYTES: usize = 16_384;

/// `OrchestrationV2TurnItemBaseFields` and `type`.
pub const TURN_ITEM_BASE: &[&str] = &[
    "deferredWork",
    "toolNonExecutionKind",
    "toolSurface",
    "toolIcon",
    "toolSource",
    "id",
    "threadId",
    "runId",
    "nodeId",
    "providerThreadId",
    "providerTurnId",
    "nativeItemRef",
    "parentItemId",
    "ordinal",
    "status",
    "title",
    "startedAt",
    "completedAt",
    "updatedAt",
    "type",
];

/// The fields after the base of the members whose keys the wire changes.
fn member_fields(kind: &str) -> &'static [&'static str] {
    match kind {
        "command_execution" => &[
            "input",
            "output",
            "outputOmitted",
            "outputIndicatesFailure",
            "exitCode",
            "monitor",
            "completionWake",
        ],
        "file_change" => &[
            "fileName",
            "additions",
            "deletions",
            "diffStr",
            "oldStr",
            "newStr",
            "changes",
        ],
        "dynamic_tool" => &[
            "toolName",
            "viewedImagePath",
            "input",
            "output",
            "outputOmitted",
        ],
        "subagent" => &[
            "subagentId",
            "origin",
            "driver",
            "providerInstanceId",
            "childThreadId",
            "remoteChild",
            "prompt",
            "progress",
            "result",
            "promptOmitted",
            "resultOmitted",
        ],
        "checkpoint" => &[
            "checkpointId",
            "scopeId",
            "files",
            "filesTotal",
            "filesOmitted",
        ],
        _ => &[],
    }
}

/// Puts a turn item's keys in its member's order.
pub fn order_turn_item(item: &mut Map<String, Value>) {
    let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
    let fields = member_fields(kind);
    if fields.is_empty() {
        // Only `deferredWork` can be new, and it leads.
        if let Some(deferred) = item.shift_remove("deferredWork") {
            item.shift_insert(0, "deferredWork".to_owned(), deferred);
        }
        return;
    }
    let order: Vec<&str> = TURN_ITEM_BASE.iter().chain(fields).copied().collect();
    js::reorder(item, &order);
}

const CHECKPOINT_FIELDS: &[&str] = &[
    "id",
    "threadId",
    "scopeId",
    "runId",
    "nodeId",
    "parentCheckpointId",
    "ordinalWithinScope",
    "appRunOrdinal",
    "ref",
    "status",
    "files",
    "filesTotal",
    "capturedAt",
];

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

pub const PLAN_FIELDS: &[&str] = &[
    "id",
    "threadId",
    "runId",
    "nodeId",
    "status",
    "detailInTurnItem",
    "kind",
    "markdown",
    "steps",
    "explanation",
];

/// `truncateDetail` with the detail budget; `None` stays `None`.
fn truncate_detail(value: Option<&Value>) -> Option<Value> {
    value
        .and_then(Value::as_str)
        .map(|text| Value::String(truncate(text, MAX_DETAIL_STRING_BYTES)))
}

/// `capCheckpointFiles`: true when it changed the record.
fn cap_checkpoint_files(value: &mut Map<String, Value>, fields: &[&str]) -> bool {
    let Some(files) = value.get("files").and_then(Value::as_array) else {
        return false;
    };
    if files.len() <= MAX_WIRE_CHECKPOINT_FILES || value.contains_key("filesTotal") {
        return false;
    }
    let (mut additions, mut deletions) = (0_f64, 0_f64);
    for file in files {
        additions += file.get("additions").and_then(Value::as_f64).unwrap_or(0.0);
        deletions += file.get("deletions").and_then(Value::as_f64).unwrap_or(0.0);
    }
    let count = files.len();
    let kept: Vec<Value> = files[..MAX_WIRE_CHECKPOINT_FILES].to_vec();
    value.insert("files".to_owned(), Value::Array(kept));
    value.insert(
        "filesTotal".to_owned(),
        serde_json::json!({
            "count": count,
            "additions": additions as i64,
            "deletions": deletions as i64,
        }),
    );
    js::reorder(value, fields);
    true
}

/// `capCheckpointFiles` over a checkpoint record.
pub fn cap_checkpoint(checkpoint: &mut Map<String, Value>) {
    cap_checkpoint_files(checkpoint, CHECKPOINT_FIELDS);
}

/// `capCheckpointItemFiles`.
pub fn cap_checkpoint_item(item: &mut Map<String, Value>) {
    if item.get("type").and_then(Value::as_str) == Some("checkpoint") {
        let order: Vec<&str> = TURN_ITEM_BASE
            .iter()
            .chain(member_fields("checkpoint"))
            .copied()
            .collect();
        cap_checkpoint_files(item, &order);
    }
}

/// `summarizeDynamicValue`.
fn summarize_dynamic_value(value: Option<&Value>) -> Value {
    let serialized = match value {
        None => return js::undefined(),
        Some(value) if js::is_undefined(value) => return js::undefined(),
        Some(Value::String(text))
            if tern_server_wire::schema::utf16_len(text) > MAX_DYNAMIC_VALUE_BYTES =>
        {
            text.clone()
        }
        Some(value) => {
            let json = js::stringify(value);
            if json.len() <= MAX_DYNAMIC_VALUE_BYTES {
                return value.clone();
            }
            match value {
                Value::String(text) => text.clone(),
                _ => json,
            }
        }
    };
    let units: Vec<u16> = serialized.encode_utf16().collect();
    let is_space = |unit: u16| char::from_u32(u32::from(unit)).is_some_and(is_js_space);
    let start = units.iter().position(|unit| !is_space(*unit));
    let mut first_line: Vec<u16> = if start.is_none() {
        "Large tool output".encode_utf16().collect()
    } else {
        Vec::new()
    };
    let mut pending_space = false;
    let mut index = start.unwrap_or(units.len());
    while index < units.len() {
        let unit = units[index];
        index += 1;
        if unit == u16::from(b'\n') {
            break;
        }
        if is_space(unit) {
            pending_space = true;
            continue;
        }
        if pending_space {
            first_line.push(u16::from(b' '));
        }
        first_line.push(unit);
        pending_space = false;
        if first_line.len() > 160 {
            break;
        }
    }
    let summary = if first_line.len() <= 160 {
        String::from_utf16_lossy(&first_line)
    } else {
        let last = first_line.get(158).copied().unwrap_or(0);
        let end = if (0xD800..=0xDBFF).contains(&last) {
            158
        } else {
            159
        };
        let cut = String::from_utf16_lossy(&first_line[..end]);
        format!(
            "{}…",
            cut.trim_end_matches(tern_server_wire::schema::is_js_whitespace)
        )
    };
    serde_json::json!({ "summary": summary, "truncated": true })
}

/// JavaScript's `/\s/u` for one character.
fn is_js_space(c: char) -> bool {
    tern_server_wire::schema::is_js_whitespace(c)
}

/// `hasDynamicValue`.
fn has_dynamic_value(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(value) if js::is_undefined(value) => false,
        Some(Value::String(text)) => !js_trim(text).is_empty(),
        Some(Value::Array(values)) => !values.is_empty(),
        Some(Value::Object(object)) => !object.is_empty(),
        Some(_) => true,
    }
}

/// `projectTurnItemForWire`.
pub fn project_turn_item(mut item: Map<String, Value>) -> Map<String, Value> {
    let kind = item
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    match kind.as_str() {
        "error" if item.get("status").and_then(Value::as_str) == Some("failed") => {
            // Older terminal events could write an error item without its failure payload.
            if item.get("failure").is_none_or(Value::is_null) {
                item.insert("failure".into(), tern_server_wire::unknown_turn_failure());
            }
            return item;
        }
        "checkpoint" => {
            cap_checkpoint_item(&mut item);
            return item;
        }
        "handoff" => {
            item.shift_remove("summary");
            return item;
        }
        "command_execution" => {
            let failed = command_indicates_failure(&item);
            let output = item.shift_remove("output");
            if failed {
                item.insert("outputIndicatesFailure".to_owned(), Value::Bool(true));
            }
            if output
                .as_ref()
                .and_then(Value::as_str)
                .is_some_and(|output| !js_trim(output).is_empty())
            {
                item.insert("outputOmitted".to_owned(), Value::Bool(true));
            }
        }
        "file_change" => {
            let diff = item.shift_remove("diffStr");
            item.shift_remove("oldStr");
            item.shift_remove("newStr");
            let failed = item.get("status").and_then(Value::as_str) == Some("failed");
            if failed
                && diff
                    .as_ref()
                    .and_then(Value::as_str)
                    .is_some_and(|diff| !js_trim(diff).is_empty())
            {
                item.insert(
                    "diffStr".to_owned(),
                    truncate_detail(diff.as_ref()).expect("checked above"),
                );
            }
        }
        "subagent" => {
            let prompt = truncate_detail(item.get("prompt")).unwrap_or_else(|| "".into());
            let progress = js::or_undefined(truncate_detail(item.get("progress")));
            let result = match item.get("result") {
                Some(Value::Null) => Value::Null,
                other => truncate_detail(other).unwrap_or(Value::Null),
            };
            item.insert("prompt".to_owned(), prompt);
            item.insert("progress".to_owned(), progress);
            item.insert("result".to_owned(), result);
        }
        "dynamic_tool" => {
            let raw = item.shift_remove("output");
            let output = compact_dynamic_tool_output(raw.as_ref());
            // `input` is `Schema.Unknown`, whose codec leaves `undefined` for `JSON.stringify` to drop.
            let input = summarize_dynamic_value(item.get("input"));
            if js::is_undefined(&input) {
                item.shift_remove("input");
            } else {
                item.insert("input".to_owned(), input);
            }
            if let Some(output) = output {
                item.insert("output".to_owned(), output);
            }
            if has_dynamic_value(raw.as_ref()) {
                item.insert("outputOmitted".to_owned(), Value::Bool(true));
            }
        }
        _ => return item,
    }
    order_turn_item(&mut item);
    item
}

/// `projectContextHandoffForWire`.
pub fn project_context_handoff(mut handoff: Map<String, Value>) -> Map<String, Value> {
    handoff.shift_remove("history");
    handoff.shift_remove("delivery");
    handoff.insert("summaryText".to_owned(), "".into());
    handoff
}

/// `projectDomainEventForWire` over an event's type and payload.
pub fn project_event_payload(kind: &str, payload: Value) -> Value {
    match (kind, payload) {
        ("turn-item.updated", Value::Object(item)) => Value::Object(project_turn_item(item)),
        ("context-handoff.updated", Value::Object(handoff)) => {
            Value::Object(project_context_handoff(handoff))
        }
        ("checkpoint.captured", Value::Object(mut checkpoint)) => {
            cap_checkpoint(&mut checkpoint);
            Value::Object(checkpoint)
        }
        (_, payload) => payload,
    }
}

/// Puts `value` under `key` when the key is missing, right after the nearest of `after` (the
/// schema fields before it, nearest first): where a decoded struct has it.
fn fill(map: &mut Map<String, Value>, key: &str, after: &[&str], value: Value) {
    if map.contains_key(key) {
        return;
    }
    let index = after
        .iter()
        .find_map(|previous| map.keys().position(|key| key == previous))
        .map_or(0, |index| index + 1);
    map.shift_insert(index, key.to_owned(), value);
}

/// The `withDecodingDefault` fields `OrchestrationV2DomainEvent` fills in when upstream decodes
/// a stored event that lacks them, as a replay does.
pub fn decode_defaults(kind: &str, payload: Value) -> Value {
    let Value::Object(mut map) = payload else {
        return payload;
    };
    match kind {
        "provider-session.attached" | "provider-session.updated" => {
            if let Some(Value::Object(capabilities)) = map.get_mut("capabilities") {
                fill(
                    capabilities,
                    "runtimePolicy",
                    &["identity"],
                    serde_json::json!({ "enforcement": "client-boundary" }),
                );
            }
            fill(
                &mut map,
                "extensionStatuses",
                &["capabilities"],
                Value::Array(Vec::new()),
            );
        }
        "provider-thread.updated" => {
            fill(
                &mut map,
                "pendingBackgroundTasks",
                &["forkedFrom"],
                Value::Array(Vec::new()),
            );
            fill(
                &mut map,
                "contextUsage",
                &["pendingBackgroundTasks"],
                Value::Null,
            );
            fill(&mut map, "nativeMetadata", &["contextUsage"], Value::Null);
            fill(&mut map, "goal", &["nativeMetadata"], Value::Null);
        }
        "thread.pull-request-link-updated" | "thread.visit-recorded" => {}
        kind if kind.starts_with("thread.") => {
            fill(&mut map, "settledOverride", &["archivedAt"], Value::Null);
            fill(&mut map, "settledAt", &["settledOverride"], Value::Null);
            fill(
                &mut map,
                "lastVisitedAt",
                &[
                    "toolOverrides",
                    "tags",
                    "activeOrderKey",
                    "pinOrderKey",
                    "autoSettleDisabledAt",
                    "pinnedAt",
                    "guestShare",
                    "limitRecovery",
                    "lastSnoozeWakeAt",
                    "snoozedAt",
                    "snoozedUntil",
                    "unsettledAt",
                    "settledAt",
                ],
                Value::Null,
            );
        }
        _ => {}
    }
    Value::Object(map)
}
