//! Own mode's thread commands.
//!
//! `own_mode_matches_the_recorded_upstream` loads the rows recorded in `fixtures/own-threads.json`
//! into a new database, replays the recorded script of thread commands (and a project delete
//! that takes its threads along) against own mode, and compares every table and answer with what
//! upstream wrote and answered when it was recorded.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::own::{self};

use common::*;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/own-threads.json"
);

/// The tables seeding and the script write.
const TABLES: &[&str] = &[
    "orchestration_events",
    "orchestration_command_receipts",
    "orchestration_v2_effect_outbox",
    "orchestration_v2_projection_metadata",
    "orchestration_v2_projection_runs",
    "orchestration_v2_projection_threads",
    "projection_projects",
];

const DISPATCH: &str = "orchestration.dispatchCommand";
const MUTATE: &str = "projects.mutate";

// ---- The workspace and the scripts ----

fn build_workspace(root: &Path) {
    for folder in ["main", "gone"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
}

/// One request: a name for reports, its method and its payload.
type Step = (String, &'static str, Value);

fn command(name: &str, kind: &str, thread: &str, fields: Value) -> Step {
    let mut payload = json!({ "type": kind, "commandId": name, "threadId": thread });
    for (key, value) in fields.as_object().unwrap() {
        payload[key] = value.clone();
    }
    (name.to_owned(), DISPATCH, payload)
}

fn simple(name: &str, kind: &str, thread: &str) -> Step {
    command(name, kind, thread, json!({}))
}

/// Every outcome of the thread commands tern sends.
fn script() -> Vec<Step> {
    vec![
        command(
            "c-rename",
            "thread.metadata.update",
            "t-rename",
            json!({ "title": "  Renamed  " }),
        ),
        command(
            "c-rename-same",
            "thread.metadata.update",
            "t-rename",
            json!({ "title": "Renamed" }),
        ),
        simple("c-archive", "thread.archive", "t-archive"),
        simple("c-archive-again", "thread.archive", "t-archive"),
        // A retry answers with the first outcome.
        simple("c-archive-again", "thread.archive", "t-archive"),
        simple("c-unarchive", "thread.unarchive", "t-archive"),
        // A command id an accepted command used, with another type.
        simple("c-archive", "thread.unarchive", "t-archive"),
        // The same id for another thread.
        simple("c-archive", "thread.archive", "t-pin-1"),
        simple("c-pin-1", "thread.pin", "t-pin-1"),
        command(
            "c-pin-2",
            "thread.pin",
            "t-pin-2",
            json!({ "orderKey": "a1" }),
        ),
        command(
            "c-pin-reorder",
            "thread.pin.reorder",
            "t-pin-1",
            json!({ "orderKey": "a2" }),
        ),
        simple("c-unpin", "thread.unpin", "t-pin-2"),
        simple("c-unpin-again", "thread.unpin", "t-pin-2"),
        command(
            "c-active-reorder",
            "thread.active.reorder",
            "t-pin-2",
            json!({ "orderKey": "b0" }),
        ),
        command(
            "c-visit",
            "thread.visit",
            "t-visit",
            json!({ "visitedAt": "2026-12-02T10:00:00.000Z", "opened": true, "searchQuery": "  “Café” Menu " }),
        ),
        command(
            "c-visit-again",
            "thread.visit",
            "t-visit",
            json!({ "visitedAt": "2026-12-02T10:05:00.000Z", "opened": true, "searchQuery": "cafe" }),
        ),
        // Older than the last visit: nothing changes.
        command(
            "c-visit-stale",
            "thread.visit",
            "t-visit",
            json!({ "visitedAt": "2026-12-02T09:00:00.000Z" }),
        ),
        command(
            "c-visit-garbage",
            "thread.visit",
            "t-visit",
            json!({ "visitedAt": "garbage" }),
        ),
        simple("c-unread", "thread.mark-unread", "t-unread"),
        simple("c-unread-no-run", "thread.mark-unread", "t-visit"),
        command(
            "c-runtime",
            "thread.runtime-mode.set",
            "t-modes",
            json!({ "runtimeMode": "approval-required" }),
        ),
        command(
            "c-runtime-same",
            "thread.runtime-mode.set",
            "t-modes",
            json!({ "runtimeMode": "approval-required" }),
        ),
        command(
            "c-interaction",
            "thread.interaction-mode.set",
            "t-modes",
            json!({ "interactionMode": "plan" }),
        ),
        command(
            "c-settle",
            "thread.settle",
            "t-settle",
            json!({ "expectedLatestRunId": "run-t-settle" }),
        ),
        simple("c-settle-again", "thread.settle", "t-settle"),
        command(
            "c-unsettle",
            "thread.unsettle",
            "t-settle",
            json!({ "reason": "user" }),
        ),
        command(
            "c-settle-stale",
            "thread.settle",
            "t-settle",
            json!({ "expectedLatestRunId": "run-other" }),
        ),
        command(
            "c-snooze",
            "thread.snooze",
            "t-snooze",
            json!({ "snoozedUntil": "2099-01-05T09:00:00.000Z" }),
        ),
        command(
            "c-unsnooze",
            "thread.unsnooze",
            "t-snooze",
            json!({ "reason": "user" }),
        ),
        command(
            "c-snooze-past",
            "thread.snooze",
            "t-snooze",
            json!({ "snoozedUntil": "2020-01-01T00:00:00.000Z" }),
        ),
        command(
            "c-delete-unused",
            "thread.delete",
            "t-unused",
            json!({ "onlyIfUnused": true }),
        ),
        command(
            "c-delete-used",
            "thread.delete",
            "t-used",
            json!({ "onlyIfUnused": true }),
        ),
        // Its run goes with the purge.
        simple("c-delete-used-now", "thread.delete", "t-used"),
        simple("c-delete", "thread.delete", "t-delete"),
        simple("c-delete-again", "thread.delete", "t-delete"),
        simple("c-pin-deleted", "thread.pin", "t-delete"),
        simple("c-archive-missing", "thread.archive", "t-nowhere"),
        (
            "c-gone".to_owned(),
            MUTATE,
            json!({ "type": "project.delete", "commandId": "c-gone", "projectId": "p-gone" }),
        ),
        (
            "c-gone-force".to_owned(),
            MUTATE,
            json!({ "type": "project.delete", "commandId": "c-gone-force", "projectId": "p-gone", "force": true }),
        ),
    ]
}

// ---- Running them ----

async fn run(socket: &mut Socket, steps: &[Step]) -> Vec<Value> {
    let mut replies = Vec::new();
    for (index, (name, method, payload)) in steps.iter().enumerate() {
        let exit = call(socket, index as u64 + 1, method, payload).await;
        replies.push(json!({ "step": name, "exit": exit }));
    }
    // Both run a command's effects after answering it.
    tokio::time::sleep(Duration::from_secs(2)).await;
    replies
}

/// Loads recorded rows into a database, the workspace root put back.
fn load_rows(db: &Path, root: &Path, tables: &BTreeMap<String, Vec<Value>>) {
    let connection = Connection::open(db).unwrap();
    for (table, rows) in tables {
        connection
            .execute(&format!("DELETE FROM \"{table}\""), [])
            .unwrap();
        for row in rows {
            let object = row.as_object().unwrap();
            let columns: Vec<String> = object.keys().map(|key| format!("\"{key}\"")).collect();
            let marks: Vec<String> = (1..=object.len())
                .map(|index| format!("?{index}"))
                .collect();
            let values: Vec<rusqlite::types::Value> = object
                .values()
                .map(|value| match value {
                    Value::Null => rusqlite::types::Value::Null,
                    Value::Number(number) if number.is_i64() => {
                        rusqlite::types::Value::Integer(number.as_i64().unwrap())
                    }
                    Value::Number(number) => rusqlite::types::Value::Real(number.as_f64().unwrap()),
                    Value::String(text) => {
                        rusqlite::types::Value::Text(text.replace(ROOT, &root.to_string_lossy()))
                    }
                    other => panic!("{table} holds {other}"),
                })
                .collect();
            connection
                .execute(
                    &format!(
                        "INSERT INTO \"{table}\" ({}) VALUES ({})",
                        columns.join(", "),
                        marks.join(", ")
                    ),
                    rusqlite::params_from_iter(values),
                )
                .unwrap();
        }
    }
}

fn normalized(replies: &[Value], root: &Path) -> Vec<Value> {
    replies
        .iter()
        .map(|reply| normalize_value(reply, root))
        .collect()
}

// ---- The recorded comparison ----

#[tokio::test(flavor = "multi_thread")]
async fn own_mode_matches_the_recorded_upstream() {
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    build_workspace(&root);
    let base = dir.path().join("own");
    {
        // A new folder gets upstream's schema; the seeded rows go in before own mode serves it.
        let db = own::db::Database::open(&base.join("userdata")).unwrap();
        let path = db.path().to_owned();
        drop(db);
        let seed: BTreeMap<String, Vec<Value>> =
            serde_json::from_value(recorded["seed"].clone()).unwrap();
        load_rows(&path, &root, &seed);
    }
    let (own, address) = start_own(&base).await;
    let mut socket = open(&address).await;
    let replies = run(&mut socket, &script()).await;
    let tables = dump(own.db.path(), &root, Some(TABLES));
    let recorded_tables: BTreeMap<String, Vec<String>> =
        serde_json::from_value(recorded["tables"].clone()).unwrap();
    let mut differences = table_differences(&recorded_tables, &tables);
    differences.extend(reply_differences(
        recorded["replies"].as_array().unwrap(),
        &normalized(&replies, &root),
    ));
    assert!(
        differences.is_empty(),
        "own mode differs from the recording:\n{}",
        differences.join("\n")
    );
}
