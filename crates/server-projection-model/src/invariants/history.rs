//! The history route's invariants: the page ends at a visible row's place, its rows carry the
//! stop requests first and are numbered from zero, it names only its own subagents, and its
//! answer takes the bounded page's cursor when that page leaves rows out.

use std::sync::Arc;

use serde_json::{Value, json};

use super::{CASES, Draw};
use crate::history::{holds_interrupt_results, page_end, page_rows, page_value, subagent_ids};
use crate::js::{is_undefined, undefined};
use crate::paging::{Cursor, CursorRow, HistoryRow, Page, find_cursor_end};
use crate::projection::{Projected, Record};

const KINDS: &[&str] = &[
    "assistant_message",
    "subagent",
    "run_interrupt_request",
    "run_interrupt_result",
];

fn row(draw: &mut Draw, index: usize) -> Projected {
    let kind = *draw.pick(KINDS);
    let mut item = Record::new();
    item.insert("type".into(), json!(kind));
    match draw.below(3) {
        0 => {}
        1 => {
            item.insert("subagentId".into(), json!(format!("a{index}")));
        }
        _ => {
            item.insert("subagentId".into(), json!(index));
        }
    }
    if draw.below(4) == 0 {
        item.insert("note".into(), undefined());
    }
    Projected {
        position: index,
        visibility: draw.pick(&["local", "inherited", "synthetic"]),
        source_thread_id: (*draw.pick(&["t", "s"])).to_owned(),
        source_item_id: format!("i{index}"),
        item: Arc::new(item),
    }
}

/// A visible row whose place may skip numbers, as rows folded away leave it.
struct Placed(Projected);

impl HistoryRow for Placed {
    type Item = Record;

    fn position(&self) -> usize {
        self.0.position
    }

    fn source_thread_id(&self) -> &str {
        &self.0.source_thread_id
    }

    fn source_item_id(&self) -> &str {
        &self.0.source_item_id
    }

    fn item(&self) -> &Record {
        &self.0.item
    }
}

impl CursorRow for Placed {
    fn ordinal_or_position(&self) -> i64 {
        self.0.position as i64
    }
}

#[test]
fn invariant_the_page_ends_at_the_place_of_the_row_the_cursor_reaches() {
    let mut draw = Draw::new(0x5EED_3501);
    for _ in 0..CASES {
        let mut place = 0;
        let rows: Vec<Placed> = (0..draw.below(8))
            .map(|index| {
                place += 1 + draw.below(3);
                let mut row = row(&mut draw, index);
                row.position = place;
                Placed(row)
            })
            .collect();
        let cursor = Cursor {
            sequence: 0,
            source_thread_id: (*draw.pick(&["t", "s"])).to_owned(),
            source_item_id: format!("i{}", draw.below(10)),
            position: draw.below(place + 3) as i64,
            inclusive: draw.below(2) == 0,
        };
        let reached = find_cursor_end(&rows, &cursor);
        let end = page_end(&rows, &cursor);
        match rows.get(reached) {
            Some(row) => assert_eq!(end, row.0.position, "{cursor:?}"),
            None => assert_eq!(end, rows.len(), "{cursor:?}"),
        }
        // Numbered from zero, a place is the row's index.
        let numbered: Vec<Placed> = rows
            .into_iter()
            .enumerate()
            .map(|(position, Placed(row))| Placed(Projected { position, ..row }))
            .collect();
        assert_eq!(
            page_end(&numbered, &cursor),
            find_cursor_end(&numbered, &cursor)
        );
    }
}

