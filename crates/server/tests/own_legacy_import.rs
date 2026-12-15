//! Own mode's V1 transcript import.
//!
//! `own_mode_matches_the_recorded_upstream` loads the rows recorded in
//! `fixtures/own-legacy-import.json` (V1 threads as a T3 Code from before V2 left them, with
//! their transcripts pending), runs the recorded script on own mode, which imports each thread
//! when the script first touches it, and compares the answers and tables with the digests
//! recorded from upstream.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::own;

use common::*;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/own-legacy-import.json"
);

const DISPATCH: &str = "orchestration.dispatchCommand";
const MUTATE: &str = "projects.mutate";
const SUBSCRIBE: &str = "orchestration.subscribeThread";
const HISTORY: &str = "history";
const PROTOCOL: (&str, &str) = ("x-tern-orchestration-protocol", "2");

/// Tables a server writes for itself, which the recording leaves out.
const SKIPPED: &[&str] = &[
    "auth_sessions",
    "auth_pairing_links",
    "effect_sql_migrations",
];

/// The V1 threads, in the order upstream's background import takes them.
const THREADS: &[&str] = &[
    "v-a-plain",
    "v-b-attach",
    "v-c-links",
    "v-d-many",
    "v-e-archived",
    "v-f-visit",
    "v-y-pin",
    "v-zz-a",
    "v-zz-b",
];

// ---- The V1 rows ----

// ---- The script ----

/// One request: a name for reports, its method and its payload.
type Step = (String, &'static str, Value);

fn subscribe(thread: &str, bounded: bool) -> Value {
    json!({ "threadId": thread, "requestCompletionMarker": true, "acceptBoundedSnapshot": bounded })
}

/// Every read and command the script makes, in the order upstream's import takes the threads.
/// `cursor` pages `v-c-links`.
fn script(cursor: &str) -> Vec<Step> {
    let mut steps = vec![
        ("open a".to_owned(), SUBSCRIBE, subscribe("v-a-plain", true)),
        (
            "open b whole".to_owned(),
            SUBSCRIBE,
            subscribe("v-b-attach", false),
        ),
        // The route decodes the cursor before the page imports anything.
        (
            "page c refused".to_owned(),
            HISTORY,
            json!({ "thread": "v-c-links", "cursor": "nope" }),
        ),
        (
            "page c".to_owned(),
            HISTORY,
            json!({ "thread": "v-c-links", "cursor": cursor }),
        ),
        ("open d".to_owned(), SUBSCRIBE, subscribe("v-d-many", true)),
        (
            "unpin e".to_owned(),
            DISPATCH,
            json!({ "type": "thread.unpin", "commandId": "l-unpin-e", "threadId": "v-e-archived" }),
        ),
        (
            "pin y".to_owned(),
            DISPATCH,
            json!({ "type": "thread.pin", "commandId": "l-pin-y", "threadId": "v-y-pin" }),
        ),
        (
            "delete two".to_owned(),
            MUTATE,
            json!({ "type": "project.delete", "commandId": "l-delete-two", "projectId": "p-two", "force": true }),
        ),
        // A visit does not import.
        (
            "visit f".to_owned(),
            DISPATCH,
            json!({ "type": "thread.visit", "commandId": "l-visit-f", "threadId": "v-f-visit", "visitedAt": "2026-12-02T10:00:00.000Z", "opened": true }),
        ),
        ("open f".to_owned(), SUBSCRIBE, subscribe("v-f-visit", true)),
    ];
    for thread in THREADS {
        steps.push((
            format!("read {thread}"),
            SUBSCRIBE,
            subscribe(thread, false),
        ));
    }
    steps
}

/// Where the script runs.
struct Target<'a> {
    address: &'a str,
    port: u16,
    token: &'a str,
}

async fn run(target: &Target<'_>, steps: &[Step]) -> Vec<(String, Value)> {
    let mut socket = open(target.address).await;
    let bearer = format!("Bearer {}", target.token);
    let mut observations = Vec::new();
    for (index, (name, method, payload)) in steps.iter().enumerate() {
        let id = index as u64 + 1;
        let observed = match *method {
            SUBSCRIBE => {
                let mut streamed = Streamed::default();
                start_stream(&mut socket, id, SUBSCRIBE, payload).await;
                collect(
                    &mut socket,
                    id,
                    &mut streamed,
                    |items| items.iter().any(|item| item["kind"] == "synchronized"),
                    Duration::from_secs(20),
                )
                .await;
                if streamed.exit.is_none() {
                    let interrupt = json!({ "_tag": "Interrupt", "requestId": id.to_string() });
                    use futures_util::SinkExt;
                    socket
                        .send(tokio_tungstenite::tungstenite::Message::text(
                            interrupt.to_string(),
                        ))
                        .await
                        .unwrap();
                }
                json!({ "items": streamed.items, "exit": streamed.exit })
            }
            HISTORY => {
                let cursor: String = url::form_urlencoded::byte_serialize(
                    payload["cursor"].as_str().unwrap().as_bytes(),
                )
                .collect();
                let path = format!(
                    "/api/orchestration/threads/{}/history?cursor={cursor}",
                    payload["thread"].as_str().unwrap()
                );
                let (status, body) =
                    http_get(target.port, &path, &[("authorization", &bearer), PROTOCOL]).await;
                let body: Value = serde_json::from_str(&body).unwrap_or(Value::String(body));
                json!({ "status": status, "body": body })
            }
            _ => json!({ "exit": call(&mut socket, id, method, payload).await }),
        };
        observations.push((name.clone(), observed));
    }
    observations
}

