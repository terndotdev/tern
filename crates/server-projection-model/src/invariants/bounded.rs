//! A bounded snapshot's invariants: the projection encodes every record in the schema's order,
//! a row costs its JSON's bytes, and the window keeps the newest rows its budget admits with
//! the turn items, plans, handoffs and messages they need.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::{Value, json};

use super::{CASES, Draw};
use crate::bounded::{PLAN_FIELDS, build, is_local, projection_value, row_bytes};
use crate::js::{is_undefined, stringify};
use crate::paging::{MAX_ENCODED_BYTES, decode_cursor};
use crate::projection::{Projected, Projection, Record};

const RUNS: &[&str] = &["r0", "r1", "r2", "r3"];
const KINDS: &[&str] = &[
    "assistant_message",
    "proposed_plan",
    "todo_list",
    "handoff",
    "run_interrupt_request",
    "user_input_request",
    "approval_request",
];

fn record(value: Value) -> Record {
    match value {
        Value::Object(object) => object,
        _ => unreachable!("records are objects"),
    }
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// A thread's records from small sets where the window branches; `size` draws how long an
/// item's text is.
fn projection(draw: &mut Draw, size: &dyn Fn(&mut Draw) -> usize) -> Projection {
    let kept: Vec<&str> = RUNS.iter().copied().filter(|_| draw.below(4) > 0).collect();
    let runs = kept
        .into_iter()
        .map(|id| {
            record(json!({
                "id": id,
                "ordinal": draw.below(4),
                "status": draw.pick(&["completed", "running", "queued", "cancelled"]),
                "userMessageId": message_id(draw.below(6)),
                "notes": "x".repeat(size(draw)),
            }))
        })
        .collect();
    let plans = (0..draw.below(5))
        .map(|index| {
            let mut plan = record(json!({
                "explanation": "why",
                "id": format!("p{index}"),
                "kind": draw.pick(&["proposed_plan", "todo_list"]),
                "markdown": "# plan",
                "status": draw.pick(&["active", "completed", "superseded"]),
            }));
            if draw.below(4) > 0 {
                plan.insert("runId".into(), json!(draw.pick(RUNS)));
            }
            plan
        })
        .collect();
    let context_handoffs = (0..draw.below(4))
        .map(|index| {
            record(json!({
                "summaryText": "summary",
                "id": format!("h{index}"),
                "status": draw.pick(&["pending", "ready", "completed"]),
            }))
        })
        .collect();
    let runtime_requests = (0..draw.below(4))
        .map(|index| {
            record(json!({
                "id": format!("q{index}"),
                "status": draw.pick(&["pending", "resolved"]),
            }))
        })
        .collect();
    let messages = (0..draw.below(7))
        .map(|index| {
            let mut message = record(json!({ "id": message_id(index) }));
            if draw.below(2) == 0 {
                message.insert("runId".into(), json!(draw.pick(RUNS)));
            }
            match draw.below(6) {
                0 => {
                    message.insert("delegatedCompletion".into(), json!({}));
                }
                1 => {
                    message.insert("workflowScript".into(), json!(draw.below(2) == 0));
                }
                _ => {}
            }
            message
        })
        .collect();
    let turn_items: Vec<Arc<Record>> = (0..draw.below(12))
        .map(|index| {
            let kind = *draw.pick(KINDS);
            let mut item = record(json!({
                "id": format!("i{index}"),
                "threadId": "t",
                "type": kind,
                "ordinal": index * 2,
                "text": "x".repeat(size(draw)),
            }));
            match kind {
                "proposed_plan" | "todo_list" => {
                    item.insert("planId".into(), json!(format!("p{}", draw.below(6))));
                }
                "handoff" => {
                    item.insert(
                        "contextHandoffId".into(),
                        json!(format!("h{}", draw.below(5))),
                    );
                }
                "user_input_request" | "approval_request" => {
                    item.insert("requestId".into(), json!(format!("q{}", draw.below(5))));
                }
                _ => {}
            }
            match draw.below(4) {
                0 => {
                    item.insert("messageId".into(), json!(format!("m{}", draw.below(7))));
                }
                1 => {
                    item.insert("messageId".into(), json!(draw.below(3)));
                }
                _ => {}
            }
            Arc::new(item)
        })
        .collect();
    // Inherited rows first, some kept in the thread itself, then the thread's own items, some
    // of them hidden.
    let mut visible: Vec<Projected> = (0..draw.below(4))
        .map(|index| Projected {
            position: 0,
            visibility: draw.pick(&["inherited", "synthetic"]),
            source_thread_id: (*draw.pick(&["s", "s", "t"])).to_owned(),
            source_item_id: format!("s{index}"),
            item: Arc::new(record(json!({
                "id": format!("s{index}"),
                "threadId": "s",
                "type": "assistant_message",
                "text": "x".repeat(size(draw)),
            }))),
        })
        .collect();
    visible.extend(
        turn_items
            .iter()
            .filter(|_| draw.below(5) > 0)
            .map(|item| Projected {
                position: 0,
                visibility: "local",
                source_thread_id: "t".to_owned(),
                source_item_id: text(item, "id").unwrap_or_default().to_owned(),
                item: item.clone(),
            }),
    );
    for (position, row) in visible.iter_mut().enumerate() {
        row.position = position;
    }
    let mut thread = record(json!({ "id": "t" }));
    if draw.below(2) == 0 {
        thread.insert("updatedAt".into(), json!("2026-12-19T00:00:00.000Z"));
    }
    Projection {
        thread,
        runs,
        plans,
        context_handoffs,
        runtime_requests,
        messages,
        turn_items,
        visible_turn_items: visible,
        ..Projection::default()
    }
}

/// A message's id; the even ones read as numbers, as a turn item's numeric `messageId` names
/// them.
fn message_id(index: usize) -> String {
    if index.is_multiple_of(2) {
        index.to_string()
    } else {
        format!("m{index}")
    }
}

fn small(draw: &mut Draw) -> usize {
    draw.below(20)
}

fn row_json(row: &Projected) -> Value {
    json!({
        "position": row.position,
        "visibility": row.visibility,
        "sourceThreadId": row.source_thread_id,
        "sourceItemId": row.source_item_id,
        "item": Value::Object((*row.item).clone()),
    })
}

#[test]
fn invariant_a_projection_encodes_every_record_in_the_schemas_order() {
    let mut draw = Draw::new(0x5EED_3401);
    for _ in 0..CASES {
        let projection = projection(&mut draw, &small);
        let value = projection_value(projection.clone());
        let object = value.as_object().cloned().unwrap_or_default();
        assert_eq!(
            object.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "thread",
                "runs",
                "attempts",
                "nodes",
                "subagents",
                "providerSessions",
                "providerThreads",
                "providerTurns",
                "runtimeRequests",
                "messages",
                "plans",
                "turnItems",
                "checkpointScopes",
                "checkpoints",
                "contextHandoffs",
                "contextTransfers",
                "visibleTurnItems",
                "updatedAt",
            ]
        );
        let records =
            |records: &[Record]| Value::Array(records.iter().cloned().map(Value::Object).collect());
        assert_eq!(object["thread"], Value::Object(projection.thread.clone()));
        assert_eq!(object["runs"], records(&projection.runs));
        assert_eq!(object["plans"], records(&projection.plans));
        assert_eq!(object["messages"], records(&projection.messages));
        assert_eq!(
            object["contextHandoffs"],
            records(&projection.context_handoffs)
        );
        assert_eq!(
            object["runtimeRequests"],
            records(&projection.runtime_requests)
        );
        assert_eq!(
            object["turnItems"],
            Value::Array(
                projection
                    .turn_items
                    .iter()
                    .map(|item| Value::Object((**item).clone()))
                    .collect()
            )
        );
        assert_eq!(
            object["visibleTurnItems"],
            Value::Array(projection.visible_turn_items.iter().map(row_json).collect())
        );
        assert_eq!(
            object["updatedAt"],
            projection
                .thread
                .get("updatedAt")
                .cloned()
                .unwrap_or(Value::Null)
        );
    }
}

