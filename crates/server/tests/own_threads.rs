//! Own mode's thread commands against upstream's.
//!
//! `differential` seeds a scratch upstream server with projects and threads,
//! copies its database for own mode, runs one script of thread commands (and
//! a project delete that takes its threads along) through both, and compares
//! every table and every answer, as `own_projects` does:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> [TERN_RECORD=1] \
//!   cargo test -p tern-server --test own_threads -- --ignored differential --nocapture
//! ```
//!
//! `TERN_RECORD=1` records the seeded rows, the script's answers and the
//! tables after it into `fixtures/own-threads.json`;
//! `own_mode_matches_the_recorded_upstream` loads those rows into a new
//! database and replays the script against own mode alone.

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::own::{self, Own};

use harness::*;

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

/// Projects and threads made through upstream before the copy.
fn seed(root: &Path) -> Vec<Step> {
    let at = |name: &str| root.join(name).to_string_lossy().into_owned();
    let project = |id: &str, title: &str, folder: &str| {
        (
            format!("s-{id}"),
            MUTATE,
            json!({ "type": "project.create", "commandId": format!("s-{id}"), "projectId": id, "title": title, "workspaceRoot": at(folder) }),
        )
    };
    let mut steps = vec![
        project("p-main", "Main", "main"),
        project("p-gone", "Gone", "gone"),
    ];
    let threads = [
        ("t-rename", "p-main"),
        ("t-archive", "p-main"),
        ("t-pin-1", "p-main"),
        ("t-pin-2", "p-main"),
        ("t-visit", "p-main"),
        ("t-unread", "p-main"),
        ("t-modes", "p-main"),
        ("t-settle", "p-main"),
        ("t-snooze", "p-main"),
        ("t-delete", "p-main"),
        ("t-unused", "p-main"),
        ("t-used", "p-main"),
        ("t-gone-1", "p-gone"),
        ("t-gone-2", "p-gone"),
    ];
    for (thread, project) in threads {
        steps.push(command(
            &format!("s-{thread}"),
            "thread.create",
            thread,
            json!({
                "projectId": project,
                "title": format!("Thread {thread}"),
                "createdBy": "user",
                "creationSource": "web",
                "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
                "runtimeMode": "full-access",
                "interactionMode": "default",
                "branch": null,
                "worktreePath": null,
            }),
        ));
    }
    steps.push(simple("s-archive-gone-2", "thread.archive", "t-gone-2"));
    steps
}

/// Completed runs, written straight into upstream's projection as its
/// recorders do: what `mark-unread`, `settle` and an `onlyIfUnused` delete
/// read. They end minutes ago, not on a fixed day: a run a week old lets
/// upstream's auto-settle sweep settle its thread mid-script.
fn seed_runs(db: &Path) {
    let connection = Connection::open(db).unwrap();
    connection.busy_timeout(Duration::from_secs(5)).unwrap();
    let minutes_ago = |minutes: i64| {
        (jiff::Timestamp::now() - jiff::SignedDuration::from_mins(minutes))
            .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
            .to_string()
    };
    let requested_at = minutes_ago(10);
    for (ordinal, thread) in ["t-unread", "t-settle", "t-used"].iter().enumerate() {
        let run = format!("run-{thread}");
        let payload = json!({
            "id": run,
            "threadId": thread,
            "ordinal": 1,
            "providerInstanceId": "codex",
            "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
            "providerThreadId": null,
            "userMessageId": format!("message-{run}"),
            "rootNodeId": format!("node-{run}"),
            "activeAttemptId": null,
            "status": "completed",
            "requestedAt": requested_at,
            "startedAt": requested_at,
            "completedAt": minutes_ago(5 - ordinal as i64),
            "checkpointId": null,
            "contextHandoffId": null,
        });
        connection
            .execute(
                "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, provider, \
                 provider_thread_id, status, requested_at, completed_at, payload_json, provider_instance_id) \
                 VALUES (?1, ?2, 1, 'codex', NULL, 'completed', ?3, ?4, ?5, 'codex')",
                rusqlite::params![
                    run,
                    thread,
                    payload["requestedAt"].as_str(),
                    payload["completedAt"].as_str(),
                    payload.to_string()
                ],
            )
            .unwrap();
    }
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

fn upstream_address(upstream: &Upstream) -> String {
    format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2",
        upstream.port
    )
}

