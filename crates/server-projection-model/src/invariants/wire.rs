//! What the wire leaves out of a thread's records: a command's output, a file change's diff
//! unless it failed, checkpoint files past the cap with their totals, a handoff's body, and the
//! decoding defaults a replayed event is filled with.

use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::bounded::project_for_wire;
use crate::projection::{Projected, Projection, Record};
use crate::tool_output::command_indicates_failure;
use crate::turn_item::truncate;
use crate::wire::{
    MAX_DETAIL_STRING_BYTES, MAX_WIRE_CHECKPOINT_FILES, TURN_ITEM_BASE, decode_defaults,
    project_context_handoff, project_event_payload, project_turn_item,
};

fn record(value: Value) -> Record {
    match value {
        Value::Object(object) => object,
        _ => unreachable!("records are objects"),
    }
}

/// A stored command item: its output blank, plain or failing, with or without an exit code.
fn command(draw: &mut Draw) -> Record {
    let mut item = record(json!({ "id": "i", "threadId": "t", "type": "command_execution" }));
    if draw.below(2) == 0 {
        item.insert("status".into(), "completed".into());
    }
    let output = draw.pick(&[
        None,
        Some(""),
        Some("  \n"),
        Some("done"),
        Some("bash: foo: command not found\nexit 127"),
        Some("Process exited with exit code 2"),
    ]);
    if let Some(output) = output {
        item.insert("output".into(), (*output).into());
    }
    let code = draw
        .pick(&[None, Some(json!(0)), Some(json!(1)), Some(Value::Null)])
        .clone();
    if let Some(code) = code {
        item.insert("exitCode".into(), code);
    }
    if draw.below(4) == 0 {
        item.insert(
            "outputIndicatesFailure".into(),
            Value::Bool(draw.below(2) == 0),
        );
    }
    item.insert("input".into(), "ls".into());
    item
}

#[test]
fn invariant_the_wire_sends_a_command_without_its_output() {
    let mut draw = Draw::new(0x5EED_3301);
    for _ in 0..CASES {
        let item = command(&mut draw);
        let failed = command_indicates_failure(&item);
        let blank = item
            .get("output")
            .and_then(Value::as_str)
            .is_none_or(|output| output.trim().is_empty());
        let sent = project_turn_item(item.clone());
        assert!(!sent.contains_key("output"), "{item:?}");
        assert_eq!(
            sent.get("outputOmitted") == Some(&Value::Bool(true)),
            !blank,
            "{item:?}"
        );
        if failed {
            assert_eq!(sent["outputIndicatesFailure"], json!(true), "{item:?}");
        } else {
            assert_eq!(
                sent.get("outputIndicatesFailure"),
                item.get("outputIndicatesFailure"),
                "{item:?}"
            );
        }
        let base: Vec<&str> = sent
            .keys()
            .map(String::as_str)
            .filter(|key| TURN_ITEM_BASE.contains(key))
            .collect();
        let expected: Vec<&str> = TURN_ITEM_BASE
            .iter()
            .copied()
            .filter(|key| sent.contains_key(*key))
            .collect();
        assert_eq!(base, expected, "the base fields lead in the schema's order");
        assert_eq!(
            sent.keys()
                .take(base.len())
                .map(String::as_str)
                .collect::<Vec<_>>(),
            base,
            "{sent:?}"
        );
    }
}

#[test]
fn invariant_an_exit_code_decides_whether_a_command_failed() {
    let mut draw = Draw::new(0x5EED_3302);
    for _ in 0..CASES {
        let mut item = command(&mut draw);
        let code = draw
            .pick(&[json!(0), json!(1), json!(-1), json!(0.0), Value::Null])
            .clone();
        item.insert("exitCode".into(), code.clone());
        assert_eq!(
            command_indicates_failure(&item),
            code.as_f64() != Some(0.0),
            "{item:?}"
        );
    }
}

