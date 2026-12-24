//! A bounded snapshot's projection (`buildBoundedThreadProjection` in `threadHistoryPaging.ts`):
//! the projection as `OrchestrationV2ThreadProjection` encodes it, the bytes a row costs, the
//! recent window a bounded snapshot keeps with the plans, handoffs, messages and pending
//! request cards it needs, and the snapshot item `subscribeThread` sends (`ThreadStream.ts`)
//! with the projection as the wire carries it (`projectThreadProjectionForWire`).
//!
//! `tern-server-projection` reads the snapshot and hands it in.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::js;
use crate::paging::{self, HistoryItem, PAGE_POLICY, Policy};
use crate::projection::{Projected, Projection, Record, Snapshot};
use crate::wire;

/// The key order a schema's encoder writes a context handoff in.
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

/// The key order a schema's encoder writes a plan in.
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

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// A visible row as JSON.
fn row_value(row: Projected) -> Value {
    json!({
        "position": row.position,
        "visibility": row.visibility,
        "sourceThreadId": row.source_thread_id,
        "sourceItemId": row.source_item_id,
        "item": Value::Object(Arc::unwrap_or_clone(row.item)),
    })
}

fn records(records: Vec<Record>) -> Value {
    Value::Array(records.into_iter().map(Value::Object).collect())
}

/// The projection as `OrchestrationV2ThreadProjection` encodes it. It takes the projection's
/// records rather than copying them, but for the items `turnItems` and `visibleTurnItems` share,
/// which the answer holds twice.
pub fn projection_value(projection: Projection) -> Value {
    let updated_at = projection.thread.get("updatedAt").cloned();
    let mut object = Map::new();
    object.insert("thread".into(), Value::Object(projection.thread));
    object.insert("runs".into(), records(projection.runs));
    object.insert("attempts".into(), records(projection.attempts));
    object.insert("nodes".into(), records(projection.nodes));
    object.insert("subagents".into(), records(projection.subagents));
    object.insert(
        "providerSessions".into(),
        records(projection.provider_sessions),
    );
    object.insert(
        "providerThreads".into(),
        records(projection.provider_threads),
    );
    object.insert("providerTurns".into(), records(projection.provider_turns));
    object.insert(
        "runtimeRequests".into(),
        records(projection.runtime_requests),
    );
    object.insert("messages".into(), records(projection.messages));
    object.insert("plans".into(), records(projection.plans));
    object.insert(
        "turnItems".into(),
        Value::Array(
            projection
                .turn_items
                .into_iter()
                .map(|item| Value::Object(Arc::unwrap_or_clone(item)))
                .collect(),
        ),
    );
    object.insert(
        "checkpointScopes".into(),
        records(projection.checkpoint_scopes),
    );
    object.insert("checkpoints".into(), records(projection.checkpoints));
    object.insert(
        "contextHandoffs".into(),
        records(projection.context_handoffs),
    );
    object.insert(
        "contextTransfers".into(),
        records(projection.context_transfers),
    );
    object.insert(
        "visibleTurnItems".into(),
        Value::Array(
            projection
                .visible_turn_items
                .into_iter()
                .map(row_value)
                .collect(),
        ),
    );
    object.insert("updatedAt".into(), updated_at.unwrap_or(Value::Null));
    Value::Object(object)
}

/// `isRetainedDependency`: clients build an open question's or approval's panel from its row.
fn is_retained_dependency(item: &Record, pending: &HashSet<&str>) -> bool {
    match text(item, "type") {
        Some("run_interrupt_request") => true,
        Some("user_input_request" | "approval_request") => {
            text(item, "requestId").is_some_and(|id| pending.contains(id))
        }
        _ => false,
    }
}

/// Whether a row is the thread's own, which the snapshot carries in `turnItems` as well.
pub fn is_local(row: &Projected, thread_id: &str) -> bool {
    row.visibility == "local" || row.source_thread_id == thread_id
}