#[test]
fn invariant_the_page_puts_its_stop_requests_first_numbered_from_zero() {
    let mut draw = Draw::new(0x5EED_3502);
    for _ in 0..CASES {
        let requests: Vec<Projected> = (0..draw.below(3))
            .map(|index| row(&mut draw, index))
            .collect();
        let page: Vec<Projected> = (0..draw.below(6))
            .map(|index| row(&mut draw, 10 + index))
            .collect();
        let page_refs: Vec<&Projected> = page.iter().collect();
        assert_eq!(
            holds_interrupt_results(&page_refs),
            page.iter()
                .any(|row| row.item["type"] == json!("run_interrupt_result"))
        );
        let rows = page_rows(requests.clone(), page_refs);
        let expected: Vec<&Projected> = requests.iter().chain(&page).collect();
        assert_eq!(rows.len(), expected.len());
        for (position, (row, original)) in rows.iter().zip(expected).enumerate() {
            assert_eq!(row.position, position);
            assert_eq!(row.source_item_id, original.source_item_id);
            assert_eq!(row.source_thread_id, original.source_thread_id);
            assert_eq!(row.visibility, original.visibility);
            assert!(Arc::ptr_eq(&row.item, &original.item));
        }
    }
}

#[test]
fn invariant_the_page_names_only_its_threads_own_subagents() {
    let mut draw = Draw::new(0x5EED_3503);
    for _ in 0..CASES {
        let rows: Vec<Projected> = (0..draw.below(8))
            .map(|index| row(&mut draw, index))
            .collect();
        let expected: Vec<&str> = rows
            .iter()
            .filter(|row| row.source_thread_id == "t" && row.item["type"] == json!("subagent"))
            .filter_map(|row| row.item.get("subagentId")?.as_str())
            .collect();
        assert_eq!(subagent_ids(&rows, "t"), expected);
    }
}

fn drawn_page(draw: &mut Draw) -> Page {
    let more = draw.below(2) == 0;
    Page {
        rows: Vec::new(),
        next_cursor: draw
            .pick(&[None, Some("c0"), Some("c1")])
            .map(str::to_owned),
        has_more_history: more,
    }
}

#[test]
fn invariant_the_answer_takes_the_bounded_cursor_when_it_leaves_rows_out() {
    let mut draw = Draw::new(0x5EED_3504);
    for _ in 0..CASES {
        let rows: Vec<Projected> = (0..draw.below(5))
            .map(|index| row(&mut draw, index))
            .collect();
        let older = drawn_page(&mut draw);
        let bounded = drawn_page(&mut draw);
        let subagents: Vec<Value> = (0..draw.below(3))
            .map(|index| json!({ "id": format!("a{index}"), "note": undefined() }))
            .collect();
        let sequence = draw.below(100) as i64;
        let answer = page_value(
            sequence,
            &rows,
            older.clone(),
            bounded.clone(),
            subagents.clone(),
        );
        let object = answer.as_object().cloned().unwrap_or_default();
        let mut keys = vec!["snapshotSequence", "items", "nextCursor", "hasMoreHistory"];
        if !subagents.is_empty() {
            keys.push("subagents");
            assert_eq!(
                object["subagents"].as_array().map(Vec::len),
                Some(subagents.len())
            );
        }
        assert_eq!(object.keys().map(String::as_str).collect::<Vec<_>>(), keys);
        assert_eq!(object["snapshotSequence"], json!(sequence));
        let cursor = if bounded.has_more_history {
            bounded.next_cursor
        } else {
            older.next_cursor
        };
        assert_eq!(object["nextCursor"], json!(cursor));
        assert_eq!(
            object["hasMoreHistory"],
            json!(older.has_more_history || bounded.has_more_history)
        );
        let items = object["items"].as_array().cloned().unwrap_or_default();
        assert_eq!(items.len(), rows.len());
        for (item, row) in items.iter().zip(&rows) {
            assert_eq!(
                item.as_object()
                    .map(|item| item.keys().cloned().collect::<Vec<_>>()),
                Some(
                    [
                        "position",
                        "visibility",
                        "sourceThreadId",
                        "sourceItemId",
                        "item"
                    ]
                    .map(str::to_owned)
                    .to_vec()
                )
            );
            assert_eq!(item["position"], json!(row.position));
            assert_eq!(item["sourceItemId"], json!(row.source_item_id));
            assert_eq!(item["item"]["type"], row.item["type"]);
        }
        // The wire carries no undefined.
        fn defined(value: &Value) -> bool {
            match value {
                Value::Array(values) => values.iter().all(defined),
                Value::Object(object) => object.values().all(defined),
                value => !is_undefined(value),
            }
        }
        assert!(defined(&answer), "{answer}");
    }
}