/// The rows of `TABLES` as they are, with only the workspace root taken out,
/// so a replay can load them.
fn raw_rows(db: &Path, root: &Path) -> BTreeMap<String, Vec<Value>> {
    let connection =
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut tables = BTreeMap::new();
    for table in TABLES {
        let mut statement = connection
            .prepare(&format!("SELECT * FROM \"{table}\" ORDER BY rowid"))
            .unwrap();
        let columns: Vec<String> = statement.column_names().map(ToOwned::to_owned).collect();
        let rows = statement
            .query_map([], |row| {
                let mut object = serde_json::Map::new();
                for (index, column) in columns.iter().enumerate() {
                    let value = match row.get_ref(index)? {
                        rusqlite::types::ValueRef::Null => Value::Null,
                        rusqlite::types::ValueRef::Integer(value) => json!(value),
                        rusqlite::types::ValueRef::Real(value) => json!(value),
                        rusqlite::types::ValueRef::Text(text) => json!(
                            String::from_utf8_lossy(text).replace(&*root.to_string_lossy(), ROOT)
                        ),
                        rusqlite::types::ValueRef::Blob(_) => panic!("{table} holds a blob"),
                    };
                    object.insert(column.clone(), value);
                }
                Ok(Value::Object(object))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        tables.insert((*table).to_owned(), rows);
    }
    tables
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

// ---- The harness ----

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").unwrap_or_else(|_| "node".to_owned()));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    build_workspace(&root);
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");

    let mut socket = connect(&upstream_address(&upstream), &upstream.token).await;
    for exit in run(&mut socket, &seed(&root)).await {
        assert_eq!(exit["exit"]["_tag"], "Success", "seeding: {exit}");
    }
    seed_runs(&upstream_db);
    let seeded = raw_rows(&upstream_db, &root);

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    if let Some(settings) = settings_text(&upstream.base_dir) {
        std::fs::write(own_base.join("userdata/settings.json"), settings).unwrap();
    }
    let (own, own_address): (std::sync::Arc<Own>, String) = start_own(&own_base).await;
    let mut own_socket = open(&own_address).await;

    let steps = script();
    let upstream_replies = run(&mut socket, &steps).await;
    let own_replies = run(&mut own_socket, &steps).await;

    let upstream_tables = dump(&upstream_db, &root, None);
    let own_tables = dump(own.db.path(), &root, None);
    let mut differences = table_differences(&upstream_tables, &own_tables);
    let upstream_replies = normalized(&upstream_replies, &root);
    differences.extend(reply_differences(
        &upstream_replies,
        &normalized(&own_replies, &root),
    ));
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    if std::env::var_os("TERN_RECORD").is_some() {
        let tables: BTreeMap<String, Vec<String>> = TABLES
            .iter()
            .map(|table| ((*table).to_owned(), upstream_tables[*table].clone()))
            .collect();
        let recorded = json!({ "seed": seeded, "tables": tables, "replies": upstream_replies });
        std::fs::write(
            FIXTURE,
            serde_json::to_string_pretty(&recorded).unwrap() + "\n",
        )
        .unwrap();
        eprintln!("recorded {FIXTURE}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}

// ---- Measuring ----

/// One timed call, in milliseconds.
async fn timed(socket: &mut Socket, id: u64, method: &str, payload: &Value) -> f64 {
    let started = std::time::Instant::now();
    let exit = call(socket, id, method, payload).await;
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(exit["_tag"], "Success", "{payload}: {exit}");
    elapsed
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// The commands timed: 50 rounds of rename, pin, unpin, archive and unarchive, each on its own
/// thread, so every one commits an event.
fn timed_script(round: usize) -> Vec<(&'static str, Value)> {
    let mut steps = Vec::new();
    for index in 0..50 {
        let thread = format!("t-{}", index * 7 % 700);
        let id = |kind: &str| format!("m-{round}-{kind}-{index}");
        let step = |kind: &'static str, extra: Value| {
            let mut payload = json!({ "type": kind, "commandId": id(kind), "threadId": thread });
            for (key, value) in extra.as_object().unwrap() {
                payload[key] = value.clone();
            }
            (kind, payload)
        };
        steps.push(step(
            "thread.metadata.update",
            json!({ "title": format!("Renamed {round} {index}") }),
        ));
        steps.push(step("thread.pin", json!({})));
        steps.push(step("thread.unpin", json!({})));
        steps.push(step("thread.archive", json!({})));
        steps.push(step("thread.unarchive", json!({})));
    }
    steps
}

async fn measure_server(socket: &mut Socket, label: &str, round: usize) {
    let mut by_kind: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    let mut all = Vec::new();
    for (index, (kind, payload)) in timed_script(round).into_iter().enumerate() {
        let elapsed = timed(socket, index as u64 + 1, DISPATCH, &payload).await;
        by_kind.entry(kind).or_default().push(elapsed);
        all.push(elapsed);
    }
    let kinds: Vec<String> = by_kind
        .into_iter()
        .map(|(kind, values)| format!("{kind} {:.2}", median(values)))
        .collect();
    eprintln!(
        "{label} round {round}: median {:.2} ms over {} commands ({})",
        median(all),
        250,
        kinds.join(", ")
    );
}

/// Command latency and memory with 20 projects and 1,000 threads (300 archived), upstream
/// against `tern-server --own` on a copy. Run it with release builds:
///
/// ```sh
/// TERN_UPSTREAM_DIR=… TERN_NODE=… TERN_HARNESS_DIR=<empty scratch dir> \
///   cargo test --release -p tern-server --test own_threads -- --ignored measure --nocapture
/// ```
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the comment"]
async fn measure() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").unwrap_or_else(|_| "node".to_owned()));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    let upstream = start_upstream(&checkout, &node, &scratch);
    let mut socket = connect(&upstream_address(&upstream), &upstream.token).await;
    let mut seeded = 0_u64;
    let mut seed = |method: &'static str, payload: Value| {
        seeded += 1;
        (seeded, method, payload)
    };
    let mut steps = Vec::new();
    for project in 0..20 {
        let folder = root.join(format!("project-{project}"));
        std::fs::create_dir_all(&folder).unwrap();
        steps.push(seed(MUTATE, json!({ "type": "project.create", "commandId": format!("s-p-{project}"), "projectId": format!("p-{project}"), "title": format!("Project {project}"), "workspaceRoot": folder })));
    }
    for thread in 0..1000 {
        steps.push(seed(DISPATCH, json!({ "type": "thread.create", "commandId": format!("s-t-{thread}"), "threadId": format!("t-{thread}"), "projectId": format!("p-{}", thread % 20), "title": format!("Thread {thread}"), "createdBy": "user", "creationSource": "web", "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" }, "runtimeMode": "full-access", "interactionMode": "default", "branch": null, "worktreePath": null })));
    }
    for thread in 700..1000 {
        steps.push(seed(DISPATCH, json!({ "type": "thread.archive", "commandId": format!("s-a-{thread}"), "threadId": format!("t-{thread}") })));
    }
    for (id, method, payload) in &steps {
        let exit = call(&mut socket, *id, method, payload).await;
        assert_eq!(exit["_tag"], "Success", "seeding {payload}: {exit}");
    }
    tokio::time::sleep(Duration::from_secs(2)).await;

    let own_base = scratch.join("own");
    harness::copy_database(
        &upstream.base_dir.join("userdata/statev2.sqlite"),
        &own_base.join("userdata"),
    );
    let mut server = std::process::Command::new(env!("CARGO_BIN_EXE_tern-server"))
        .args(["--listen", "127.0.0.1:3933", "--own"])
        .arg(&own_base)
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    eprintln!("tern-server: pid {}", server.id());
    let mut lines = std::io::BufRead::lines(std::io::BufReader::new(server.stderr.take().unwrap()));
    let (address, token) = loop {
        let line = lines
            .next()
            .expect("tern-server prints its address")
            .unwrap();
        if let Some(rest) = line.strip_prefix("TERN_SERVER=") {
            let (address, token) = rest.split_once(" TERN_TOKEN=").unwrap();
            break (format!("{address}/ws"), token.to_owned());
        }
    };
    std::thread::spawn(move || lines.for_each(drop));
    let mut own_socket = connect(&address, &token).await;
    eprintln!(
        "RSS before: upstream {} MB, tern-server {} MB",
        rss_kb(upstream.pid()) / 1024,
        rss_kb(server.id()) / 1024
    );
    for round in 0..2 {
        measure_server(&mut socket, "upstream", round).await;
        measure_server(&mut own_socket, "tern-server", round).await;
    }
    eprintln!(
        "RSS after: upstream {} MB, tern-server {} MB",
        rss_kb(upstream.pid()) / 1024,
        rss_kb(server.id()) / 1024
    );
    let _ = server.kill();
    let _ = server.wait();
}
