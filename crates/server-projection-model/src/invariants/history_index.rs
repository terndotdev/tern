//! A thread's timeline index shows the rows its projection shows, forks and all, and a page's
//! rows are its stored items at their places.

use std::sync::Arc;

use serde_json::{Value, json};

use super::projection::{RUNS, projection};
use super::{CASES, Draw};
use crate::history::index::{
    Index, IndexItem, IndexRow, Payloads, materialized, stored, stored_items,
};
use crate::projection::{
    Projected, Projection, local_visible, run_ordinal, string_field, through_run, with_inherited,
};
use crate::wire::project_turn_item;

fn index(projection: &Projection) -> Index {
    let items = projection
        .turn_items
        .iter()
        .map(|item| IndexItem {
            id: string_field(item, "id").unwrap(),
            run_id: string_field(item, "runId"),
            node_id: string_field(item, "nodeId"),
            kind: string_field(item, "type").unwrap(),
            ordinal: item["ordinal"].as_i64().unwrap(),
            input_intent: string_field(item, "inputIntent"),
            created_by: None,
        })
        .collect();
    Index::new(
        &string_field(&projection.thread, "id").unwrap(),
        projection.thread.clone(),
        projection.runs.clone(),
        projection.attempts.clone(),
        items,
    )
}

/// Whether a row is a fork's marker, which only its id tells once a fork inherits it.
fn is_marker(row: &IndexRow) -> bool {
    row.item.id.starts_with("turn-item:fork:")
}

