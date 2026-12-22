//! A thread projection's invariants: which turn items a thread shows of its own and of its fork
//! source, the marker between them, the order of its messages, the pending cards a window
//! keeps, and the windows a fork and its source are read with.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};

use super::{CASES, Draw};
use crate::projection::{
    InheritedRuns, Projected, Projection, Record, Window, cohort, fork_marker, inherited_fork,
    inherited_visibility, is_deleted, local_visible, run_ordinal, sort_messages_with, string_field,
    through_run, visibility_item, with_inherited, with_pending_cards,
};

pub(super) const RUNS: &[&str] = &["r0", "r1", "r2", "r3"];
const RUN_STATUSES: &[&str] = &["completed", "running", "queued", "cancelled", "rolled_back"];
const ATTEMPT_STATUSES: &[&str] = &["completed", "superseded", "cancelled", "running"];
const NODES: &[&str] = &["n0", "n1"];
const KINDS: &[&str] = &[
    "user_message",
    "assistant_message",
    "run_interrupt_request",
    "run_interrupt_result",
    "fork",
];

fn record(value: Value) -> Record {
    match value {
        Value::Object(object) => object,
        _ => unreachable!("records are objects"),
    }
}

fn str_of<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// A thread's runs, each once with an ordinal, its attempts and its items, from small sets where
/// visibility branches.
pub(super) fn projection(draw: &mut Draw, thread: &str) -> Projection {
    let kept: Vec<(usize, &&str)> = RUNS
        .iter()
        .enumerate()
        .filter(|_| draw.below(5) > 0)
        .collect();
    let runs: Vec<Record> = kept
        .into_iter()
        .map(|(ordinal, id)| {
            let mut run = record(json!({
                "id": id,
                "ordinal": ordinal + 1,
                "status": draw.pick(RUN_STATUSES),
            }));
            match draw.below(3) {
                0 => {}
                1 => {
                    run.insert("startedAt".into(), Value::Null);
                }
                _ => {
                    run.insert("startedAt".into(), json!("2026-01-01T00:00:00.000Z"));
                }
            }
            run
        })
        .collect();
    let attempts = (0..draw.below(4))
        .map(|_| {
            record(json!({
                "runId": draw.pick(RUNS),
                "rootNodeId": draw.pick(NODES),
                "status": draw.pick(ATTEMPT_STATUSES),
            }))
        })
        .collect();
    let turn_items = (0..draw.below(8))
        .map(|index| {
            let mut item = record(json!({
                "id": format!("{thread}-i{index}"),
                "threadId": thread,
                "ordinal": index,
                "type": draw.pick(KINDS),
            }));
            if draw.below(4) > 0 {
                item.insert("runId".into(), json!(draw.pick(RUNS)));
            }
            if draw.below(3) > 0 {
                item.insert("nodeId".into(), json!(draw.pick(NODES)));
            }
            if draw.below(2) == 0 {
                item.insert(
                    "inputIntent".into(),
                    json!(draw.pick(&["queued_turn", "turn_start"])),
                );
            }
            Arc::new(item)
        })
        .collect();
    let mut thread_record =
        record(json!({ "id": thread, "createdAt": "2026-01-02T00:00:00.000Z" }));
    if draw.below(2) == 0 {
        thread_record.insert("historyOrigin".into(), json!("v1_import"));
    }
    Projection {
        thread: thread_record,
        runs,
        attempts,
        turn_items,
        ..Projection::default()
    }
}

/// Upstream's visibility, written from its rules: a rolled-back run shows nothing, a held run
/// (queued, or cancelled before it started) hides its queued turn, and a superseded attempt's
/// interrupt result hides unless its run asked for the interrupt. `status` names a run's
/// status as visibility reads it, `None` when it reads none.
fn shown(
    item: &Record,
    status: impl Fn(&str) -> Option<(String, bool)>,
    attempts: &[Record],
    items: &[Arc<Record>],
) -> bool {
    let run = str_of(item, "runId");
    let kind = str_of(item, "type").unwrap_or_default();
    let run_status = run.and_then(&status);
    if let Some((status, started)) = &run_status {
        if status == "rolled_back" {
            return false;
        }
        let held = status == "queued" || (status == "cancelled" && !started);
        if held && kind == "user_message" && str_of(item, "inputIntent") == Some("queued_turn") {
            return false;
        }
    }
    if kind == "run_interrupt_result"
        && let (Some(run), Some(node)) = (run, str_of(item, "nodeId"))
    {
        let superseded = attempts.iter().any(|attempt| {
            str_of(attempt, "runId") == Some(run)
                && str_of(attempt, "rootNodeId") == Some(node)
                && str_of(attempt, "status") == Some("superseded")
        });
        let asked = items.iter().any(|other| {
            str_of(other, "type") == Some("run_interrupt_request")
                && str_of(other, "runId") == Some(run)
        });
        return !superseded || asked;
    }
    true
}

