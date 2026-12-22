//! Own mode's thread commands.
//!
//! `own_mode_matches_the_recorded_upstream` loads the rows recorded in `fixtures/own-threads.json`
//! into a new database, replays the recorded script of thread commands (and a project delete
//! that takes its threads along) against own mode, and compares every table and answer with what
//! upstream wrote and answered when it was recorded.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::own::{self};

use crate::common::*;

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

fn build_workspace(root: &Path) -> std::io::Result<()> {
    for folder in ["main", "gone"] {
        std::fs::create_dir_all(root.join(folder))?;
    }
    Ok(())
}

/// One request: a name for reports, its method and its payload.
type Step = (String, &'static str, Value);

fn command(name: &str, kind: &str, thread: &str, fields: Value) -> Step {
    let mut payload = json!({ "type": kind, "commandId": name, "threadId": thread });
    #[expect(
        clippy::expect_used,
        reason = "every call in this fixed script supplies a json! object literal"
    )]
    let fields = fields.as_object().expect("command fields are an object");
    for (key, value) in fields {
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

async fn run(socket: &mut Socket, steps: &[Step]) -> TestResult<Vec<Value>> {
    let mut replies = Vec::new();
    for (index, (name, method, payload)) in steps.iter().enumerate() {
        let exit = call(socket, index as u64 + 1, method, payload).await?;
        replies.push(json!({ "step": name, "exit": exit }));
    }
    // Both run a command's effects after answering it.
    tokio::time::sleep(Duration::from_secs(2)).await;
    Ok(replies)
}

fn normalized(replies: &[Value], root: &Path) -> serde_json::Result<Vec<Value>> {
    replies
        .iter()
        .map(|reply| normalize_value(reply, root))
        .collect()
}

// ---- The recorded comparison ----

fn recording() -> TestResult<Value> {
    Ok(serde_json::from_str(&std::fs::read_to_string(FIXTURE)?)?)
}

/// Loads the recorded rows into a new database under `base`, with the workspace at `root`. A new
/// folder gets upstream's schema; the seeded rows go in before own mode serves it.
fn seed(recorded: &Value, base: &Path, root: &Path) -> TestResult {
    let db = own::db::Database::open(&base.join("userdata"))?;
    let path = db.path().to_owned();
    drop(db);
    let rows: BTreeMap<String, Vec<Value>> = serde_json::from_value(recorded["seed"].clone())?;
    load_rows(&path, root, &rows)
}

#[tokio::test(flavor = "multi_thread")]
async fn own_mode_matches_the_recorded_upstream() -> TestResult {
    let recorded = recording()?;
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("workspace");
    build_workspace(&root)?;
    let base = dir.path().join("own");
    seed(&recorded, &base, &root)?;
    let (own, address) = start_own(&base).await?;
    let mut socket = open(&address).await?;
    let replies = run(&mut socket, &script()).await?;
    let tables = dump(own.db.path(), &root, Some(TABLES))?;
    let recorded_tables: BTreeMap<String, Vec<String>> =
        serde_json::from_value(recorded["tables"].clone())?;
    let mut differences = table_differences(&recorded_tables, &tables);
    differences.extend(reply_differences(
        recorded["replies"]
            .as_array()
            .ok_or("missing recorded replies")?,
        &normalized(&replies, &root)?,
    ));
    assert!(
        differences.is_empty(),
        "own mode differs from the recording:\n{}",
        differences.join("\n")
    );
    Ok(())
}

/// Upstream's `INDEFINITE_SNOOZE_UNTIL`, which the app sends too. It lies past what a
/// `jiff::Timestamp` holds, so every step from the command to the shell has to allow for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_snooze_without_end_is_stored_and_shown_as_sent() -> TestResult {
    const INDEFINITE: &str = "9999-12-31T23:59:59.000Z";
    let dir = tempfile::tempdir()?;
    let base = dir.path().join("own");
    // A snooze reads no folder, so the recorded one need not exist.
    seed(&recording()?, &base, Path::new(ROOT))?;
    let (own, address) = start_own(&base).await?;
    let mut socket = open(&address).await?;
    let (_, method, payload) = command(
        "c-forever",
        "thread.snooze",
        "t-snooze",
        json!({ "snoozedUntil": INDEFINITE }),
    );
    let exit = call(&mut socket, 1, method, &payload).await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let shell = own.shell.thread_shell("t-snooze")?;
    assert_eq!(shell["snoozedUntil"], INDEFINITE, "{shell}");
    Ok(())
}

#[test]
fn invalid_recording_rolls_back_the_seed() -> TestResult {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("seed.sqlite");
    let connection = Connection::open(&db)?;
    connection.execute_batch("CREATE TABLE items (id INTEGER); INSERT INTO items VALUES (7);")?;
    let rows = BTreeMap::from([("items".into(), vec![json!({"id": 1}), json!({"id": []})])]);
    let error = load_rows(&db, dir.path(), &rows).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("unsupported SQLite value in items")
    );
    let ids = connection
        .prepare("SELECT id FROM items")?
        .query_map([], |row| row.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(ids, [7]);
    Ok(())
}

#[test]
fn recorded_comparisons_keep_object_key_order() {
    let value = json!({"a": 1, "b": 2});
    assert!(same_text(&value, &value));
    assert!(!same_text(&value, &json!({"b": 2, "a": 1})));
}
