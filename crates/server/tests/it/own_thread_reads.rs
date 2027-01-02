//! Own mode's thread reads: `orchestration.subscribeThread` (bounded and whole snapshots,
//! resumes, the completion marker and live updates after commands) and the thread history route.
//!
//! `own_mode_matches_the_recorded_upstream` loads the rows recorded in
//! `fixtures/own-thread-reads.json` into a new database, makes the recorded reads of own mode
//! and compares them with the digests of upstream's answers. A client that asks for the thread's
//! questions gets them beside the same snapshot
//! (`a_client_that_asks_gets_the_threads_questions_beside_the_same_snapshot`).

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use tern_server::own;
use tern_server_store::purge::DELETED_THREAD_TITLE;

use crate::common::*;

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
async fn opening(address: &str, payload: &Value) -> TestResult<Streamed> {
    let mut socket = open(address).await?;
    let mut streamed = Streamed::default();
    start_stream(&mut socket, 1, SUBSCRIBE, payload).await?;
    collect(&mut socket, 1, &mut streamed, synchronized).await?;
    Ok(streamed)
}

fn observed(streamed: &Streamed) -> Value {
    json!({ "items": streamed.items, "exit": streamed.exit })
}

pub fn history_path(thread: &str, cursor: &str) -> String {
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
async fn reads(
    target: &Target<'_>,
    resumes: &BTreeMap<String, Vec<i64>>,
) -> TestResult<Vec<Observation>> {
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
        let bounded = opening(address, &subscribe_payload(thread, None, true)).await?;
        observations.push((format!("{thread} bounded"), observed(&bounded)));
        let whole = opening(address, &subscribe_payload(thread, None, false)).await?;
        observations.push((format!("{thread} whole"), observed(&whole)));
        for after in resumes.get(thread).into_iter().flatten() {
            let resumed = opening(address, &subscribe_payload(thread, Some(*after), true)).await?;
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
                http_get(port, &history_path(thread, &at), &[auth, protocol]).await?;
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
    let bounded = opening(address, &subscribe_payload(long, None, true)).await?;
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
        let (status, body) = http_get(port, &path, &headers).await?;
        let body: Value = serde_json::from_str(&body).unwrap_or(Value::String(body));
        observations.push((
            format!("history: {name}"),
            json!({ "status": status, "body": body }),
        ));
    }
    Ok(observations)
}

/// The title `t-empty` has when it is deleted.
const LIVE_TITLE: &str = "Live";

/// The commands sent while two threads are watched. Own mode leaves detaching a provider
/// session to PR 9a, so archive and delete go to a thread that never ran.
fn live_commands() -> Vec<Value> {
    let command = |id: &str, kind: &str, thread: &str, extra: Value| {
        let mut payload = json!({ "type": kind, "commandId": id, "threadId": thread });
        #[expect(
            clippy::expect_used,
            reason = "every call in this fixed script supplies a json! object literal"
        )]
        let fields = extra.as_object().expect("command fields are an object");
        for (key, value) in fields {
            payload[key] = value.clone();
        }
        payload
    };
    vec![
        command(
            "l-rename",
            "thread.metadata.update",
            "t-empty",
            json!({ "title": LIVE_TITLE }),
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

/// Puts a purged delete back as it was committed. A delete's purge runs right after it and
/// rewrites the stored event, with another title and no guest share. Own mode reads a live event
/// from the store, so it sends either form, depending on which came first (#1282). Upstream
/// keeps the committed event in memory and always sends that.
fn delete_as_committed(item: &mut Value) {
    if item["event"]["type"] != "thread.deleted" {
        return;
    }
    let Some(payload) = item["event"]["payload"].as_object_mut() else {
        return;
    };
    if payload["title"] != DELETED_THREAD_TITLE || payload.contains_key("guestShare") {
        return;
    }
    payload["title"] = json!(LIVE_TITLE);
    let after = payload.keys().position(|key| key == "snoozedAt");
    payload.shift_insert(
        after.map_or(0, |at| at + 1),
        "guestShare".into(),
        Value::Null,
    );
}

/// Watches two threads, sends the commands and reads what each subscription got after it was
/// synchronized; then subscribes to the deleted thread.
async fn live(address: &str) -> TestResult<Vec<Observation>> {
    let mut watched = Vec::new();
    for (thread, bounded) in [("t-empty", true), ("t-show", false)] {
        let mut socket = open(address).await?;
        let mut streamed = Streamed::default();
        start_stream(
            &mut socket,
            1,
            SUBSCRIBE,
            &subscribe_payload(thread, None, bounded),
        )
        .await?;
        collect(&mut socket, 1, &mut streamed, synchronized).await?;
        assert!(synchronized(&streamed.items), "{thread} synchronized");
        watched.push((thread, socket, streamed.items.len(), streamed));
    }
    let mut commands = open(address).await?;
    let mut observations = Vec::new();
    for (index, payload) in live_commands().iter().enumerate() {
        let exit = call(&mut commands, index as u64 + 1, DISPATCH, payload).await?;
        // Read before the next command: a delete's purge takes the thread's other events along,
        // also those a subscription has not read yet.
        let sent = exit["value"]["sequence"].as_i64();
        let sent = sent.ok_or_else(|| format!("{payload}: {exit}"))?;
        let (thread, socket, _, streamed) = watched
            .iter_mut()
            .find(|(thread, ..)| payload["threadId"] == *thread)
            .ok_or("a command changes a watched thread")?;
        let has = |items: &[Value]| items.iter().any(|item| item["sequence"] == sent);
        collect(socket, 1, streamed, has).await?;
        assert!(has(&streamed.items), "{thread} was not sent {payload}");
        observations.push((format!("live: {}", payload["commandId"]), exit));
    }
    for (thread, mut socket, opened, mut streamed) in watched {
        collect_more(&mut socket, 1, &mut streamed).await?;
        let mut items = streamed.items.split_off(opened);
        items.iter_mut().for_each(delete_as_committed);
        let after = json!({ "items": items, "exit": streamed.exit });
        observations.push((format!("live: {thread} after commands"), after));
    }
    let deleted = opening(address, &subscribe_payload("t-empty", None, true)).await?;
    observations.push(("live: deleted thread".to_owned(), observed(&deleted)));
    Ok(observations)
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

fn normalized(observations: Vec<Observation>, root: &Path) -> serde_json::Result<Vec<Observation>> {
    observations
        .into_iter()
        .map(|(name, value)| {
            let text = value.to_string();
            let text = TRACE.replace_all(&text, r#""traceId":"<trace>""#);
            Ok((name, serde_json::from_str(&normalize(&text, root))?))
        })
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

// ---- The recorded comparison ----

/// Own mode on a new folder in `dir` with the recorded threads.
pub async fn recorded_server(dir: &Path) -> TestResult<(std::sync::Arc<own::Own>, String)> {
    let recorded = serde_json::from_str(&std::fs::read_to_string(FIXTURE)?)?;
    recorded_own(&recorded, dir, &dir.join("workspace")).await
}

/// Own mode on a new folder in `dir` with the recorded rows, whose workspace is `root`.
async fn recorded_own(
    recorded: &Value,
    dir: &Path,
    root: &Path,
) -> TestResult<(std::sync::Arc<own::Own>, String)> {
    std::fs::create_dir_all(root.join("main"))?;
    let base = dir.join("own");
    let db = own::db::Database::open(&base.join("userdata"))?;
    let path = db.path().to_owned();
    drop(db);
    let seed: BTreeMap<String, Vec<Value>> = serde_json::from_value(recorded["seed"].clone())?;
    load_rows(&path, root, &seed)?;
    start_own(&base).await
}

#[tokio::test(flavor = "multi_thread")]
async fn own_mode_matches_the_recorded_upstream() -> TestResult {
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE)?)?;
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("workspace");
    let resumes: BTreeMap<String, Vec<i64>> = serde_json::from_value(recorded["resumes"].clone())?;
    let (_own, address) = recorded_own(&recorded, dir.path(), &root).await?;
    let (port, token) = recorded_endpoint(&address)?;
    let target = Target {
        address: &address,
        port,
        token,
        threads: RECORDED,
        paged: "t-paged",
    };
    let mut observations = reads(&target, &resumes).await?;
    observations.extend(live(&address).await?);
    let recorded: Vec<Observation> = serde_json::from_value(recorded["observations"].clone())?;
    let observations = normalized(observations, &root)?;
    let differences = differences(&recorded, &digests(&observations));
    assert!(
        differences.is_empty(),
        "own mode differs from the recording:\n{}",
        differences.join("\n")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_asks_gets_the_threads_questions_beside_the_same_snapshot() -> TestResult {
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE)?)?;
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("workspace");
    let (_own, address) = recorded_own(&recorded, dir.path(), &root).await?;
    let mut listed = 0;
    for thread in RECORDED {
        let whole = opening(&address, &subscribe_payload(thread, None, false)).await?;
        let rows = whole.items[0]["projection"]["visibleTurnItems"].as_array();
        let questions: Vec<&Value> = rows
            .into_iter()
            .flatten()
            .filter(|row| row["item"]["type"] == "user_message")
            .map(|row| &row["sourceItemId"])
            .collect();
        listed += questions.len();
        for bounded in [true, false] {
            let mut payload = subscribe_payload(thread, None, bounded);
            let without = opening(&address, &payload).await?;
            payload["acceptQuestions"] = json!(true);
            let mut with = opening(&address, &payload).await?;
            let list = with.items[0]
                .as_object_mut()
                .and_then(|item| item.shift_remove("questions"))
                .ok_or("the snapshot has no questions")?;
            assert!(same_text(&observed(&without), &observed(&with)), "{thread}");
            let list = list.as_array().ok_or("the questions are no list")?;
            let ids: Vec<&Value> = list
                .iter()
                .map(|question| &question["sourceItemId"])
                .collect();
            assert_eq!(ids, questions, "{thread}");
        }
    }
    assert!(listed > 10, "the recorded threads have questions: {listed}");
    Ok(())
}