#[test]
fn invariant_a_row_costs_its_jsons_bytes() {
    let mut draw = Draw::new(0x5EED_3402);
    for _ in 0..CASES {
        let projection = projection(&mut draw, &small);
        for row in &projection.visible_turn_items {
            assert_eq!(
                row_bytes(row),
                stringify(&row_json(row)).len() as i64,
                "{row:?}"
            );
            assert_eq!(
                is_local(row, "t"),
                row.visibility == "local" || row.source_thread_id == "t"
            );
        }
    }
}

/// The plan the window keeps whole besides the active ones: the newest todo list whose run is
/// known, the later one on a tie.
fn latest_todo(projection: &Projection) -> Option<&str> {
    let ordinal = |plan: &Record| {
        let run = text(plan, "runId")?;
        projection
            .runs
            .iter()
            .find(|candidate| text(candidate, "id") == Some(run))?
            .get("ordinal")?
            .as_i64()
    };
    let mut latest: Option<(&Record, i64)> = None;
    for plan in &projection.plans {
        if text(plan, "kind") == Some("todo_list")
            && text(plan, "status") != Some("superseded")
            && let Some(ordinal) = ordinal(plan)
            && latest.is_none_or(|(_, best)| ordinal >= best)
        {
            latest = Some((plan, ordinal));
        }
    }
    latest.and_then(|(plan, _)| text(plan, "id"))
}