/// `projectedRowBoundedSnapshotEncodedBytes`: a local row's item counts twice, since the
/// snapshot carries it in `turnItems` as well.
fn bounded_row_bytes(row: &Projected, thread_id: &str) -> i64 {
    let item = js::object_bytes(&row.item);
    let row_bytes = json_row_bytes(row, item);
    (if is_local(row, thread_id) {
        row_bytes + item
    } else {
        row_bytes
    }) as i64
}

/// `JSON.stringify` of a row, given its item's size.
fn json_row_bytes(row: &Projected, item_bytes: usize) -> usize {
    let head = json!({
        "position": row.position,
        "visibility": row.visibility,
        "sourceThreadId": row.source_thread_id,
        "sourceItemId": row.source_item_id,
    });
    // `{…,"item":<item>}` is the head without its closing brace, the key, and the item.
    js::json_bytes(&head) - 1 + ",\"item\":".len() + item_bytes + 1
}

/// `projectedRowEncodedBytes`.
pub fn row_bytes(row: &Projected) -> i64 {
    json_row_bytes(row, js::object_bytes(&row.item)) as i64
}

/// What `buildBoundedThreadProjection` returns.
pub struct Bounded {
    pub projection: Projection,
    pub history_cursor: Option<String>,
    pub has_more_history: bool,
    pub latest_local_turn_ordinal: Option<i64>,
}