#[test]
fn invariant_a_file_change_keeps_its_diff_only_when_it_failed() {
    let mut draw = Draw::new(0x5EED_3303);
    for _ in 0..CASES {
        let status = *draw.pick(&["completed", "failed", "running"]);
        let diff = match draw.below(4) {
            0 => " ".to_owned(),
            1 => "-a\n+b".to_owned(),
            2 => "é".repeat(MAX_DETAIL_STRING_BYTES / 2 + draw.below(64)),
            _ => String::new(),
        };
        let item = record(json!({
            "id": "i",
            "threadId": "t",
            "status": status,
            "type": "file_change",
            "diffStr": diff,
            "oldStr": "a",
            "newStr": "b",
        }));
        let sent = project_turn_item(item);
        assert!(!sent.contains_key("oldStr") && !sent.contains_key("newStr"));
        let kept = status == "failed" && !diff.trim().is_empty();
        match sent.get("diffStr").and_then(Value::as_str) {
            Some(sent) => {
                assert!(kept, "{status} {diff:?}");
                assert!(sent.len() <= MAX_DETAIL_STRING_BYTES);
                assert_eq!(sent, truncate(&diff, MAX_DETAIL_STRING_BYTES));
            }
            None => assert!(!kept, "{status} {diff:?}"),
        }
    }
}

/// A checkpoint's files, each with its own additions and deletions.
fn files(draw: &mut Draw) -> Vec<Value> {
    let cap = MAX_WIRE_CHECKPOINT_FILES;
    let count = match draw.below(4) {
        0 => cap,
        1 => cap + 1,
        _ => draw.below(cap * 2),
    };
    (0..count)
        .map(|index| {
            json!({
                "path": format!("f{index}"),
                "additions": draw.below(50),
                "deletions": draw.below(50),
            })
        })
        .collect()
}

fn sum(files: &[Value], key: &str) -> i64 {
    files
        .iter()
        .map(|file| file[key].as_i64().unwrap_or(0))
        .sum()
}

#[test]
fn invariant_a_checkpoint_sends_at_most_its_cap_of_files_with_the_totals() {
    let mut draw = Draw::new(0x5EED_3304);
    for _ in 0..CASES / 10 {
        let files = files(&mut draw);
        let totalled = draw.below(5) == 0;
        let mut checkpoint = record(json!({ "id": "c", "threadId": "t", "files": files }));
        if totalled {
            checkpoint.insert("filesTotal".into(), json!({ "count": 1 }));
        }
        let as_item = {
            let mut item = checkpoint.clone();
            item.insert("type".into(), "checkpoint".into());
            item
        };
        let event = project_event_payload("checkpoint.captured", Value::Object(checkpoint.clone()));
        let item = Value::Object(project_turn_item(as_item));
        for sent in [&event, &item] {
            let kept = sent["files"].as_array().map_or(0, Vec::len);
            if totalled || files.len() <= MAX_WIRE_CHECKPOINT_FILES {
                assert_eq!(kept, files.len());
                assert_eq!(sent.get("filesTotal"), checkpoint.get("filesTotal"));
            } else {
                assert_eq!(
                    sent["files"].as_array(),
                    Some(&files[..MAX_WIRE_CHECKPOINT_FILES].to_vec())
                );
                assert_eq!(
                    sent["filesTotal"],
                    json!({
                        "count": files.len(),
                        "additions": sum(&files, "additions"),
                        "deletions": sum(&files, "deletions"),
                    })
                );
            }
        }
    }
}

#[test]
fn invariant_a_handoff_goes_out_without_its_body() {
    let mut draw = Draw::new(0x5EED_3305);
    let keys = ["id", "summaryText", "history", "delivery", "status"];
    for _ in 0..CASES {
        let mut handoff = Map::new();
        for key in keys {
            if draw.below(2) == 0 {
                handoff.insert(key.to_owned(), json!(format!("{key}-{}", draw.below(9))));
            }
        }
        let sent = project_context_handoff(handoff.clone());
        assert!(!sent.contains_key("history") && !sent.contains_key("delivery"));
        assert_eq!(sent["summaryText"], json!(""));
        for key in ["id", "status"] {
            assert_eq!(sent.get(key), handoff.get(key), "{handoff:?}");
        }
        let event = project_event_payload("context-handoff.updated", Value::Object(handoff));
        assert_eq!(event, Value::Object(sent));
        let item = project_turn_item(record(json!({ "type": "handoff", "summary": "body" })));
        assert!(!item.contains_key("summary"));
    }
}