#[test]
fn invariant_a_window_keeps_the_newest_rows_with_the_records_they_need() {
    let mut draw = Draw::new(0x5EED_3403);
    for _ in 0..CASES {
        let projection = projection(&mut draw, &small);
        let sequence = draw.below(100) as i64;
        let bounded = build(projection.clone(), sequence);
        let input = &projection.visible_turn_items;
        let kept = &bounded.projection.visible_turn_items;

        // The newest rows, numbered from zero, with a cursor to the rest.
        assert_eq!(kept.is_empty(), input.is_empty());
        let first = input.len() - kept.len();
        for (position, (row, original)) in kept.iter().zip(&input[first..]).enumerate() {
            assert_eq!(row.position, position);
            assert_eq!(row.source_item_id, original.source_item_id);
            assert!(Arc::ptr_eq(&row.item, &original.item));
        }
        assert_eq!(bounded.has_more_history, first > 0);
        let cursor = bounded.history_cursor.as_deref().map(decode_cursor);
        assert_eq!(
            cursor.map(|cursor| cursor.map(|cursor| (cursor.sequence, cursor.source_item_id))),
            (first > 0).then(|| Ok((sequence, input[first].source_item_id.clone())))
        );

        // The window's own items, then the pending cards it does not show.
        let pending: HashSet<&str> = projection
            .runtime_requests
            .iter()
            .filter(|request| text(request, "status") == Some("pending"))
            .filter_map(|request| text(request, "id"))
            .collect();
        let shown: Vec<&str> = kept
            .iter()
            .filter(|row| row.source_thread_id == "t")
            .map(|row| row.source_item_id.as_str())
            .collect();
        let cards: Vec<&str> = projection
            .turn_items
            .iter()
            .filter(|item| match text(item, "type") {
                Some("run_interrupt_request") => true,
                Some("user_input_request" | "approval_request") => {
                    text(item, "requestId").is_some_and(|id| pending.contains(id))
                }
                _ => false,
            })
            .filter_map(|item| text(item, "id"))
            .filter(|id| !shown.contains(id))
            .collect();
        let items: Vec<&str> = bounded
            .projection
            .turn_items
            .iter()
            .filter_map(|item| text(item, "id"))
            .collect();
        assert_eq!(items, [shown, cards].concat(), "{projection:?}");

        // Plans and handoffs: open ones whole, the ones the items show cut to their card.
        let latest = latest_todo(&projection);
        let named = |kinds: &[&str], key: &str| -> HashSet<String> {
            bounded
                .projection
                .turn_items
                .iter()
                .filter(|item| text(item, "type").is_some_and(|kind| kinds.contains(&kind)))
                .filter_map(|item| text(item, key).map(str::to_owned))
                .collect()
        };
        let shown_plans = named(&["proposed_plan", "todo_list"], "planId");
        let mut plans = bounded.projection.plans.iter();
        for plan in &projection.plans {
            let id = text(plan, "id").unwrap_or_default();
            if text(plan, "status") == Some("active") || Some(id) == latest {
                assert_eq!(plans.next(), Some(plan));
            } else if shown_plans.contains(id) {
                let cut = plans.next().cloned().unwrap_or_default();
                assert_eq!(cut["detailInTurnItem"], json!(true));
                if text(plan, "kind") == Some("proposed_plan") {
                    assert_eq!(cut["markdown"], json!(""));
                    assert_eq!(cut["explanation"], plan["explanation"]);
                } else {
                    assert_eq!(cut["markdown"], plan["markdown"]);
                    assert!(is_undefined(&cut["explanation"]));
                }
                let order: Vec<&str> = PLAN_FIELDS
                    .iter()
                    .copied()
                    .filter(|key| cut.contains_key(*key))
                    .collect();
                assert_eq!(cut.keys().map(String::as_str).collect::<Vec<_>>(), order);
            }
        }
        assert_eq!(plans.next(), None);
        let shown_handoffs = named(&["handoff"], "contextHandoffId");
        let mut handoffs = bounded.projection.context_handoffs.iter();
        for handoff in &projection.context_handoffs {
            let id = text(handoff, "id").unwrap_or_default();
            if matches!(text(handoff, "status"), Some("pending" | "ready")) {
                assert_eq!(handoffs.next(), Some(handoff));
            } else if shown_handoffs.contains(id) {
                let cut = handoffs.next().cloned().unwrap_or_default();
                assert_eq!(cut["summaryText"], json!(""));
                assert_eq!(cut["detailInTurnItem"], json!(true));
                assert_eq!(cut.keys().next().map(String::as_str), Some("id"));
            }
        }
        assert_eq!(handoffs.next(), None);

        // Messages the items name, of the latest or a live run, and the ones always kept.
        let mut message_ids: HashSet<String> = bounded
            .projection
            .turn_items
            .iter()
            .filter_map(|item| item.get("messageId"))
            .map(|id| id.as_str().map_or_else(|| id.to_string(), str::to_owned))
            .collect();
        let latest_run = projection
            .runs
            .iter()
            .fold(None, |latest: Option<&Record>, run| {
                let ordinal = |run: &Record| run["ordinal"].as_f64().unwrap_or(0.0);
                match latest {
                    Some(latest) if ordinal(run) <= ordinal(latest) => Some(latest),
                    _ => Some(run),
                }
            });
        let mut runs: HashSet<&str> = HashSet::new();
        for run in &projection.runs {
            if Some(run) == latest_run
                || matches!(
                    text(run, "status"),
                    Some("preparing" | "starting" | "running" | "waiting" | "queued")
                )
            {
                runs.extend(text(run, "id"));
                message_ids.extend(text(run, "userMessageId").map(str::to_owned));
            }
        }
        let messages: Vec<&Record> = projection
            .messages
            .iter()
            .filter(|message| {
                text(message, "id").is_some_and(|id| message_ids.contains(id))
                    || text(message, "runId").is_some_and(|run| runs.contains(run))
                    || message.contains_key("delegatedCompletion")
                    || message.get("workflowScript") == Some(&json!(true))
            })
            .collect();
        assert_eq!(
            bounded.projection.messages.iter().collect::<Vec<_>>(),
            messages
        );

        assert_eq!(
            bounded.latest_local_turn_ordinal,
            projection
                .turn_items
                .iter()
                .filter_map(|item| item["ordinal"].as_i64())
                .max()
        );
        assert_eq!(bounded.projection.runs, projection.runs);
    }
}