fn local_status(runs: &[Record]) -> impl Fn(&str) -> Option<(String, bool)> + '_ {
    |id| {
        runs.iter()
            .find(|run| str_of(run, "id") == Some(id))
            .map(|run| {
                (
                    str_of(run, "status").unwrap_or_default().to_owned(),
                    run.get("startedAt").is_some_and(|at| !at.is_null()),
                )
            })
    }
}

/// A source run's status as a fork reads it: a rewound run with a cancelled attempt as
/// cancelled, any other rewound run as none.
fn inherited_status(source: &Projection) -> impl Fn(&str) -> Option<(String, bool)> + '_ {
    |id| {
        let (status, started) = local_status(&source.runs)(id)?;
        if status != "rolled_back" {
            return Some((status, started));
        }
        let cancelled = source.attempts.iter().any(|attempt| {
            str_of(attempt, "runId") == Some(id) && str_of(attempt, "status") == Some("cancelled")
        });
        cancelled.then(|| ("cancelled".to_owned(), started))
    }
}

fn ids(rows: &[Projected]) -> Vec<&str> {
    rows.iter().map(|row| row.source_item_id.as_str()).collect()
}

#[test]
fn invariant_a_thread_shows_its_visible_items_in_order_numbered_from_zero() {
    let mut draw = Draw::new(0x5EED_3001);
    for _ in 0..CASES {
        let projection = projection(&mut draw, "t");
        let rows = local_visible(&projection);
        let expected: Vec<&str> = projection
            .turn_items
            .iter()
            .filter(|item| {
                shown(
                    item,
                    local_status(&projection.runs),
                    &projection.attempts,
                    &projection.turn_items,
                )
            })
            .filter_map(|item| str_of(item, "id"))
            .collect();
        assert_eq!(ids(&rows), expected, "{projection:?}");
        for (position, row) in rows.iter().enumerate() {
            assert_eq!(row.position, position);
            assert_eq!(row.visibility, "local");
            assert_eq!(row.source_thread_id, "t");
        }
    }
}

#[test]
fn invariant_a_fork_inherits_a_rewound_run_unless_its_attempt_was_cancelled() {
    let mut draw = Draw::new(0x5EED_3002);
    for _ in 0..CASES {
        let source = projection(&mut draw, "s");
        let visibility = inherited_visibility(
            &source.runs,
            &source.attempts,
            source.turn_items.iter().map(|item| visibility_item(item)),
        );
        let status = inherited_status(&source);
        for item in &source.turn_items {
            assert_eq!(
                visibility.is_visible(visibility_item(item)),
                shown(item, &status, &source.attempts, &source.turn_items),
                "{item:?} of {source:?}"
            );
        }
    }
}

#[test]
fn invariant_a_fork_inherits_the_runs_it_names_through_its_own_and_imported_rows() {
    let mut draw = Draw::new(0x5EED_3003);
    for _ in 0..CASES {
        let source = projection(&mut draw, "s");
        let source_run = *draw.pick(RUNS);
        let members: Vec<&str> = RUNS
            .iter()
            .copied()
            .filter(|_| draw.below(2) == 0)
            .collect();
        let members_json = if draw.below(8) == 0 {
            "not json".to_owned()
        } else {
            json!(members).to_string()
        };
        let ordinal = run_ordinal(&source.runs, source_run);
        let found = source
            .runs
            .iter()
            .find(|run| str_of(run, "id") == Some(source_run));
        assert_eq!(ordinal, found.map(|run| run["ordinal"].as_i64().unwrap()));
        let Some(ordinal) = ordinal else {
            assert!(through_run(&source, source_run, &members_json).is_empty());
            continue;
        };
        let inherited = InheritedRuns::new(&source.runs, ordinal, &members_json);
        let imported = draw.below(2) == 0;
        assert_eq!(inherited.includes(None, imported), imported);
        for run in &source.runs {
            let id = str_of(run, "id").unwrap();
            let expected = members_json != "not json"
                && members.contains(&id)
                && run["ordinal"].as_i64().unwrap() <= ordinal;
            assert_eq!(inherited.includes(Some(id), imported), expected, "{id}");
        }
        assert!(!inherited.includes(Some("unknown"), imported));
    }
}

