//! The history route's page (`getThreadHistoryPage` in `ProjectionStore.ts`) apart from the
//! rows it reads: where the page before a cursor ends, its rows with the stop requests their
//! results need, the subagents it names, and the page as `OrchestrationV2ThreadHistoryPage`
//! encodes it.
//!
//! `tern-server-projection` reads the timeline index (`index`) and the items and hands them in.

pub mod index;

use serde_json::{Map, Value, json};

use crate::js;
use crate::paging::{Cursor, CursorRow, HistoryItem, Page, find_cursor_end};
use crate::projection::Projected;

/// Where the page before `cursor` ends in the visible `rows`: folding can hide the cursor's
/// row, and the page then ends at the first row kept from it on.
pub fn page_end<R: CursorRow>(rows: &[R], cursor: &Cursor) -> usize {
    match rows.get(find_cursor_end(rows, cursor)) {
        Some(row) => row.position(),
        None => rows.len(),
    }
}

/// Whether the page holds a stop's result, whose request it then reads too.
pub fn holds_interrupt_results(rows: &[&Projected]) -> bool {
    rows.iter()
        .any(|row| row.item.kind() == "run_interrupt_result")
}

/// The page's rows: the stop requests its results need, then its rows, numbered from zero.
pub fn page_rows(requests: Vec<Projected>, rows: Vec<&Projected>) -> Vec<Projected> {
    requests
        .into_iter()
        .chain(rows.into_iter().cloned())
        .enumerate()
        .map(|(position, row)| Projected { position, ..row })
        .collect()
}

/// The subagents the thread's own rows name, which the page carries.
pub fn subagent_ids<'a>(rows: &'a [Projected], thread_id: &str) -> Vec<&'a str> {
    rows.iter()
        .filter(|row| row.item.kind() == "subagent" && row.source_thread_id == thread_id)
        .filter_map(|row| row.item.get("subagentId").and_then(Value::as_str))
        .collect()
}

/// The page as `OrchestrationV2ThreadHistoryPage` encodes it. `older` is the page the index
/// selected and `bounded` the one its items' bytes allow; the cursor is the bounded page's
/// when it leaves rows out.
pub fn page_value(
    sequence: i64,
    rows: &[Projected],
    older: Page,
    bounded: Page,
    subagents: Vec<Value>,
) -> Value {
    let mut answer = Map::new();
    answer.insert("snapshotSequence".into(), sequence.into());
    answer.insert(
        "items".into(),
        Value::Array(
            rows.iter()
                .map(|row| {
                    json!({
                        "position": row.position,
                        "visibility": row.visibility,
                        "sourceThreadId": row.source_thread_id,
                        "sourceItemId": row.source_item_id,
                        "item": Value::Object((*row.item).clone()),
                    })
                })
                .collect(),
        ),
    );
    let next_cursor = if bounded.has_more_history {
        bounded.next_cursor
    } else {
        older.next_cursor
    };
    answer.insert(
        "nextCursor".into(),
        next_cursor.map_or(Value::Null, Value::String),
    );
    answer.insert(
        "hasMoreHistory".into(),
        (bounded.has_more_history || older.has_more_history).into(),
    );
    if !subagents.is_empty() {
        answer.insert("subagents".into(), Value::Array(subagents));
    }
    let mut answer = Value::Object(answer);
    js::to_wire(&mut answer);
    answer
}