/// `buildBoundedThreadProjection` over a projection already projected for the wire.
pub fn build(projection: Projection, snapshot_sequence: i64) -> Bounded {
    let policy = PAGE_POLICY;
    let thread_id = text(&projection.thread, "id")
        .unwrap_or_default()
        .to_owned();
    let run_ordinals: HashMap<&str, i64> = projection
        .runs
        .iter()
        .filter_map(|run| Some((text(run, "id")?, run.get("ordinal")?.as_i64()?)))
        .collect();
    let mut latest_todo: Option<&Record> = None;
    let mut latest_todo_ordinal = -1;
    for plan in &projection.plans {
        let ordinal = text(plan, "runId").and_then(|run| run_ordinals.get(run).copied());
        if text(plan, "kind") == Some("todo_list")
            && text(plan, "status") != Some("superseded")
            && let Some(ordinal) = ordinal
            && ordinal >= latest_todo_ordinal
        {
            latest_todo = Some(plan);
            latest_todo_ordinal = ordinal;
        }
    }
    let latest_todo_id = latest_todo
        .and_then(|plan| text(plan, "id"))
        .map(str::to_owned);
    let is_latest_todo =
        |plan: &Record| latest_todo_id.is_some() && text(plan, "id") == latest_todo_id.as_deref();
    let open_handoff =
        |handoff: &Record| matches!(text(handoff, "status"), Some("pending" | "ready"));

    let control_plans: Vec<Record> = projection
        .plans
        .iter()
        .filter(|plan| text(plan, "status") == Some("active") || is_latest_todo(plan))
        .cloned()
        .collect();
    let control_handoffs: Vec<Record> = projection
        .context_handoffs
        .iter()
        .filter(|handoff| open_handoff(handoff))
        .cloned()
        .collect();
    let latest_local_turn_ordinal = projection
        .turn_items
        .iter()
        .filter_map(|item| item.get("ordinal").and_then(Value::as_i64))
        .max();

    let pending: HashSet<&str> = projection
        .runtime_requests
        .iter()
        .filter(|request| text(request, "status") == Some("pending"))
        .filter_map(|request| text(request, "id"))
        .collect();
    let reserve: i64 = projection
        .turn_items
        .iter()
        .filter(|item| is_retained_dependency(item, &pending))
        .map(|item| js::object_bytes(item) as i64)
        .sum();
    let control_bytes = {
        let control = Projection {
            thread: projection.thread.clone(),
            runs: projection.runs.clone(),
            attempts: projection.attempts.clone(),
            nodes: projection.nodes.clone(),
            subagents: projection.subagents.clone(),
            provider_sessions: projection.provider_sessions.clone(),
            provider_threads: projection.provider_threads.clone(),
            provider_turns: projection.provider_turns.clone(),
            runtime_requests: projection.runtime_requests.clone(),
            plans: control_plans,
            checkpoint_scopes: projection.checkpoint_scopes.clone(),
            checkpoints: projection.checkpoints.clone(),
            context_handoffs: control_handoffs,
            context_transfers: projection.context_transfers.clone(),
            ..Projection::default()
        };
        js::json_bytes(&projection_value(control)) as i64
    };
    // Control state cannot be paged, so the window keeps half the budget; dependency cards take
    // their reserve from that half.
    let budget = (policy.max_encoded_bytes / 2 - reserve)
        .max(0)
        .max(policy.max_encoded_bytes - reserve - control_bytes - 1_024);
    let window_policy = Policy {
        max_encoded_bytes: budget,
        ..policy
    };
    let page = paging::select_older_page(
        &projection.visible_turn_items,
        projection.visible_turn_items.len(),
        snapshot_sequence,
        &window_policy,
        |row| bounded_row_bytes(row, &thread_id),
    );
    let visible: Vec<Projected> = page
        .rows
        .iter()
        .enumerate()
        .map(|(position, index)| Projected {
            position,
            ..projection.visible_turn_items[*index].clone()
        })
        .collect();

    let visible_local: HashSet<&str> = visible
        .iter()
        .filter(|row| is_local(row, &thread_id))
        .map(|row| row.source_item_id.as_str())
        .collect();
    let mut turn_items: Vec<Arc<Record>> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let window_items = visible
        .iter()
        .filter(|row| is_local(row, &thread_id))
        .map(|row| row.item.clone());
    let dependencies = projection
        .turn_items
        .iter()
        .filter(|item| {
            is_retained_dependency(item, &pending)
                && text(item, "id").is_none_or(|id| !visible_local.contains(id))
        })
        .cloned();
    for item in window_items.chain(dependencies) {
        // A `Map` keyed by id: a later item with the same id keeps the first one's place.
        let id = text(&item, "id").unwrap_or_default().to_owned();
        if let Some(existing) = turn_items
            .iter_mut()
            .find(|existing| seen.contains(&id) && text(existing, "id") == Some(&id))
        {
            *existing = item;
        } else {
            seen.insert(id);
            turn_items.push(item);
        }
    }

    let visible_plans: HashSet<&str> = turn_items
        .iter()
        .filter(|item| matches!(item.kind(), "proposed_plan" | "todo_list"))
        .filter_map(|item| text(item, "planId"))
        .collect();
    let visible_handoffs: HashSet<&str> = turn_items
        .iter()
        .filter(|item| item.kind() == "handoff")
        .filter_map(|item| text(item, "contextHandoffId"))
        .collect();
    let plans: Vec<Record> = projection
        .plans
        .iter()
        .filter(|plan| {
            text(plan, "status") == Some("active")
                || is_latest_todo(plan)
                || text(plan, "id").is_some_and(|id| visible_plans.contains(id))
        })
        .map(|plan| {
            if text(plan, "status") == Some("active") || is_latest_todo(plan) {
                return plan.clone();
            }
            let mut plan = plan.clone();
            if text(&plan, "kind") == Some("proposed_plan") {
                plan.insert("markdown".into(), "".into());
            } else {
                plan.insert("explanation".into(), js::undefined());
            }
            plan.insert("detailInTurnItem".into(), Value::Bool(true));
            js::reorder(&mut plan, PLAN_FIELDS);
            plan
        })
        .collect();
    let context_handoffs: Vec<Record> = projection
        .context_handoffs
        .iter()
        .filter(|handoff| {
            open_handoff(handoff)
                || text(handoff, "id").is_some_and(|id| visible_handoffs.contains(id))
        })
        .map(|handoff| {
            if open_handoff(handoff) {
                return handoff.clone();
            }
            let mut handoff = handoff.clone();
            handoff.insert("summaryText".into(), "".into());
            handoff.insert("detailInTurnItem".into(), Value::Bool(true));
            js::reorder(&mut handoff, CONTEXT_HANDOFF_FIELDS);
            handoff
        })
        .collect();
    let messages = bounded_messages(&projection, &turn_items);
    let history_cursor = page.next_cursor;
    let has_more_history = page.has_more_history;
    Bounded {
        projection: Projection {
            plans,
            context_handoffs,
            messages,
            turn_items,
            visible_turn_items: visible,
            ..projection
        },
        history_cursor,
        has_more_history,
        latest_local_turn_ordinal,
    }
}