#[test]
fn invariant_a_fork_shows_its_sources_ancestry_then_its_inherited_items_all_inherited() {
    let mut draw = Draw::new(0x5EED_3004);
    for _ in 0..CASES {
        let mut source = projection(&mut draw, "s");
        let ancestry = projection(&mut draw, "a");
        // The source's visible rows: some inherited from its own source, a marker, its own.
        let mut visible: Vec<Projected> = local_visible(&ancestry);
        visible.push(Projected {
            position: 0,
            visibility: "synthetic",
            source_thread_id: "a".into(),
            source_item_id: "turn-item:fork:s".into(),
            item: Arc::new(fork_marker(&source.thread, "a", "r0")),
        });
        visible.extend(local_visible(&source));
        source.visible_turn_items = visible;
        let source_run = *draw.pick(RUNS);
        let members = json!(
            RUNS.iter()
                .filter(|_| draw.below(2) == 0)
                .collect::<Vec<_>>()
        );
        let rows = through_run(&source, source_run, &members.to_string());
        let Some(ordinal) = run_ordinal(&source.runs, source_run) else {
            assert!(rows.is_empty());
            continue;
        };
        assert!(rows.iter().all(|row| row.visibility == "inherited"));
        let ancestry_rows: Vec<&str> = source
            .visible_turn_items
            .iter()
            .filter(|row| {
                str_of(&row.item, "threadId") != Some("s")
                    || str_of(&row.item, "type") == Some("fork")
            })
            .map(|row| row.source_item_id.as_str())
            .collect();
        let imported = str_of(&source.thread, "historyOrigin") == Some("v1_import");
        let status = inherited_status(&source);
        let own: Vec<&str> = source
            .turn_items
            .iter()
            .filter(|item| {
                shown(item, &status, &source.attempts, &source.turn_items)
                    && match str_of(item, "runId") {
                        None => imported,
                        Some(run) => {
                            members.as_array().unwrap().contains(&json!(run))
                                && run_ordinal(&source.runs, run).is_some_and(|at| at <= ordinal)
                        }
                    }
            })
            .filter_map(|item| str_of(item, "id"))
            .collect();
        assert_eq!(ids(&rows), [ancestry_rows, own].concat());
    }
}

#[test]
fn invariant_only_a_run_fork_that_is_no_side_chat_inherits_history() {
    let mut draw = Draw::new(0x5EED_3005);
    for _ in 0..CASES {
        let kind = *draw.pick(&["run", "thread", ""]);
        let side_chat = draw
            .pick(&[None, Some(json!(true)), Some(json!(false)), Some(json!(1))])
            .clone();
        let thread_id = draw.pick(&[json!("s"), json!(3), Value::Null]).clone();
        let run_id = draw.pick(&[json!("r1"), json!(false)]).clone();
        let mut thread = record(json!({ "id": "t" }));
        if draw.below(6) > 0 {
            thread.insert(
                "forkedFrom".into(),
                json!({ "type": kind, "threadId": thread_id, "runId": run_id }),
            );
        }
        if let Some(side_chat) = side_chat.clone() {
            thread.insert("lineage".into(), json!({ "sideChat": side_chat }));
        }
        let expected = (thread.contains_key("forkedFrom")
            && kind == "run"
            && side_chat.as_ref() != Some(&json!(true))
            && thread_id.is_string()
            && run_id.is_string())
        .then(|| ("s".to_owned(), "r1".to_owned()));
        assert_eq!(inherited_fork(&thread), expected, "{thread:?}");
    }
}

