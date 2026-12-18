//! A thread history's paging invariants: a cursor reads back as written and refuses what it
//! does not name, a page is the newest rows before its end that its limits admit, a cursor
//! ends the page before it at the row it names, and a page fetches the stop requests whose
//! results it holds alone.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::{Value, json};

use super::{CASES, Draw};
use crate::paging::{
    Cursor, HistoryItem, HistoryRow, MAX_RAW_TURNS, Policy, base64url, decode_cursor,
    encode_cursor, find_cursor_end, from_base64url, missing_interrupt_requests, select_older_page,
};
use crate::projection::{Projected, Record};

const IDS: &[&str] = &["a", "i-1", "é", "\"q\"", "😀", "a/b+c"];
const RUNS: &[&str] = &["r0", "r1", "r2"];

fn record(value: Value) -> Record {
    match value {
        Value::Object(object) => object,
        _ => unreachable!("records are objects"),
    }
}

fn cursor(draw: &mut Draw) -> Cursor {
    Cursor {
        sequence: draw.below(1 << 40) as i64,
        source_thread_id: format!("{}{}", draw.pick(IDS), draw.below(10)),
        source_item_id: format!("{}{}", draw.pick(IDS), draw.below(10)),
        position: draw.below(100_000) as i64,
        inclusive: draw.below(2) == 0,
    }
}

#[test]
fn invariant_a_cursor_reads_back_as_written_in_base64url() {
    let mut draw = Draw::new(0x5EED_3201);
    for _ in 0..CASES {
        let cursor = cursor(&mut draw);
        let text = encode_cursor(&cursor);
        assert!(
            text.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
            "{text}"
        );
        assert_eq!(decode_cursor(&text), Ok(cursor.clone()), "{text}");
        let payload: Value = serde_json::from_slice(&from_base64url(&text)).unwrap_or(Value::Null);
        assert_eq!(
            payload.get("inclusive").is_some(),
            cursor.inclusive,
            "{payload}"
        );
    }
}

#[test]
fn invariant_base64url_reads_back_its_bytes_in_either_alphabet() {
    let mut draw = Draw::new(0x5EED_3202);
    for _ in 0..CASES {
        let bytes: Vec<u8> = (0..draw.below(20)).map(|_| draw.next() as u8).collect();
        let text = base64url(&bytes);
        assert_eq!(text.len(), (bytes.len() * 8).div_ceil(6), "{bytes:?}");
        assert_eq!(from_base64url(&text), bytes, "{text}");
        let standard = text.replace('-', "+").replace('_', "/");
        assert_eq!(from_base64url(&standard), bytes, "{standard}");
        // Padding ends the text, and characters outside both alphabets are skipped.
        assert_eq!(from_base64url(&format!("{text}==AAAA")), bytes, "{text}");
        let spaced: String = text.chars().flat_map(|c| [c, ' ']).collect();
        assert_eq!(from_base64url(&spaced), bytes, "{spaced}");
    }
}

