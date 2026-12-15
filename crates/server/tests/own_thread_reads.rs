//! Own mode's thread reads: `orchestration.subscribeThread` (bounded and whole snapshots,
//! resumes, the completion marker and live updates after commands) and the thread history route.
//!
//! `own_mode_matches_the_recorded_upstream` loads the rows recorded in
//! `fixtures/own-thread-reads.json` into a new database, makes the recorded reads of own mode
//! and compares them with the digests of upstream's answers.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{Value, json};
use tern_server::own;

use common::*;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/own-thread-reads.json"
);

const DISPATCH: &str = "orchestration.dispatchCommand";
const SUBSCRIBE: &str = "orchestration.subscribeThread";
const PROTOCOL: (&str, &str) = ("x-tern-orchestration-protocol", "2");
/// What an app from before #910 sends in its place.
const FORMER_PROTOCOL: (&str, &str) = ("x-t3-orchestration-protocol", "2");

/// The threads the recording keeps, so the fixture stays small: `t-paged` has one older page.
const RECORDED: &[&str] = &["t-empty", "t-show", "t-command", "t-question", "t-paged"];

// ---- Seeding ----

// ---- The reads ----

/// One observation: a stream's items and exit, or a page's status and body.
type Observation = (String, Value);

static TRACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""traceId":"[0-9a-f]+""#).unwrap());

fn normalize_observation(value: &Value, root: &Path) -> Value {
    let text = TRACE
        .replace_all(&value.to_string(), r#""traceId":"<trace>""#)
        .into_owned();
    serde_json::from_str(&normalize(&text, root)).unwrap()
}

fn subscribe_payload(thread: &str, after: Option<i64>, bounded: bool) -> Value {
    let mut payload = json!({
        "threadId": thread,
        "requestCompletionMarker": true,
        "acceptBoundedSnapshot": bounded,
    });
    if let Some(after) = after {
        payload["afterSequence"] = json!(after);
    }
    payload
}

fn synchronized(items: &[Value]) -> bool {
    items.iter().any(|item| item["kind"] == "synchronized")
}

/// Opens a subscription on a new socket and reads it until it is synchronized or ends.
async fn opening(address: &str, payload: &Value) -> Streamed {
    let mut socket = open(address).await;
    let mut streamed = Streamed::default();
    start_stream(&mut socket, 1, SUBSCRIBE, payload).await;
    collect(
        &mut socket,
        1,
        &mut streamed,
        synchronized,
        Duration::from_secs(20),
    )
    .await;
    streamed
}

fn observed(streamed: &Streamed) -> Value {
    json!({ "items": streamed.items, "exit": streamed.exit })
}

fn history_path(thread: &str, cursor: &str) -> String {
    let cursor: String = url::form_urlencoded::byte_serialize(cursor.as_bytes()).collect();
    format!("/api/orchestration/threads/{thread}/history?cursor={cursor}")
}

fn history_cursor(items: &[Value]) -> Option<String> {
    items
        .iter()
        .find_map(|item| item["historyCursor"].as_str().map(ToOwned::to_owned))
}

/// An HTTP header's name and value.
type Header<'a> = (&'a str, &'a str);

/// Where reads go, and which threads they read: `paged` has older pages.
struct Target<'a> {
    address: &'a str,
    port: u16,
    token: &'a str,
    threads: &'a [&'a str],
    paged: &'a str,
}