#[test]
fn invariant_a_forks_rows_are_its_inheritance_a_marker_then_its_own_numbered_from_the_offset() {
    let mut draw = Draw::new(0x5EED_3006);
    for _ in 0..CASES {
        let fork = projection(&mut draw, "f");
        let source = projection(&mut draw, "s");
        let inherited: Vec<Projected> = local_visible(&source)
            .into_iter()
            .map(|row| Projected {
                visibility: "inherited",
                ..row
            })
            .collect();
        let offset = draw.below(40);
        let source_run = *draw.pick(RUNS);
        let rows = with_inherited(&fork, "s", source_run, inherited.clone(), offset);
        let own = local_visible(&fork);
        assert_eq!(rows.len(), inherited.len() + 1 + own.len());
        assert_eq!(ids(&rows[..inherited.len()]), ids(&inherited));
        let marker = &rows[inherited.len()];
        assert_eq!(marker.visibility, "synthetic");
        assert_eq!(marker.source_thread_id, "s");
        assert_eq!(marker.source_item_id, "turn-item:fork:f");
        assert_eq!(*marker.item, fork_marker(&fork.thread, "s", source_run));
        assert_eq!(ids(&rows[inherited.len() + 1..]), ids(&own));
        for (index, row) in rows.iter().enumerate() {
            assert_eq!(row.position, index + offset);
        }
    }
}

#[test]
fn invariant_a_fork_marker_names_the_fork_and_the_run_it_came_from() {
    let mut draw = Draw::new(0x5EED_3007);
    for _ in 0..CASES {
        let id = *draw.pick(&["f", "fork-2", ""]);
        let created = draw
            .pick(&[json!("2026-01-02T00:00:00.000Z"), Value::Null])
            .clone();
        let mut thread = record(json!({ "id": id }));
        if !created.is_null() {
            thread.insert("createdAt".into(), created.clone());
        }
        let run = *draw.pick(RUNS);
        let marker = fork_marker(&thread, "s", run);
        assert_eq!(marker["id"], json!(format!("turn-item:fork:{id}")));
        assert_eq!(marker["threadId"], json!(id));
        assert_eq!(marker["targetThreadId"], json!(id));
        assert_eq!(marker["type"], json!("fork"));
        assert_eq!(marker["status"], json!("completed"));
        assert_eq!(marker["ordinal"], json!(0));
        assert_eq!(marker["runId"], Value::Null);
        assert_eq!(marker["completedAt"], created);
        assert_eq!(marker["updatedAt"], created);
        assert_eq!(
            marker["source"],
            json!({ "type": "run", "threadId": "s", "runId": run })
        );
    }
}

#[test]
fn invariant_messages_go_by_their_first_item_then_time_then_id_keeping_every_message() {
    let mut draw = Draw::new(0x5EED_3008);
    const TIMES: &[&str] = &[
        "2026-01-01T00:00:00.000Z",
        "2026-01-01T00:00:00.001Z",
        "2026-01-01T09:00:00+09:00",
        "later",
    ];
    for _ in 0..CASES {
        let messages: Vec<Record> = (0..draw.below(6))
            .map(|index| {
                let mut message = record(json!({ "id": format!("m{}", draw.below(4)) }));
                if draw.below(4) > 0 {
                    message.insert("createdAt".into(), json!(draw.pick(TIMES)));
                }
                message.insert("index".into(), json!(index));
                message
            })
            .collect();
        let items: Vec<Arc<Record>> = (0..draw.below(6))
            .map(|_| {
                Arc::new(record(json!({
                    "type": draw.pick(&["user_message", "assistant_message", "reasoning"]),
                    "messageId": format!("m{}", draw.below(4)),
                    "ordinal": draw.below(10),
                })))
            })
            .collect();
        let first: HashMap<String, i64> = (0..draw.below(3))
            .map(|_| (format!("m{}", draw.below(4)), draw.below(10) as i64))
            .collect();
        let sorted = sort_messages_with(messages.clone(), &items, first.clone());
        let mut kept: Vec<i64> = sorted
            .iter()
            .map(|m| m["index"].as_i64().unwrap())
            .collect();
        kept.sort_unstable();
        assert_eq!(kept, (0..messages.len() as i64).collect::<Vec<_>>());
        let ordinal = |id: &str| {
            let from_items = items
                .iter()
                .filter(|item| {
                    matches!(
                        str_of(item, "type"),
                        Some("user_message" | "assistant_message")
                    ) && str_of(item, "messageId") == Some(id)
                })
                .filter_map(|item| item["ordinal"].as_i64());
            first
                .get(id)
                .copied()
                .into_iter()
                .chain(from_items)
                .min()
                .unwrap_or(9_007_199_254_740_991)
        };
        let millis = |message: &Record| {
            str_of(message, "createdAt")
                .and_then(|at| at.parse::<jiff::Timestamp>().ok())
                .map_or(0, |at| at.as_millisecond())
        };
        let key = |message: &Record| {
            let id = str_of(message, "id").unwrap();
            (ordinal(id), millis(message), id.to_owned())
        };
        for pair in sorted.windows(2) {
            let (left, right) = (key(&pair[0]), key(&pair[1]));
            assert!(left <= right, "{sorted:?}");
            if left == right {
                assert!(
                    pair[0]["index"].as_i64() < pair[1]["index"].as_i64(),
                    "stable"
                );
            }
        }
    }
}