#[test]
fn invariant_a_cursor_refuses_what_it_does_not_name() {
    let mut draw = Draw::new(0x5EED_3203);
    let integers = [
        json!(0),
        json!(7),
        json!(-1),
        json!(1.5),
        json!("7"),
        json!(null),
    ];
    let texts = [json!("t"), json!(""), json!(3), json!(null)];
    let versions = [json!(1), json!(1.0), json!(2), json!("1"), json!(null)];
    let flags = [
        json!(true),
        json!(false),
        json!("true"),
        json!(1),
        json!(null),
    ];
    for _ in 0..CASES {
        let mut payload = serde_json::Map::new();
        let mut put = |draw: &mut Draw, key: &str, values: &[Value]| {
            // Null stands for a missing key.
            let value = draw.pick(values).clone();
            if !value.is_null() || draw.below(2) == 0 {
                payload.insert(key.to_owned(), value);
            }
        };
        put(&mut draw, "v", &versions);
        put(&mut draw, "seq", &integers);
        put(&mut draw, "st", &texts);
        put(&mut draw, "si", &texts);
        put(&mut draw, "p", &integers);
        put(&mut draw, "inclusive", &flags);
        let integer = |key: &str| {
            payload
                .get(key)
                .and_then(Value::as_f64)
                .filter(|value| value.fract() == 0.0 && *value >= 0.0)
        };
        let text = |key: &str| {
            payload
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        };
        let inclusive = match payload.get("inclusive") {
            None => Some(false),
            Some(Value::Bool(flag)) => Some(*flag),
            Some(_) => None,
        };
        let valid = payload.get("v").and_then(Value::as_f64) == Some(1.0)
            && integer("seq").is_some()
            && text("st").is_some()
            && text("si").is_some()
            && integer("p").is_some()
            && inclusive.is_some();
        let encoded = base64url(Value::Object(payload.clone()).to_string().as_bytes());
        let decoded = decode_cursor(&encoded);
        assert_eq!(decoded.is_ok(), valid, "{payload:?}");
        if let Ok(cursor) = decoded {
            assert_eq!(cursor.source_thread_id, text("st").unwrap_or_default());
            assert_eq!(Some(cursor.inclusive), inclusive, "{payload:?}");
        }
    }
    assert!(decode_cursor("").is_err());
    assert!(decode_cursor("not json").is_err());
    // Longer than 4,096 UTF-16 units, however it decodes.
    let long = Cursor {
        source_item_id: "x".repeat(4_096),
        ..cursor(&mut draw)
    };
    assert!(decode_cursor(&encode_cursor(&long)).is_err());
}

/// A row of a timeline drawn from the kinds paging reads, each with its own identity.
fn row(draw: &mut Draw, position: usize) -> Projected {
    let kind = *draw.pick(&[
        "user_message",
        "user_message",
        "notification",
        "assistant_message",
        "run_interrupt_request",
        "run_interrupt_result",
    ]);
    let mut item = record(json!({ "type": kind }));
    if draw.below(4) > 0 {
        item.insert("runId".into(), json!(draw.pick(RUNS)));
    }
    if kind == "user_message" {
        item.insert(
            "inputIntent".into(),
            json!(draw.pick(&["turn_start", "queued_turn", "steer"])),
        );
        item.insert("createdBy".into(), json!(draw.pick(&["user", "agent"])));
    }
    Projected {
        position,
        visibility: "local",
        source_thread_id: (*draw.pick(&["t", "s"])).to_owned(),
        source_item_id: format!("i{position}"),
        item: Arc::new(item),
    }
}

fn rows(draw: &mut Draw, most: usize) -> Vec<Projected> {
    (0..draw.below(most + 1))
        .map(|position| row(draw, position))
        .collect()
}

fn is_user_turn(item: &Record) -> bool {
    item.kind() == "user_message"
        && matches!(item.input_intent(), Some("turn_start" | "queued_turn"))
        && item.created_by() == Some("user")
}

/// A row starts a raw turn when it is a turn's first message, or a notification that is its
/// run's first input.
fn raw_turn_starts(rows: &[Projected]) -> Vec<bool> {
    (0..rows.len())
        .map(|index| {
            let item = &*rows[index].item;
            let first_input = item.run_id().is_some_and(|run| {
                !rows[..index].iter().any(|earlier| {
                    matches!(earlier.item.kind(), "user_message" | "notification")
                        && earlier.item.run_id() == Some(run)
                })
            });
            match item.kind() {
                "notification" => first_input,
                "user_message" => matches!(item.input_intent(), Some("turn_start" | "queued_turn")),
                _ => false,
            }
        })
        .collect()
}