/// Every read but the live ones: what a server answers from the same database.
async fn reads(target: &Target<'_>, resumes: &BTreeMap<String, Vec<i64>>) -> Vec<Observation> {
    let Target {
        address,
        port,
        token,
        threads,
        paged: long,
    } = *target;
    let mut observations = Vec::new();
    let bearer = format!("Bearer {token}");
    let auth = ("authorization", bearer.as_str());
    for thread in threads.iter().copied().chain(["t-missing"]) {
        let bounded = opening(address, &subscribe_payload(thread, None, true)).await;
        observations.push((format!("{thread} bounded"), observed(&bounded)));
        let whole = opening(address, &subscribe_payload(thread, None, false)).await;
        observations.push((format!("{thread} whole"), observed(&whole)));
        for after in resumes.get(thread).into_iter().flatten() {
            let resumed = opening(address, &subscribe_payload(thread, Some(*after), true)).await;
            observations.push((format!("{thread} after {after}"), observed(&resumed)));
        }
        // Older pages, each from the cursor the one before it gave.
        let mut cursor = history_cursor(&bounded.items);
        let mut page = 0;
        while let Some(at) = cursor.take()
            && page < 8
        {
            // The first page asks under the former name, which answers the same.
            let protocol = if page == 0 { FORMER_PROTOCOL } else { PROTOCOL };
            let (status, body) =
                http_get(port, &history_path(thread, &at), &[auth, protocol]).await;
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::String(body));
            cursor = body["nextCursor"].as_str().map(ToOwned::to_owned);
            observations.push((
                format!("{thread} history {page}"),
                json!({ "status": status, "body": body }),
            ));
            page += 1;
        }
    }
    // A cursor for another thread, and requests the route turns away.
    let bounded = opening(address, &subscribe_payload(long, None, true)).await;
    let cursor = history_cursor(&bounded.items).unwrap_or_default();
    let requests: Vec<(&str, String, Vec<Header>)> = vec![
        (
            "other thread's cursor",
            history_path("t-show", &cursor),
            vec![auth, PROTOCOL],
        ),
        (
            "missing thread",
            history_path("t-missing", &cursor),
            vec![auth, PROTOCOL],
        ),
        (
            "garbage cursor",
            history_path(long, "garbage"),
            vec![auth, PROTOCOL],
        ),
        (
            "blank cursor",
            history_path(long, "  "),
            vec![auth, PROTOCOL],
        ),
        (
            "no cursor",
            format!("/api/orchestration/threads/{long}/history"),
            vec![auth, PROTOCOL],
        ),
        ("no protocol", history_path(long, &cursor), vec![auth]),
        (
            "wrong protocol",
            history_path(long, &cursor),
            vec![auth, (PROTOCOL.0, "1")],
        ),
        ("no token", history_path(long, &cursor), vec![PROTOCOL]),
        (
            "wrong token",
            history_path(long, &cursor),
            vec![("authorization", "Bearer wrong"), PROTOCOL],
        ),
    ];
    for (name, path, headers) in requests {
        let (status, body) = http_get(port, &path, &headers).await;
        let body: Value = serde_json::from_str(&body).unwrap_or(Value::String(body));
        observations.push((
            format!("history: {name}"),
            json!({ "status": status, "body": body }),
        ));
    }
    observations
}

/// The commands sent while two threads are watched. Own mode leaves detaching a provider
/// session to PR 9a, so archive and delete go to a thread that never ran.
fn live_commands() -> Vec<Value> {
    let command = |id: &str, kind: &str, thread: &str, extra: Value| {
        let mut payload = json!({ "type": kind, "commandId": id, "threadId": thread });
        for (key, value) in extra.as_object().unwrap() {
            payload[key] = value.clone();
        }
        payload
    };
    vec![
        command(
            "l-rename",
            "thread.metadata.update",
            "t-empty",
            json!({ "title": "Live" }),
        ),
        command("l-pin", "thread.pin", "t-empty", json!({})),
        command("l-archive", "thread.archive", "t-empty", json!({})),
        command("l-unarchive", "thread.unarchive", "t-empty", json!({})),
        command("l-unpin", "thread.unpin", "t-empty", json!({})),
        command("l-pin-show", "thread.pin", "t-show", json!({})),
        command(
            "l-plan",
            "thread.interaction-mode.set",
            "t-show",
            json!({ "interactionMode": "plan" }),
        ),
        command("l-unread", "thread.mark-unread", "t-show", json!({})),
        command(
            "l-rename-show",
            "thread.metadata.update",
            "t-show",
            json!({ "title": "Shown" }),
        ),
        command("l-delete", "thread.delete", "t-empty", json!({})),
    ]
}

