//! What `ProviderEventIngestor.normalize` decides of an adapter event, from the rows read for it.
//!
//! An event names its thread, run and node from the entity it carries, falling back to the run
//! being ingested (`??` in upstream, so a `null` falls back too). Its driver is the adapter's,
//! its time the moment it is normalized (`domain`). A turn that ends cancels the questions it
//! asked that nobody answered (`dismissNativeUserInputs`: `unanswered`, `dismissed`), a steer's
//! message moves between pending and completed (`steered`), a provider-native subagent's child
//! thread is created or renamed (`offered_child`, `child_thread`) and its model reaches its
//! thread (`model_options`, `subagent_model`). File changes are bounded for storage
//! (`bound_file_change`), a to-do list's steps are timed (`with_step_durations`) and a failed
//! turn leaves its error item (`failure_item`).
//!
//! `tern-server-threads`' `turns::ingest` reads the rows each decision asks for, in the
//! transaction that stores what comes back.

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};
use tern_server_wire::time::parse_millis;

use super::domain::Domain;
use super::schemas;
use super::selection::selections_equal;

type Record = Map<String, Value>;

/// The run an adapter event is ingested for (`ProviderEventIngestInput`).
pub struct Input<'a> {
    pub thread_id: &'a str,
    /// The run and its root node; `None` for what a session reports outside any turn.
    pub run_id: Option<&'a str>,
    pub node_id: Option<&'a str>,
    pub provider_instance_id: &'a str,
}

/// `a ?? b` for an id: a missing or `null` value falls back.
fn or(value: &Value, fallback: &str) -> String {
    value.as_str().unwrap_or(fallback).to_owned()
}

/// `a ?? b` for an id the event may leave out.
fn or_none(value: &Value, fallback: Option<&str>) -> Option<String> {
    value.as_str().or(fallback).map(str::to_owned)
}

/// The ids a domain event takes from its entity: its thread, run and node.
pub type Names<'a> = (&'a Value, &'a Value, &'a Value);

/// `makeDomainEvent`.
pub fn domain(
    input: &Input<'_>,
    event: &Value,
    kind: &'static str,
    payload: Record,
    (thread_id, run_id, node_id): Names<'_>,
    occurred_at: &str,
) -> Domain {
    Domain {
        kind,
        thread_id: or(thread_id, input.thread_id),
        run_id: or_none(run_id, input.run_id),
        node_id: or_none(node_id, input.node_id),
        driver: event["driver"].as_str().map(str::to_owned),
        provider_instance_id: Some(input.provider_instance_id.to_owned()),
        occurred_at: occurred_at.to_owned(),
        payload,
    }
}

/// The child thread an `app_thread.created` event offers. `makeSubagentChildThread` sets
/// `historyOrigin: undefined`, which the bridge's JSON codec sends as `null` and upstream's own
/// store leaves out.
pub fn offered_child(event: &Value) -> Record {
    let mut offered = event["appThread"].as_object().cloned().unwrap_or_default();
    if offered.get("historyOrigin") == Some(&Value::Null) {
        offered.remove("historyOrigin");
    }
    offered
}

/// A provider's own child thread (a native subagent's), or a change to its title or model, from
/// the thread stored under its id: created when none is, left alone when only created once
/// (`createOnly`) or unchanged, else renamed or moved to the offered model. `Err` when the stored
/// row is one Rust cannot rewrite.
pub fn child_thread(
    input: &Input<'_>,
    event: &Value,
    offered: Record,
    existing: Option<Result<Thread, Unreadable>>,
    now: &str,
) -> Result<Option<Domain>, Unreadable> {
    let null = Value::Null;
    let id = offered
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let (kind, payload) = match existing {
        None => (
            "thread.created",
            Thread(offered.clone())
                .encode()
                .unwrap_or_else(|_| offered.clone()),
        ),
        Some(Ok(mut existing)) => {
            if event["createOnly"] == true
                || (existing.get("title") == offered.get("title")
                    && selections_equal(
                        existing.get("modelSelection").unwrap_or(&null),
                        offered.get("modelSelection").unwrap_or(&null),
                    ))
            {
                return Ok(None);
            }
            for key in ["title", "modelSelection"] {
                existing.set(key, offered.get(key).cloned().unwrap_or(Value::Null));
            }
            existing.set("updatedAt", json!(now));
            let Ok(encoded) = existing.encode() else {
                return Ok(None);
            };
            ("thread.metadata-updated", encoded)
        }
        Some(Err(unreadable)) => return Err(unreadable),
    };
    Ok(Some(domain(
        input,
        event,
        kind,
        payload,
        (&json!(id), &null, &null),
        now,
    )))
}