#[test]
fn invariant_a_failed_error_item_always_carries_a_failure() {
    let mut draw = Draw::new(0x5EED_3306);
    for _ in 0..CASES {
        let failure = draw
            .pick(&[None, Some(Value::Null), Some(json!({ "kind": "x" }))])
            .clone();
        let status = *draw.pick(&["failed", "completed"]);
        let mut item = record(json!({ "type": "error", "status": status }));
        if let Some(failure) = failure {
            item.insert("failure".into(), failure);
        }
        let sent = project_turn_item(item.clone());
        if status == "failed" {
            assert!(
                sent.get("failure")
                    .is_some_and(|failure| !failure.is_null())
            );
            if let Some(failure @ Value::Object(_)) = item.get("failure") {
                assert_eq!(&sent["failure"], failure);
            }
        } else {
            assert_eq!(sent, item);
        }
    }
}

#[test]
fn invariant_decoding_defaults_fill_only_what_an_event_lacks() {
    let mut draw = Draw::new(0x5EED_3307);
    let kinds = [
        "thread.created",
        "thread.settled",
        "thread.visit-recorded",
        "provider-thread.updated",
        "provider-session.attached",
        "run.created",
    ];
    let keys = [
        "archivedAt",
        "settledOverride",
        "settledAt",
        "lastVisitedAt",
        "forkedFrom",
        "goal",
        "capabilities",
        "extensionStatuses",
    ];
    for _ in 0..CASES {
        let kind = *draw.pick(&kinds);
        let mut payload = Map::new();
        for key in keys {
            if draw.below(2) == 0 {
                payload.insert(key.to_owned(), json!({ "set": draw.below(9) }));
            }
        }
        let filled = decode_defaults(kind, Value::Object(payload.clone()));
        let filled_map = filled.as_object().cloned().unwrap_or_default();
        for (key, value) in &payload {
            if key != "capabilities" {
                assert_eq!(filled_map.get(key), Some(value), "{kind} {payload:?}");
            }
        }
        assert!(payload.keys().all(|key| filled_map.contains_key(key)));
        assert_eq!(decode_defaults(kind, filled.clone()), filled, "{kind}");
        if matches!(kind, "thread.visit-recorded" | "run.created") {
            assert_eq!(filled, Value::Object(payload));
        }
    }
}

#[test]
fn invariant_an_item_shared_by_the_timeline_and_its_visible_rows_is_projected_once() {
    let mut draw = Draw::new(0x5EED_3308);
    for _ in 0..CASES / 4 {
        let mut items: Vec<Arc<Record>> = Vec::new();
        let mut visible: Vec<Projected> = Vec::new();
        for index in 0..draw.below(6) {
            let mut item = command(&mut draw);
            item.insert("id".into(), format!("i{index}").into());
            let item = Arc::new(item);
            if draw.below(2) == 0 {
                visible.push(Projected {
                    position: visible.len(),
                    visibility: "visible",
                    source_thread_id: "t".into(),
                    source_item_id: format!("i{index}"),
                    item: item.clone(),
                });
            }
            items.push(item);
        }
        let projection = Projection {
            turn_items: items,
            visible_turn_items: visible,
            ..Projection::default()
        };
        let sent = project_for_wire(projection);
        for row in &sent.visible_turn_items {
            let shared = sent
                .turn_items
                .iter()
                .find(|item| item["id"] == row.item["id"]);
            assert!(shared.is_some_and(|item| Arc::ptr_eq(item, &row.item)));
        }
        assert!(
            sent.turn_items
                .iter()
                .all(|item| !item.contains_key("output"))
        );
    }
}