static TRACE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#""traceId":"[0-9a-f]+""#).unwrap());
/// A visit's time in epoch milliseconds, which `normalize` would leave as bare text.
static OPENED: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#""openedAt":\d+"#).unwrap());

fn normalized(observations: Vec<(String, Value)>, root: &Path) -> Vec<(String, Value)> {
    observations
        .into_iter()
        .map(|(name, value)| {
            let text = value.to_string();
            let text = TRACE.replace_all(&text, r#""traceId":"<trace>""#);
            let text = OPENED.replace_all(&text, r#""openedAt":0"#);
            let text = normalize(&text, root);
            let value = serde_json::from_str(&text)
                .unwrap_or_else(|error| panic!("{error} in {name}: {text}"));
            (name, value)
        })
        .collect()
}

fn observation_differences(left: &[(String, Value)], right: &[(String, Value)]) -> Vec<String> {
    let mut differences: Vec<String> = left
        .iter()
        .zip(right)
        .filter(|(left, right)| left.0 != right.0 || !same_text(&left.1, &right.1))
        .map(|((name, left), (_, right))| format!("{name}: {left}\n    vs {right}"))
        .collect();
    if left.len() != right.len() {
        differences.push(format!("{} answers vs {}", left.len(), right.len()));
    }
    differences
}

/// Waits until no V1 transcript is pending and no effect waits.
async fn settled(db: &Path) {
    let started = Instant::now();
    loop {
        let connection =
            Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let waiting: i64 = connection
            .query_row(
                "SELECT (SELECT COUNT(*) FROM orchestration_v2_legacy_imports \
                 WHERE transcript_imported_at IS NULL) + \
                 (SELECT COUNT(*) FROM orchestration_v2_effect_outbox \
                 WHERE status IN ('pending', 'running'))",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if waiting == 0 {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{waiting} still waiting"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The table dump, each table's rows as one digest, for the recording.
fn table_digests(dump: &BTreeMap<String, Vec<String>>) -> BTreeMap<String, Value> {
    dump.iter()
        .filter(|(table, _)| !SKIPPED.contains(&table.as_str()))
        .map(|(table, rows)| (table.clone(), digest(&rows.join("\n"))))
        .collect()
}

fn own_port(address: &str) -> u16 {
    address
        .strip_prefix("ws://127.0.0.1:")
        .and_then(|rest| rest.split('/').next())
        .and_then(|port| port.parse().ok())
        .unwrap()
}

fn own_token(address: &str) -> &str {
    address.split_once('#').unwrap().1
}

fn own_target(address: &str) -> Target<'_> {
    Target {
        address,
        port: own_port(address),
        token: own_token(address),
    }
}

// ---- The recorded comparison ----

#[tokio::test(flavor = "multi_thread")]
async fn own_mode_matches_the_recorded_upstream() {
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    for folder in ["main", "two"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    let base = dir.path().join("own");
    let db_path = {
        let db = own::db::Database::open(&base.join("userdata")).unwrap();
        let path = db.path().to_owned();
        drop(db);
        let seed: BTreeMap<String, Vec<Value>> =
            serde_json::from_value(recorded["seed"].clone()).unwrap();
        load_rows(&path, &root, &seed);
        path
    };
    let (_own, address) = start_own(&base).await;
    let cursor = recorded["cursor"].as_str().unwrap();
    let observations = normalized(run(&own_target(&address), &script(cursor)).await, &root);
    settled(&db_path).await;
    let digests: Vec<(String, Value)> = observations
        .iter()
        .map(|(name, value)| (name.clone(), digest(&value.to_string())))
        .collect();
    let expected: Vec<(String, Value)> =
        serde_json::from_value(recorded["observations"].clone()).unwrap();
    let mut differences = observation_differences(&expected, &digests);
    let tables: BTreeMap<String, Value> =
        serde_json::from_value(recorded["tables"].clone()).unwrap();
    let own_tables = table_digests(&dump(&db_path, &root, None));
    for (table, expected) in &tables {
        if own_tables.get(table) != Some(expected) {
            differences.push(format!("table {table} differs"));
        }
    }
    assert!(
        differences.is_empty(),
        "own mode differs from the recording:\n{}",
        differences.join("\n")
    );
}