/// A provider changed an option of the thread's model, such as its reasoning effort
/// (`thread_model_selection.updated`): each option of the thread's model on the event's instance
/// moves only from the value the change names. `None` when nothing changes.
pub fn model_options(
    input: &Input<'_>,
    event: &Value,
    mut thread: Thread,
    now: &str,
) -> Option<Domain> {
    let null = Value::Null;
    let mut current = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
    if current["instanceId"] != event["instanceId"] {
        return None;
    }
    let options = current.get_mut("options").and_then(Value::as_array_mut)?;
    let changes = event["changes"].as_array().cloned().unwrap_or_default();
    let mut changed = false;
    for option in options.iter_mut() {
        if let Some(change) = changes
            .iter()
            .find(|change| change["id"] == option["id"] && change["from"] == option["value"])
        {
            changed = true;
            option["value"] = change["to"].clone();
        }
    }
    if !changed {
        return None;
    }
    thread.set("modelSelection", current);
    thread.set("updatedAt", json!(now));
    let payload = thread.encode().ok()?;
    let thread_id = json!(event["threadId"].as_str().unwrap_or_default());
    Some(domain(
        input,
        event,
        "thread.model-selection-updated",
        payload,
        (&thread_id, &null, &null),
        now,
    ))
}

/// Whether a provider turn's status ends it, which dismisses the questions it left open.
pub fn ends_turn(status: &Value) -> bool {
    matches!(
        status.as_str(),
        Some("completed" | "interrupted" | "failed" | "cancelled")
    )
}

/// The pending `user_input` requests of an ending turn that nobody can answer any more: those
/// not answered as a message.
pub fn unanswered(requests: Vec<Record>) -> Vec<Record> {
    requests
        .into_iter()
        .filter(|request| request["responseCapability"]["type"] != "message")
        .collect()
}