#[test]
fn invariant_a_window_fits_its_budget_and_leaves_a_row_only_for_it() {
    let mut draw = Draw::new(0x5EED_3404);
    let size = |draw: &mut Draw| *draw.pick(&[10, 4_000, 150_000, 400_000]);
    for _ in 0..60 {
        let projection = projection(&mut draw, &size);
        let bounded = build(projection.clone(), 0);
        let cost = |row: &Projected| {
            let item = stringify(&Value::Object((*row.item).clone())).len() as i64;
            row_bytes(row) + if is_local(row, "t") { item } else { 0 }
        };
        let pending: HashSet<&str> = projection
            .runtime_requests
            .iter()
            .filter(|request| text(request, "status") == Some("pending"))
            .filter_map(|request| text(request, "id"))
            .collect();
        let reserve: i64 = projection
            .turn_items
            .iter()
            .filter(|item| match text(item, "type") {
                Some("run_interrupt_request") => true,
                Some("user_input_request" | "approval_request") => {
                    text(item, "requestId").is_some_and(|id| pending.contains(id))
                }
                _ => false,
            })
            .map(|item| stringify(&Value::Object((**item).clone())).len() as i64)
            .sum();
        // Control state, which cannot be paged: the projection without its items and messages,
        // with only the plans and handoffs a snapshot keeps whole.
        let latest = latest_todo(&projection);
        let control = Projection {
            plans: projection
                .plans
                .iter()
                .filter(|plan| {
                    text(plan, "status") == Some("active")
                        || (latest.is_some() && text(plan, "id") == latest)
                })
                .cloned()
                .collect(),
            context_handoffs: projection
                .context_handoffs
                .iter()
                .filter(|handoff| matches!(text(handoff, "status"), Some("pending" | "ready")))
                .cloned()
                .collect(),
            messages: Vec::new(),
            turn_items: Vec::new(),
            visible_turn_items: Vec::new(),
            ..projection.clone()
        };
        let control = stringify(&projection_value(control)).len() as i64;
        // The window keeps half the budget at least.
        let budget = (MAX_ENCODED_BYTES / 2 - reserve)
            .max(0)
            .max(MAX_ENCODED_BYTES - reserve - control - 1_024);
        let input = &projection.visible_turn_items;
        let kept = &bounded.projection.visible_turn_items;
        let first = input.len() - kept.len();
        assert!(
            kept.iter()
                .enumerate()
                .all(|(position, row)| row.position == position),
            "{kept:?}"
        );
        let spent: i64 = input[first..].iter().map(cost).sum();
        if kept.len() > 1 {
            assert!(spent <= budget, "{spent} {budget}");
        }
        if first > 0 {
            assert!(spent + cost(&input[first - 1]) > budget, "{spent} {budget}");
        }
    }
}