/// Watches two threads, sends the commands and reads what each subscription got after it was
/// synchronized; then subscribes to the deleted thread.
async fn live(address: &str) -> Vec<Observation> {
    let mut watched = Vec::new();
    for (thread, bounded) in [("t-empty", true), ("t-show", false)] {
        let mut socket = open(address).await;
        let mut streamed = Streamed::default();
        start_stream(
            &mut socket,
            1,
            SUBSCRIBE,
            &subscribe_payload(thread, None, bounded),
        )
        .await;
        collect(
            &mut socket,
            1,
            &mut streamed,
            synchronized,
            Duration::from_secs(20),
        )
        .await;
        assert!(synchronized(&streamed.items), "{thread} synchronized");
        watched.push((thread, socket, streamed.items.len(), streamed));
    }
    let mut commands = open(address).await;
    let mut observations = Vec::new();
    for (index, payload) in live_commands().iter().enumerate() {
        let exit = call(&mut commands, index as u64 + 1, DISPATCH, payload).await;
        observations.push((format!("live: {}", payload["commandId"]), exit));
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    for (thread, mut socket, opened, mut streamed) in watched {
        collect(
            &mut socket,
            1,
            &mut streamed,
            |_| false,
            Duration::from_secs(3),
        )
        .await;
        let after = json!({ "items": streamed.items[opened..], "exit": streamed.exit });
        observations.push((format!("live: {thread} after commands"), after));
    }
    let deleted = opening(address, &subscribe_payload("t-empty", None, true)).await;
    observations.push(("live: deleted thread".to_owned(), observed(&deleted)));
    observations
}

fn differences(upstream: &[Observation], own: &[Observation]) -> Vec<String> {
    let mut differences = Vec::new();
    if upstream.len() != own.len() {
        differences.push(format!(
            "upstream made {} observations, own mode {}",
            upstream.len(),
            own.len()
        ));
    }
    for ((name, upstream), (own_name, own)) in upstream.iter().zip(own) {
        if name != own_name {
            differences.push(format!("{name}: own mode observed {own_name} in its place"));
        } else if !same_text(upstream, own) {
            differences.push(format!(
                "{name}:\n    upstream {}\n    own mode {}",
                first_difference(upstream, own),
                first_difference(own, upstream)
            ));
        }
    }
    differences
}

/// The part of `left` around where it first differs from `right`.
fn first_difference(left: &Value, right: &Value) -> String {
    let (left, right) = (left.to_string(), right.to_string());
    let at = left
        .bytes()
        .zip(right.bytes())
        .position(|(left, right)| left != right)
        .unwrap_or(left.len().min(right.len()));
    let start = left.floor_char_boundary(at.saturating_sub(120));
    let end = left.ceil_char_boundary((at + 240).min(left.len()));
    format!("…{}… ({} bytes)", &left[start..end], left.len())
}

fn normalized(observations: Vec<Observation>, root: &Path) -> Vec<Observation> {
    observations
        .into_iter()
        .map(|(name, value)| (name, normalize_observation(&value, root)))
        .collect()
}

// ---- Recording ----

/// FNV-1a over an observation's JSON, with its length: the recording keeps these, not the
/// answers in full.
fn digests(observations: &[Observation]) -> Vec<Observation> {
    observations
        .iter()
        .map(|(name, value)| (name.clone(), digest(&value.to_string())))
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

// ---- The recorded comparison ----

#[tokio::test(flavor = "multi_thread")]
async fn own_mode_matches_the_recorded_upstream() {
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let base = dir.path().join("own");
    {
        let db = own::db::Database::open(&base.join("userdata")).unwrap();
        let path = db.path().to_owned();
        drop(db);
        let seed: BTreeMap<String, Vec<Value>> =
            serde_json::from_value(recorded["seed"].clone()).unwrap();
        load_rows(&path, &root, &seed);
    }
    let resumes: BTreeMap<String, Vec<i64>> =
        serde_json::from_value(recorded["resumes"].clone()).unwrap();
    let (_own, address) = start_own(&base).await;
    let target = Target {
        address: &address,
        port: own_port(&address),
        token: own_token(&address),
        threads: RECORDED,
        paged: "t-paged",
    };
    let mut observations = reads(&target, &resumes).await;
    observations.extend(live(&address).await);
    let recorded: Vec<Observation> =
        serde_json::from_value(recorded["observations"].clone()).unwrap();
    let observations = normalized(observations, &root);
    let differences = differences(&recorded, &digests(&observations));
    assert!(
        differences.is_empty(),
        "own mode differs from the recording:\n{}",
        differences.join("\n")
    );
}