/// `dismissNativeUserInputs`: the `unanswered` questions of a turn that ended are cancelled with
/// their nodes (read by the requests' `nodeId`s) and their items (the turn's
/// `user_input_request` items), but for those the provider kept (`retainedRuntimeRequestIds`).
pub fn dismissed(
    input: &Input<'_>,
    event: &Value,
    thread_id: &str,
    requests: Vec<Record>,
    nodes: Vec<Record>,
    items: Vec<Record>,
    now: &str,
) -> Vec<Domain> {
    let kept: Vec<&str> = event["retainedRuntimeRequestIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let is_kept = |id: &Value| id.as_str().is_some_and(|id| kept.contains(&id));
    let request_ids: Vec<&str> = requests
        .iter()
        .filter_map(|request| request["id"].as_str())
        .collect();
    let thread = json!(thread_id);
    let null = Value::Null;
    let mut events = Vec::new();
    for request in &requests {
        if is_kept(&request["id"]) {
            continue;
        }
        let mut cancelled = request.clone();
        cancelled.insert("status".into(), json!("cancelled"));
        cancelled.insert("resolvedAt".into(), json!(now));
        events.push(domain(
            input,
            event,
            "runtime-request.updated",
            cancelled,
            (&thread, &null, &request["nodeId"]),
            now,
        ));
    }
    for node in nodes {
        if is_kept(&node["runtimeRequestId"]) {
            continue;
        }
        let mut cancelled = node.clone();
        cancelled.insert("status".into(), json!("cancelled"));
        cancelled.insert("completedAt".into(), json!(now));
        events.push(domain(
            input,
            event,
            "node.updated",
            cancelled,
            (&thread, &node["runId"], &node["id"]),
            now,
        ));
    }
    let asked = |item: &Record| {
        item["requestId"]
            .as_str()
            .is_some_and(|id| request_ids.contains(&id))
    };
    for item in items.into_iter().filter(asked) {
        if is_kept(&item["requestId"]) {
            continue;
        }
        let mut cancelled = item.clone();
        cancelled.insert("status".into(), json!("cancelled"));
        cancelled.insert("completedAt".into(), json!(now));
        cancelled.insert("updatedAt".into(), json!(now));
        events.push(domain(
            input,
            event,
            "turn-item.updated",
            cancelled,
            (&thread, &item["runId"], &item["nodeId"]),
            now,
        ));
    }
    events
}

/// A steered message's item at the status the provider reports: only a user message, only
/// between `pending` and `completed`, and only when the status changes.
pub fn steered(mut item: Record, status: &Value, now: &str) -> Option<Record> {
    let current = item.get("status").cloned().unwrap_or(Value::Null);
    if item.get("type") != Some(&json!("user_message"))
        || &current == status
        || (current != "pending" && current != "completed")
    {
        return None;
    }
    let completed_at = if status == "pending" {
        Value::Null
    } else {
        json!(now)
    };
    item.insert("status".into(), status.clone());
    item.insert("completedAt".into(), completed_at);
    item.insert("updatedAt".into(), json!(now));
    Some(item)
}

/// The child thread whose model a `subagent.updated` event reports (`syncSubagentThreadModel`):
/// a provider-native subagent's, when it names a model.
pub fn subagent_model_child(event: &Value) -> Option<&str> {
    let subagent = &event["subagent"];
    let child_id = subagent["childThreadId"].as_str()?;
    if subagent["origin"] != "provider_native"
        || (subagent["model"].is_null() && subagent.get("modelSelection").is_none())
    {
        return None;
    }
    Some(child_id)
}

/// The model a native subagent turned out to run on, on its child thread: the selection it
/// reported, else its model on the thread's instance. `None` when the thread runs on it already.
pub fn subagent_model(
    input: &Input<'_>,
    event: &Value,
    child_id: &str,
    mut thread: Thread,
    now: &str,
) -> Option<Domain> {
    let subagent = &event["subagent"];
    let model = &subagent["model"];
    let current = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
    let selection = match subagent.get("modelSelection") {
        Some(reported) => reported.clone(),
        None if model.is_null() || *model == current["model"] => current.clone(),
        None => json!({ "instanceId": current["instanceId"], "model": model }),
    };
    if selections_equal(&current, &selection) {
        return None;
    }
    thread.set("modelSelection", selection);
    thread.set("updatedAt", json!(now));
    let payload = thread.encode().ok()?;
    let null = Value::Null;
    Some(domain(
        input,
        event,
        "thread.model-selection-updated",
        payload,
        (&json!(child_id), &null, &null),
        now,
    ))
}

pub const MAX_DETAIL_STRING_BYTES: usize = 32_768;
pub const TRUNCATION_MARKER: &str = "\n… output truncated for transport";

/// `truncateDetail`: text over 32 KiB, cut to fit with the marker. The prefix is the first
/// `budget` UTF-16 units, then the first `budget` bytes of that, losing a character cut in two.
pub fn truncate_detail(value: &str) -> Option<String> {
    if value.len() <= MAX_DETAIL_STRING_BYTES {
        return None;
    }
    let budget = MAX_DETAIL_STRING_BYTES - TRUNCATION_MARKER.len();
    let mut units = 0;
    let mut end = 0;
    for (index, character) in value.char_indices() {
        units += character.len_utf16();
        if units > budget || index + character.len_utf8() > budget {
            break;
        }
        end = index + character.len_utf8();
    }
    let prefix = value[..end]
        .strip_suffix('\u{FFFD}')
        .unwrap_or(&value[..end]);
    Some(format!("{prefix}{TRUNCATION_MARKER}"))
}

/// `boundFileChangeForStorage`.
pub fn bound_file_change(mut item: Record) -> Record {
    if item.get("type").and_then(Value::as_str) != Some("file_change") {
        return item;
    }
    for key in ["diffStr", "oldStr", "newStr"] {
        if let Some(bounded) = item
            .get(key)
            .and_then(Value::as_str)
            .and_then(truncate_detail)
        {
            item.insert(key.into(), json!(bounded));
        }
    }
    item
}

/// `withPlanStepDurations`: how long each step of a to-do list took. A step keeps its timing
/// only while its id and text are unchanged.
pub fn with_step_durations(
    mut plan: Record,
    previous: Option<&Value>,
    occurred_at: &str,
) -> Record {
    let occurred_ms = parse_millis(occurred_at).unwrap_or_default();
    let previous_steps: Vec<&Value> = previous
        .and_then(|previous| previous["steps"].as_array())
        .map(|steps| steps.iter().collect())
        .unwrap_or_default();
    let prior_of = |step: &Value| -> Option<&Value> {
        previous_steps
            .iter()
            .find(|prior| prior["id"] == step["id"])
            .copied()
            .filter(|prior| prior["text"] == step["text"])
    };
    let steps: Vec<Value> = plan
        .get("steps")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let has_new_completion = steps.iter().any(|step| {
        step["status"] == "completed"
            && prior_of(step).is_none_or(|prior| prior["status"] != "completed")
    });
    let mut fallback_consumed = false;
    let mut out = Vec::with_capacity(steps.len());
    for step in &steps {
        let prior = prior_of(step);
        let mut next = schemas::ordered(&[
            ("id", step["id"].clone()),
            ("text", step["text"].clone()),
            ("status", step["status"].clone()),
        ]);
        let prior_status = prior.map(|prior| &prior["status"]);
        let prior_anchor = prior.and_then(|prior| prior["durationAnchorAt"].as_str());
        if step["status"] == "completed" {
            if prior_status.is_some_and(|status| status == "completed") {
                if let Some(duration) = prior.and_then(|prior| prior.get("durationMs")) {
                    next.insert("durationMs".into(), duration.clone());
                }
            } else {
                let anchor = if prior_status.is_some_and(|status| status == "running")
                    || !fallback_consumed
                {
                    prior_anchor
                } else {
                    Some(occurred_at)
                };
                fallback_consumed = true;
                let duration = match anchor {
                    None => 0,
                    Some(anchor) => {
                        parse_millis(anchor).map_or(0, |anchor| (occurred_ms - anchor).max(0))
                    }
                };
                if duration > 0 {
                    next.insert("durationMs".into(), json!(duration));
                }
            }
        } else if step["status"] == "running" {
            let anchor = if prior_status.is_some_and(|status| status == "running") {
                prior_anchor.unwrap_or(occurred_at)
            } else {
                occurred_at
            };
            next.insert("durationAnchorAt".into(), json!(anchor));
        } else {
            let anchor =
                if has_new_completion || prior_status.is_none_or(|status| status != "pending") {
                    occurred_at
                } else {
                    prior_anchor.unwrap_or(occurred_at)
                };
            next.insert("durationAnchorAt".into(), json!(anchor));
        }
        out.push(Value::Object(next));
    }
    plan.insert("steps".into(), Value::Array(out));
    plan
}

/// `makeProviderFailureTurnItem`: the error item a failed turn's terminal leaves, with its
/// failure in the standard shape (`terminalFailure`), under the id the event gives or the one
/// `provider_item` derives from the driver and native item (`derive.turnItemFromProviderItem`).
pub fn failure_item(
    (thread_id, run_id, node_id): (&str, &str, &str),
    event: &Value,
    failure: Value,
    provider_item: impl FnOnce(&str, &str) -> String,
    now: &str,
) -> Record {
    let driver = event["driver"].as_str().unwrap_or_default();
    let provider_turn = event["providerTurnId"].as_str().unwrap_or_default();
    let id = event["failureItemId"].as_str().map_or_else(
        || provider_item(driver, &format!("terminal-failure:{provider_turn}")),
        str::to_owned,
    );
    let title = if failure["class"] == "usage_limit" {
        "Usage limit reached"
    } else {
        "Provider error"
    };
    let started = event["retryStartedAt"].as_str().unwrap_or(now);
    let mut item = schemas::ordered(&[
        ("id", json!(id)),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(node_id)),
        ("providerThreadId", event["providerThreadId"].clone()),
        ("providerTurnId", json!(provider_turn)),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", event["failureItemOrdinal"].clone()),
        ("status", json!("failed")),
        ("title", json!(title)),
        ("startedAt", json!(started)),
        ("completedAt", json!(now)),
        ("updatedAt", json!(now)),
        ("type", json!("error")),
        ("failure", failure),
    ]);
    if let Some(retry) = event.get("retry") {
        item.insert("retry".into(), retry.clone());
    }
    item
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(id: &str, status: &str) -> Value {
        json!({ "id": id, "text": id, "status": status })
    }

    #[test]
    fn a_completed_step_takes_the_time_since_it_started_running() {
        let plan =
            json!({ "kind": "todo_list", "steps": [step("a", "running"), step("b", "pending")] });
        let first = with_step_durations(
            plan.as_object().unwrap().clone(),
            None,
            "2026-12-02T00:00:00.000Z",
        );
        assert_eq!(
            first["steps"][0]["durationAnchorAt"],
            "2026-12-02T00:00:00.000Z"
        );
        let done =
            json!({ "kind": "todo_list", "steps": [step("a", "completed"), step("b", "running")] });
        let second = with_step_durations(
            done.as_object().unwrap().clone(),
            Some(&Value::Object(first)),
            "2026-12-02T00:00:02.500Z",
        );
        assert_eq!(second["steps"][0]["durationMs"], 2500);
        // `b` starts running now.
        assert_eq!(
            second["steps"][1]["durationAnchorAt"],
            "2026-12-02T00:00:02.500Z"
        );
    }

    #[test]
    fn a_long_diff_is_cut_to_the_wire_limit() {
        let text = "가".repeat(20_000);
        let cut = truncate_detail(&text).unwrap();
        assert!(cut.len() <= MAX_DETAIL_STRING_BYTES);
        assert!(cut.ends_with(TRUNCATION_MARKER));
        assert!(truncate_detail("short").is_none());
    }
}