#[test]
fn invariant_a_window_keeps_each_pending_card_once_in_ordinal_order() {
    let mut draw = Draw::new(0x5EED_3009);
    for _ in 0..CASES {
        let item = |draw: &mut Draw, prefix: &str| {
            let mut item = record(json!({ "ordinal": draw.below(6) }));
            if draw.below(6) > 0 {
                item.insert("id".into(), json!(format!("{prefix}{}", draw.below(5))));
            }
            item
        };
        let items: Vec<Arc<Record>> = (0..draw.below(5))
            .map(|_| Arc::new(item(&mut draw, "i")))
            .collect();
        let cards: Vec<Record> = (0..draw.below(4)).map(|_| item(&mut draw, "i")).collect();
        let mut kept = items.clone();
        with_pending_cards(&mut kept, cards.clone());
        let new: Vec<&Record> = cards
            .iter()
            .filter(|card| {
                str_of(card, "id")
                    .is_none_or(|id| !items.iter().any(|item| str_of(item, "id") == Some(id)))
            })
            .collect();
        if new.is_empty() {
            assert_eq!(kept, items, "no card leaves the items as read");
            continue;
        }
        assert_eq!(kept.len(), items.len() + new.len());
        let key = |item: &Record| {
            (
                item["ordinal"].as_i64().unwrap(),
                str_of(item, "id").map(str::to_owned),
            )
        };
        assert!(
            kept.windows(2).all(|pair| key(&pair[0]) <= key(&pair[1])),
            "{kept:?}"
        );
        for card in new {
            assert!(kept.iter().any(|item| **item == *card));
        }
    }
}

#[test]
fn invariant_a_thread_is_deleted_only_with_a_deletion_time() {
    for (deleted, expected) in [
        (None, false),
        (Some(Value::Null), false),
        (Some(json!("2026-01-01T00:00:00.000Z")), true),
        (Some(json!(false)), true),
    ] {
        let mut projection = Projection::default();
        if let Some(deleted) = deleted {
            projection.thread.insert("deletedAt".into(), deleted);
        }
        assert_eq!(is_deleted(&projection), expected);
    }
}