/// A row's place, visibility, thread and item, as the index and the projection both have them.
type Place = (usize, &'static str, String, String);

fn indexed(index: Index) -> Vec<Place> {
    index
        .numbered()
        .into_iter()
        .map(|row| {
            // A marker is stored nowhere, in the fork it was made for or in one inheriting it.
            assert_eq!(row.synthetic.is_some(), is_marker(&row), "{row:?}");
            (
                row.position,
                row.visibility,
                row.thread_id.to_string(),
                row.item.id.clone(),
            )
        })
        .collect()
}

fn projected(rows: &[Projected]) -> Vec<Place> {
    rows.iter()
        .map(|row| {
            (
                row.position,
                row.visibility,
                row.source_thread_id.clone(),
                row.source_item_id.clone(),
            )
        })
        .collect()
}

#[test]
fn invariant_a_threads_index_shows_the_rows_its_projection_shows() {
    let mut draw = Draw::new(0x71_01);
    for _ in 0..CASES {
        let mut thread = projection(&mut draw, "t");
        let deleted = draw
            .pick(&[
                None,
                Some(Value::Null),
                Some(json!("2026-12-02T05:00:00.000Z")),
            ])
            .clone();
        if let Some(deleted) = &deleted {
            thread.thread.insert("deletedAt".into(), deleted.clone());
        }
        let index = index(&thread);
        assert_eq!(index.local.len(), thread.turn_items.len());
        assert_eq!(
            index.is_deleted(),
            deleted.is_some_and(|deleted| !deleted.is_null())
        );
        assert_eq!(indexed(index), projected(&local_visible(&thread)));
    }
}

#[test]
fn invariant_a_forks_index_shows_the_rows_its_projection_shows() {
    let mut draw = Draw::new(0x71_02);
    for _ in 0..CASES {
        // A fork of a fork: `f` from `s` from `a`.
        let mut rows = projection(&mut draw, "a");
        rows.visible_turn_items = local_visible(&rows);
        let mut source = index(&rows);
        for (fork, source_id) in [("s", "a"), ("f", "s")] {
            let run = *draw.pick(RUNS);
            let members = json!(
                RUNS.iter()
                    .filter(|_| draw.below(3) > 0)
                    .collect::<Vec<_>>()
            )
            .to_string();
            let mut own = projection(&mut draw, fork);
            let inherited = match run_ordinal(&source.runs, run) {
                Some(ordinal) => source.inherited(source_id, ordinal, &members),
                None => Vec::new(),
            };
            let next = index(&own).forked(inherited, source_id, run);
            own.visible_turn_items =
                with_inherited(&own, source_id, run, through_run(&rows, run, &members), 0);
            assert_eq!(
                indexed(Index {
                    thread: next.thread.clone(),
                    local: next.local.clone(),
                    visible: next.visible.clone(),
                    runs: next.runs.clone(),
                    attempts: next.attempts.clone(),
                }),
                projected(&own.visible_turn_items),
                "{fork} {run} {members}"
            );
            rows = own;
            source = next;
        }
    }
}

#[test]
fn invariant_a_pages_rows_are_its_stored_items_at_their_places() {
    let mut draw = Draw::new(0x71_03);
    for _ in 0..CASES {
        // A fork of a fork, so one marker is its own and one is inherited.
        let [source, thread] = ["s", "f"].map(|thread| {
            let mut thread = projection(&mut draw, thread);
            for item in &mut thread.turn_items {
                // A command, whose output the wire leaves out.
                if draw.below(3) == 0 {
                    let mut command = (**item).clone();
                    command.insert("type".into(), json!("command_execution"));
                    command.insert("output".into(), json!("lines"));
                    *item = Arc::new(command);
                }
            }
            thread
        });
        let inherited = index(&source).forked(Vec::new(), "a", "r0").inherited(
            "s",
            draw.below(5) as i64,
            &json!(RUNS).to_string(),
        );
        let index = index(&thread).forked(inherited, "s", "r0").numbered();
        let rows: Vec<&IndexRow> = index.iter().filter(|_| draw.below(3) > 0).collect();
        let keys: Vec<(String, String)> = rows
            .iter()
            .filter(|row| !is_marker(row))
            .map(|row| (row.thread_id.to_string(), row.item.id.clone()))
            .collect();
        let wanted: Vec<Value> = keys
            .iter()
            .map(|(thread, id)| json!({ "threadId": thread, "id": id }))
            .collect();
        assert_eq!(stored_items(&rows), Value::Array(wanted));

        let item = |id: &str| {
            let item = [&source, &thread]
                .into_iter()
                .flat_map(|thread| &thread.turn_items)
                .find(|item| item["id"] == json!(id));
            Value::Object((**item.unwrap()).clone())
        };
        let mut payloads: Payloads = keys
            .iter()
            .map(|key| (key.clone(), item(&key.1).to_string()))
            .collect();
        let read = materialized(&rows, &payloads).unwrap();
        let raw = stored(&rows, &payloads).unwrap();
        assert_eq!((read.len(), raw.len()), (rows.len(), rows.len()));
        for ((read, raw), row) in read.iter().zip(&raw).zip(&rows) {
            assert_eq!(read.position, row.position);
            assert_eq!(read.visibility, row.visibility);
            assert_eq!(read.source_thread_id, &*row.thread_id);
            assert_eq!(read.source_item_id, row.item.id);
            let expected = match &row.synthetic {
                Some(marker) => marker.clone(),
                None => match item(&row.item.id) {
                    Value::Object(item) => Arc::new(item),
                    _ => unreachable!(),
                },
            };
            // As stored, the item is whole; for the wire, its output is left out.
            assert_eq!(raw.item, expected);
            assert_eq!(*read.item, project_turn_item((*expected).clone()));
            assert!(!read.item.contains_key("output"), "{:?}", read.item);
            let place =
                |row: &Projected| (row.position, row.visibility, row.source_item_id.clone());
            assert_eq!(place(raw), place(read));
        }
        // An item that is gone or unreadable fails the page rather than leaving a hole.
        if !keys.is_empty() {
            let broken = draw.pick(&keys).clone();
            if draw.below(2) == 0 {
                payloads.remove(&broken);
            } else {
                payloads.insert(broken, "[]".to_owned());
            }
            assert!(materialized(&rows, &payloads).is_none());
            assert!(stored(&rows, &payloads).is_none());
        }
    }
}