#[test]
fn invariant_a_page_is_the_newest_rows_before_its_end_that_its_limits_admit() {
    let mut draw = Draw::new(0x5EED_3204);
    for _ in 0..CASES {
        let rows = rows(&mut draw, 14);
        let end = draw.below(rows.len() + 3);
        let max_items = 1 + draw.below(6);
        let policy = Policy {
            max_user_turns: *draw.pick(&[None, Some(0), Some(1), Some(2), Some(4)]),
            max_items,
            max_turn_items: *draw.pick(&[None, Some(max_items), Some(max_items + 3)]),
            max_encoded_bytes: draw.below(40) as i64,
        };
        let sizes: Vec<i64> = rows.iter().map(|_| draw.below(12) as i64).collect();
        let sequence = draw.below(1_000) as i64;
        let page = select_older_page(&rows, end, sequence, &policy, |row| sizes[row.position]);
        let end = end.min(rows.len());
        if end == 0 {
            assert!(page.rows.is_empty() && !page.has_more_history && page.next_cursor.is_none());
            continue;
        }
        // The newest rows before the end, oldest first, at least one.
        let first = end - page.rows.len();
        assert!(!page.rows.is_empty(), "{rows:?}");
        assert_eq!(
            page.rows,
            (first..end).collect::<Vec<_>>(),
            "{rows:?} {end}"
        );
        let user_turns = page
            .rows
            .iter()
            .filter(|index| is_user_turn(&rows[**index].item))
            .count();
        let starts = raw_turn_starts(&rows[..end]);
        let raw_turns = page.rows.iter().filter(|index| starts[**index]).count();
        let bytes: i64 = page.rows.iter().map(|index| sizes[*index]).sum();
        let turn_limit = policy
            .max_user_turns
            .filter(|_| rows[..end].iter().any(|row| is_user_turn(&row.item)));
        let max = match turn_limit {
            None => max_items,
            Some(_) => policy.max_turn_items.unwrap_or(max_items),
        };
        // Within its limits, but for the row every page admits.
        assert!(page.rows.len() <= max, "{rows:?} {policy:?}");
        if user_turns == 0 {
            assert!(page.rows.len() <= max_items, "{rows:?} {policy:?}");
        }
        if page.rows.len() > 1 {
            assert!(bytes <= policy.max_encoded_bytes, "{rows:?} {sizes:?}");
            if let Some(limit) = turn_limit {
                assert!(user_turns <= limit.max(1), "{rows:?} {policy:?}");
                assert!(raw_turns <= MAX_RAW_TURNS, "{rows:?}");
            }
        }
        // A row left before the page was left for a limit.
        if first > 0 {
            let full = page.rows.len() >= max || (user_turns == 0 && page.rows.len() == max_items);
            let turns_full =
                turn_limit.is_some_and(|limit| user_turns >= limit || raw_turns >= MAX_RAW_TURNS);
            let over_budget = bytes + sizes[first - 1] > policy.max_encoded_bytes;
            assert!(
                full || turns_full || over_budget,
                "{rows:?} {policy:?} {sizes:?} {end}"
            );
        }
        // Rows before the page remain, and the cursor names its oldest row.
        assert_eq!(page.has_more_history, first > 0, "{rows:?}");
        let expected = (first > 0).then(|| Cursor {
            sequence,
            source_thread_id: rows[first].source_thread_id.clone(),
            source_item_id: rows[first].source_item_id.clone(),
            position: first as i64,
            inclusive: false,
        });
        assert_eq!(
            page.next_cursor.map(|text| decode_cursor(&text)),
            expected.map(Ok),
            "{rows:?}"
        );
    }
}

/// A row whose ordinal may differ from its position, for the inclusive rule.
struct Ordered {
    row: Projected,
    ordinal: i64,
}

impl HistoryRow for Ordered {
    type Item = Record;

    fn position(&self) -> usize {
        self.row.position
    }

    fn source_thread_id(&self) -> &str {
        &self.row.source_thread_id
    }

    fn source_item_id(&self) -> &str {
        &self.row.source_item_id
    }

    fn item(&self) -> &Record {
        &self.row.item
    }
}

impl crate::paging::CursorRow for Ordered {
    fn ordinal_or_position(&self) -> i64 {
        self.ordinal
    }
}