/// `messagesForBoundedProjection`.
fn bounded_messages(projection: &Projection, turn_items: &[Arc<Record>]) -> Vec<Record> {
    let mut messages: HashSet<String> = turn_items
        .iter()
        .filter_map(|item| item.get("messageId"))
        .map(|id| match id {
            Value::String(id) => id.clone(),
            other => js::stringify(other),
        })
        .collect();
    let mut latest: Option<&Record> = None;
    for run in &projection.runs {
        let ordinal = run.get("ordinal").and_then(Value::as_f64).unwrap_or(0.0);
        if latest.is_none_or(|latest| {
            ordinal > latest.get("ordinal").and_then(Value::as_f64).unwrap_or(0.0)
        }) {
            latest = Some(run);
        }
    }
    let latest_id = latest.and_then(|run| text(run, "id"));
    let mut runs: HashSet<&str> = HashSet::new();
    for run in &projection.runs {
        if text(run, "id") == latest_id
            || matches!(
                text(run, "status"),
                Some("preparing" | "starting" | "running" | "waiting" | "queued")
            )
        {
            if let Some(id) = text(run, "id") {
                runs.insert(id);
            }
            if let Some(message) = text(run, "userMessageId") {
                messages.insert(message.to_owned());
            }
        }
    }
    projection
        .messages
        .iter()
        .filter(|message| {
            text(message, "id").is_some_and(|id| messages.contains(id))
                || text(message, "runId").is_some_and(|run| runs.contains(run))
                || message.contains_key("delegatedCompletion")
                || message.get("workflowScript") == Some(&Value::Bool(true))
        })
        .cloned()
        .collect()
}

/// `projectThreadProjectionForWire`. Items shared by `turnItems` and `visibleTurnItems` are
/// projected once.
pub fn project_for_wire(mut projection: Projection) -> Projection {
    let mut projected: HashMap<(String, String), Arc<Record>> = HashMap::new();
    let mut project = |item: &Arc<Record>| {
        let key = (
            text(item, "threadId").unwrap_or_default().to_owned(),
            text(item, "id").unwrap_or_default().to_owned(),
        );
        projected
            .entry(key)
            .or_insert_with(|| Arc::new(wire::project_turn_item((**item).clone())))
            .clone()
    };
    for checkpoint in &mut projection.checkpoints {
        wire::cap_checkpoint(checkpoint);
    }
    projection.context_handoffs = projection
        .context_handoffs
        .into_iter()
        .map(wire::project_context_handoff)
        .collect();
    projection.turn_items = projection.turn_items.iter().map(&mut project).collect();
    for row in &mut projection.visible_turn_items {
        row.item = project(&row.item);
    }
    projection
}

/// The snapshot item for a bounded snapshot (`buildBoundedThreadStreamSnapshot`).
pub fn bounded_item(snapshot: Snapshot) -> Value {
    let projection = project_for_wire(snapshot.projection);
    let bounded = build(projection, snapshot.sequence);
    let mut item = Map::new();
    item.insert("kind".into(), "snapshot".into());
    item.insert("snapshotSequence".into(), snapshot.sequence.into());
    item.insert("projection".into(), projection_value(bounded.projection));
    item.insert(
        "historyCursor".into(),
        bounded.history_cursor.map_or(Value::Null, Value::String),
    );
    item.insert("hasMoreHistory".into(), bounded.has_more_history.into());
    item.insert(
        "latestLocalTurnOrdinal".into(),
        bounded
            .latest_local_turn_ordinal
            .map_or(Value::Null, Value::from),
    );
    let mut item = Value::Object(item);
    js::to_wire(&mut item);
    item
}

/// The snapshot item for a whole snapshot.
pub fn whole_item(snapshot: Snapshot) -> Value {
    let projection = project_for_wire(snapshot.projection);
    let mut item = json!({
        "kind": "snapshot",
        "snapshotSequence": snapshot.sequence,
        "projection": projection_value(projection),
    });
    js::to_wire(&mut item);
    item
}