fn window(draw: &mut Draw) -> Window {
    Window {
        row_limit: draw.below(6) as i64,
        user_turn_limit: draw.below(6) as i64,
        anchor: draw.pick(&[None, Some("i3")]).map(str::to_owned),
        required_run: draw.pick(&[None, Some("r1")]).map(str::to_owned),
        fork_runs: draw.pick(&["[]", r#"["r0"]"#]).to_string(),
        suppress_local: draw.below(2) == 0,
    }
}

#[test]
fn invariant_a_suppressed_window_reads_no_rows_of_its_own_and_counts_none() {
    let mut draw = Draw::new(0x5EED_300A);
    for _ in 0..CASES {
        let window = window(&mut draw);
        let local = window.local();
        let counted = window.counted();
        if window.suppress_local {
            assert_eq!(local.row_limit, 0);
            assert_eq!(local.anchor, None);
            assert_eq!(counted.row_limit, 0);
            assert_eq!(counted.anchor, window.anchor, "counting keeps the anchor");
            assert_eq!(
                Window {
                    row_limit: window.row_limit,
                    anchor: window.anchor.clone(),
                    ..local
                },
                window
            );
        } else {
            assert_eq!(local, window);
            assert_eq!(counted, window);
        }
        assert_eq!(
            Window {
                row_limit: window.row_limit,
                ..counted
            },
            window
        );
    }
}

#[test]
fn invariant_a_source_window_keeps_the_limits_and_reads_through_the_forked_run() {
    let mut draw = Draw::new(0x5EED_300B);
    for _ in 0..CASES {
        let window = window(&mut draw);
        let anchor = draw.pick(&[None, Some("s-i2")]).map(str::to_owned);
        let run = *draw.pick(RUNS);
        let runs = *draw.pick(&["[]", r#"["r0","r1"]"#]);
        let source = window.source(anchor.clone(), run, runs);
        assert_eq!(
            source,
            Window {
                row_limit: window.row_limit,
                user_turn_limit: window.user_turn_limit,
                suppress_local: anchor.is_none(),
                anchor,
                required_run: Some(run.to_owned()),
                fork_runs: runs.to_owned(),
            }
        );
    }
}

/// An item that starts a user turn or nearly does: another author, intent or type.
fn maybe_user_turn(draw: &mut Draw, index: usize) -> (Arc<Record>, bool) {
    let kind = *draw.pick(&[
        "user_message",
        "user_message",
        "user_message",
        "notification",
    ]);
    let intent = *draw.pick(&["turn_start", "queued_turn", "turn_start", "steer"]);
    let author = *draw.pick(&["user", "user", "user", "agent"]);
    let turn = kind == "user_message" && intent != "steer" && author == "user";
    let item = record(json!({
        "id": format!("i{index}"),
        "type": kind,
        "inputIntent": intent,
        "createdBy": author,
    }));
    (Arc::new(item), turn)
}

#[test]
fn invariant_a_window_is_filled_only_by_enough_rows_or_turns() {
    let mut draw = Draw::new(0x5EED_300C);
    for _ in 0..CASES {
        let mut window = window(&mut draw);
        window.user_turn_limit = draw.below(16) as i64;
        let drawn: Vec<(Arc<Record>, bool)> = (0..draw.below(30))
            .map(|index| maybe_user_turn(&mut draw, index))
            .collect();
        let items: Vec<Arc<Record>> = drawn.iter().map(|(item, _)| item.clone()).collect();
        let turns = drawn.iter().filter(|(_, turn)| *turn).count();
        assert_eq!(
            window.filled_without_turns(&items),
            window.row_limit > 0 && items.len() as i64 >= window.row_limit && turns == 0,
            "{window:?} {items:?}"
        );
        let rows: Vec<Projected> = items
            .iter()
            .enumerate()
            .map(|(position, item)| Projected {
                position,
                visibility: "local",
                source_thread_id: "t".to_owned(),
                source_item_id: format!("i{position}"),
                item: item.clone(),
            })
            .collect();
        // A page's user turns are the least a window counts.
        assert_eq!(
            window.turns_filled(&rows),
            turns >= 10 && turns as i64 >= window.user_turn_limit,
            "{window:?} {items:?}"
        );
    }
}

#[test]
fn invariant_a_cohort_names_each_items_field_as_text_in_order() {
    let mut draw = Draw::new(0x5EED_300D);
    let values = [
        json!(null),
        json!("r1"),
        json!(""),
        json!(true),
        json!(7),
        json!(1.5),
        json!(["a", 1]),
        json!({ "b": 2 }),
    ];
    for _ in 0..CASES {
        let items: Vec<Arc<Record>> = (0..draw.below(6))
            .map(|_| {
                let mut item = Record::new();
                if draw.below(4) > 0 {
                    item.insert("runId".into(), draw.pick(&values).clone());
                }
                Arc::new(item)
            })
            .collect();
        // Text as it is, other values as their JSON, null as nothing.
        let expected: Vec<String> = items
            .iter()
            .filter_map(|item| match item.get("runId")? {
                Value::Null => None,
                Value::String(text) => Some(text.clone()),
                other => Some(other.to_string()),
            })
            .collect();
        for (item, text) in items
            .iter()
            .filter(|item| item.get("runId").is_some_and(|value| !value.is_null()))
            .zip(&expected)
        {
            assert_eq!(string_field(item, "runId").as_ref(), Some(text));
        }
        assert_eq!(
            cohort(&items, "runId"),
            json!(expected).to_string(),
            "{items:?}"
        );
        assert_eq!(string_field(&Record::new(), "runId"), None);
    }
}