#[test]
fn invariant_a_cursor_ends_the_page_before_it_at_the_row_it_names() {
    let mut draw = Draw::new(0x5EED_3205);
    for _ in 0..CASES {
        let mut ordinal = 0;
        let rows: Vec<Ordered> = rows(&mut draw, 8)
            .into_iter()
            .map(|row| {
                ordinal += draw.below(3) as i64;
                Ordered { row, ordinal }
            })
            .collect();
        let named = draw.below(rows.len() + 2);
        let cursor = Cursor {
            sequence: 0,
            source_thread_id: (*draw.pick(&["t", "s"])).to_owned(),
            source_item_id: format!("i{named}"),
            position: draw.below(rows.len() + 2) as i64,
            inclusive: draw.below(2) == 0,
        };
        let end = find_cursor_end(&rows, &cursor);
        assert!(end <= rows.len());
        let names = |row: &Ordered| {
            row.row.source_thread_id == cursor.source_thread_id
                && row.row.source_item_id == cursor.source_item_id
        };
        match rows.iter().position(names) {
            // The named row ends the page, or is its last row for an inclusive cursor.
            Some(index) => assert_eq!(end, index + usize::from(cursor.inclusive)),
            // Otherwise the page ends at the first row past the cursor's place.
            None => {
                let past = |row: &Ordered| {
                    if cursor.inclusive {
                        row.row.source_thread_id == cursor.source_thread_id
                            && row.ordinal > cursor.position
                    } else {
                        row.row.position as i64 >= cursor.position
                    }
                };
                assert!(!rows[..end].iter().any(past), "{cursor:?}");
                assert!(rows.get(end).is_none_or(past), "{cursor:?}");
            }
        }
    }
}

#[test]
fn invariant_a_page_fetches_only_the_stop_requests_its_results_lack() {
    let mut draw = Draw::new(0x5EED_3206);
    for _ in 0..CASES {
        let rows = rows(&mut draw, 12);
        let start = draw.below(rows.len() + 1);
        let page: Vec<&Record> = rows[start..].iter().map(|row| &*row.item).collect();
        let missing = missing_interrupt_requests(&rows, page.iter().copied());
        let results: HashSet<&str> = page
            .iter()
            .filter(|item| item.kind() == "run_interrupt_result")
            .filter_map(|item| item.run_id())
            .collect();
        let requested: HashSet<&str> = page
            .iter()
            .filter(|item| item.kind() == "run_interrupt_request")
            .filter_map(|item| item.run_id())
            .collect();
        let expected: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                row.item.kind() == "run_interrupt_request"
                    && row
                        .item
                        .run_id()
                        .is_some_and(|run| results.contains(run) && !requested.contains(run))
            })
            .map(|(index, _)| index)
            .collect();
        assert_eq!(missing, expected, "{rows:?} {start}");
        assert!(missing.iter().all(|index| *index < start), "{rows:?}");
    }
}

#[test]
fn invariant_a_page_with_user_turns_holds_at_most_its_raw_turns() {
    let mut draw = Draw::new(0x5EED_3207);
    for _ in 0..20 {
        // Notifications, a run's first input starting a raw turn, then a user turn, so the page
        // holds a user turn and its turn limits apply.
        let share = 1 + draw.below(3);
        let count = share * (MAX_RAW_TURNS + 2) + draw.below(20);
        let rows: Vec<Projected> = (0..count)
            .map(|position| {
                let item = if position == count - 1 {
                    json!({ "type": "user_message", "inputIntent": "turn_start", "createdBy": "user" })
                } else {
                    json!({ "type": "notification", "runId": format!("r{}", position / share) })
                };
                Projected {
                    position,
                    visibility: "local",
                    source_thread_id: "t".to_owned(),
                    source_item_id: format!("i{position}"),
                    item: Arc::new(record(item)),
                }
            })
            .collect();
        let policy = Policy {
            max_user_turns: Some(10),
            max_items: 5,
            max_turn_items: Some(10_000),
            max_encoded_bytes: 1_000,
        };
        let page = select_older_page(&rows, rows.len(), 0, &policy, |_| 0);
        let starts = raw_turn_starts(&rows);
        let raw_turns = page.rows.iter().filter(|index| starts[**index]).count();
        assert_eq!(raw_turns, MAX_RAW_TURNS, "{count} {share}");
        // The page stops at the row that starts its last raw turn.
        assert!(
            page.rows.first().is_some_and(|first| starts[*first]),
            "{count} {share}"
        );
    }
}
