//! Own mode's turns against upstream's: `thread.create`, then users' messages that run turns of
//! the dev Replay agent through the provider bridge, compared table by table, answer by answer
//! and item by item of `orchestration.subscribeThread`. After the turns, commands that detach the
//! threads' sessions (a runtime mode change, a settle, an archive, deletes), a message that
//! opens a detached thread's session again, a model change and a turn with the new model,
//! `orchestration.subscribePromptSuggestion`, launches, and `orchestration.subscribeCommandOutput`.
//!
//! `differential` starts a scratch upstream server whose only provider is the Replay agent, with
//! `responseStreamingMode: "turn"`, so what a turn stores does not depend on timing. It copies
//! the database once the project exists, runs the same script through both, own mode with its
//! provider bridge, and compares:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> [TERN_UPSTREAM_PORT=<port>] \
//! T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_turns -- --ignored differential --nocapture
//! ```
//!
//! `T3CODE_PROVIDER_COMMIT_BATCHING=false` turns commit batching off in both, upstream through
//! its environment: a batch drops a snapshot a later one of its entity replaces, and which
//! snapshots share a batch depends on timing, in upstream as in own mode.
//!
//! `measure` times the same turns through both in release builds: how long from sending a
//! message to its first stored item and to the end of its turn, and how several concurrent
//! turns' snapshots are committed.
//!
//! There is no recorded replay: a turn needs the Replay agent, which needs Node and upstream.

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use regex::Regex;
use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::Own;

use harness::replay::*;
use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const LAUNCH: &str = "orchestration.launchThread";

/// The threads the script runs: the Replay scenario and how many messages each gets.
const THREADS: &[(&str, &str, usize)] = &[
    ("t-show", "showcase", 2),
    ("t-todo", "todo-list", 1),
    ("t-command", "command-output", 1),
    ("t-multi", "multi-turn", 2),
];

/// Values that differ between two runs of one turn: how long a plan step took.
static DURATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());

fn comparable(text: &str) -> String {
    DURATION.replace_all(text, "${1}<ms>").into_owned()
}

fn turn_settings(node: &Path, checkout: &Path) -> Value {
    let mut settings = settings(node, checkout);
    // `TERN_STREAMING=paragraph` runs the default mode, whose stored snapshots depend on timing.
    let mode = std::env::var("TERN_STREAMING").unwrap_or_else(|_| "turn".to_owned());
    settings["responseStreamingMode"] = json!(mode);
    settings
}

/// The bridge own mode runs: from source, with the scratch home and only Node and the system
/// tools on its path, as the scratch upstream runs its providers.
fn bridge_command(node: &Path, scratch: &Path) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    let mut command = source_bridge(node)
        .env("HOME", &home)
        .env("PATH", path)
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    command
}

/// Waits until the thread's runs settled and its effects ran.
async fn quiet(db: &Path, thread: &str, runs: usize) {
    settle(db, thread, runs).await;
    let started = Instant::now();
    loop {
        let busy: i64 = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|connection| {
                connection.query_row(
                    "SELECT COUNT(*) FROM orchestration_v2_effect_outbox \
                     WHERE thread_id = ?1 AND status IN ('pending', 'running')",
                    [thread],
                    |row| row.get(0),
                )
            })
            .unwrap_or(1);
        if busy == 0 {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{thread}'s effects did not run"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// One step's answer.
type Reply = Value;

/// Runs the script: each thread created, then its messages, each after the last turn settled.
/// Each thread's `subscribeThread` stream is read from its creation on.
async fn script(address: &str, db: &Path) -> (Vec<Reply>, BTreeMap<String, Vec<Value>>) {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let mut streams = BTreeMap::new();
    let mut id = 100;
    for (thread, scenario, messages) in THREADS {
        id += 1;
        let exit = call(&mut socket, id, DISPATCH, &create_thread(thread, scenario)).await;
        replies.push(json!({ "step": format!("create {thread}"), "exit": exit }));
        let watcher = watch_thread(address, thread).await;
        for index in 0..*messages {
            id += 1;
            let exit = call(&mut socket, id, DISPATCH, &message(thread, index)).await;
            replies.push(json!({ "step": format!("message {index} to {thread}"), "exit": exit }));
            quiet(db, thread, index + 1).await;
        }
        let streamed = watcher.finish(db).await;
        streams.insert((*thread).to_owned(), streamed.items);
    }
    // Commands that let go of the threads' live sessions, then a message that opens one again.
    for (step, kind, thread, fields) in detaches() {
        id += 1;
        let mut payload = json!({ "type": kind, "commandId": step, "threadId": thread });
        for (key, value) in fields.as_object().unwrap() {
            payload[key] = value.clone();
        }
        let exit = call(&mut socket, id, DISPATCH, &payload).await;
        replies.push(json!({ "step": step, "exit": exit }));
        quiet(db, thread, 0).await;
    }
    id += 1;
    let exit = call(&mut socket, id, DISPATCH, &message("t-todo", 1)).await;
    replies.push(json!({ "step": "message 1 to t-todo", "exit": exit }));
    quiet(db, "t-todo", 2).await;
    // A model change on the thread's instance, then a turn with the new model, which marks the
    // switch; the same model again changes nothing but the thread's time.
    let model = json!({ "instanceId": "devReplay", "model": "multi-turn" });
    for (step, selection) in [("d-model", &model), ("d-model-same", &model)] {
        id += 1;
        let payload = json!({ "type": "thread.model-selection.set", "commandId": step, "threadId": "t-todo", "modelSelection": selection });
        let exit = call(&mut socket, id, DISPATCH, &payload).await;
        replies.push(json!({ "step": step, "exit": exit }));
        quiet(db, "t-todo", 0).await;
    }
    id += 1;
    let exit = call(&mut socket, id, DISPATCH, &message("t-todo", 2)).await;
    replies.push(json!({ "step": "message 2 to t-todo", "exit": exit }));
    quiet(db, "t-todo", 3).await;
    // The Replay agent predicts no next prompt, so the stream opens with `null`.
    for thread in ["t-todo", "t-missing"] {
        let mut socket = open(address).await;
        start_stream(
            &mut socket,
            1,
            "orchestration.subscribePromptSuggestion",
            &json!({ "threadId": thread }),
        )
        .await;
        let mut streamed = Streamed::default();
        collect(
            &mut socket,
            1,
            &mut streamed,
            |items| !items.is_empty(),
            Duration::from_secs(2),
        )
        .await;
        replies.push(json!({ "step": format!("prompt suggestion of {thread}"), "items": streamed.items, "exit": streamed.exit }));
    }
    // Launches: a thread with its first message, whose run is prepared and then runs; the same
    // launch again; one without a message; one into a project that is gone; then one with model
    // options.
    for (step, thread, project, first) in [
        ("l-launch", "t-launch", "p-main", true),
        ("l-launch", "t-launch", "p-main", true),
        ("l-empty", "t-empty", "p-main", false),
        ("l-missing", "t-missing", "p-missing", true),
    ] {
        id += 1;
        let exit = call(
            &mut socket,
            id,
            LAUNCH,
            &launch(step, thread, project, first),
        )
        .await;
        replies.push(json!({ "step": format!("launch {step}"), "exit": exit }));
        quiet(db, thread, usize::from(first && project == "p-main")).await;
    }
    // A launch whose model was chosen with options, as tern's composer follows the project's
    // latest thread: the thread and its run keep them. It goes once t-empty's workspace is
    // recorded in the background, so both commit in the same order.
    let started = Instant::now();
    while !Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|connection| {
            connection
                .prepare(
                    "SELECT 1 FROM orchestration_command_receipts \
                     WHERE command_id = 'l-empty:workspace'",
                )?
                .exists([])
        })
        .unwrap_or(false)
    {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "t-empty's workspace was not recorded"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut input = launch("l-options", "t-options", "p-main", true);
    input["modelSelection"]["options"] =
        json!([{ "id": "effort", "value": " high " }, { "id": "fastMode", "value": false }]);
    id += 1;
    let exit = call(&mut socket, id, LAUNCH, &input).await;
    replies.push(json!({ "step": "launch l-options", "exit": exit }));
    quiet(db, "t-options", 1).await;
    // The output of t-command's settled commands, folded through the terminal, and of an item
    // that is not a command.
    let commands: Vec<String> =
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .prepare(
                "SELECT turn_item_id FROM orchestration_v2_projection_turn_items \
                 WHERE thread_id = 't-command' AND type = 'command_execution' ORDER BY turn_item_id",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
    assert!(!commands.is_empty(), "the command scenario ran no command");
    for item in commands.iter().map(String::as_str).chain(["missing-item"]) {
        let mut socket = open(address).await;
        let payload = json!({ "threadId": "t-command", "itemId": item });
        start_stream(
            &mut socket,
            1,
            "orchestration.subscribeCommandOutput",
            &payload,
        )
        .await;
        let mut streamed = Streamed::default();
        collect(
            &mut socket,
            1,
            &mut streamed,
            |_| false,
            Duration::from_secs(5),
        )
        .await;
        // Both the frames and how the stream ended are compared.
        replies.push(json!({ "step": format!("command output of {item}"), "exit": { "frames": streamed.items, "exit": streamed.exit } }));
    }
    (replies, streams)
}

/// An `orchestration.launchThread` into the project's own folder.
fn launch(command: &str, thread: &str, project: &str, first: bool) -> Value {
    let mut input = json!({
        "commandId": command,
        "threadId": thread,
        "projectId": project,
        "title": format!("Launch {thread}"),
        "generateTitle": false,
        "modelSelection": { "instanceId": "devReplay", "model": "multi-turn" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "workspaceStrategy": { "type": "root" },
    });
    if first {
        input["initialMessage"] = json!({
            "messageId": format!("m-{thread}"),
            "text": format!("First message to {thread}"),
            "attachments": [],
        });
    }
    input
}

/// The commands that detach sessions: a rename, which only gives a live session the title, a
/// runtime mode change, a settle and an archive, each on a thread whose session is live, then a
/// delete of a thread with a live session and of the archived one.
fn detaches() -> Vec<(&'static str, &'static str, &'static str, Value)> {
    vec![
        (
            "d-rename",
            "thread.metadata.update",
            "t-show",
            json!({ "title": "Renamed show" }),
        ),
        (
            "d-runtime",
            "thread.runtime-mode.set",
            "t-todo",
            json!({ "runtimeMode": "approval-required" }),
        ),
        ("d-settle", "thread.settle", "t-command", json!({})),
        ("d-archive", "thread.archive", "t-multi", json!({})),
        ("d-delete-live", "thread.delete", "t-show", json!({})),
        ("d-delete-archived", "thread.delete", "t-multi", json!({})),
    ]
}

/// A stream's items as comparable text: the opening snapshot's events and each live event.
fn stream_lines(items: &[Value], root: &Path) -> Vec<String> {
    items
        .iter()
        .map(|item| comparable(&normalize(&item.to_string(), root)))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        turn_settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&upstream_address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    let exit = call(&mut socket, 1, "projects.mutate", &project).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    drop(socket);
    tokio::time::sleep(Duration::from_secs(1)).await;

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();
    let (own, own_address): (Arc<Own>, String) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &scratch));

    let started = Instant::now();
    let (upstream_replies, upstream_streams) = script(&upstream_address, &upstream_db).await;
    eprintln!(
        "upstream ran the script in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    let started = Instant::now();
    let (own_replies, own_streams) = script(&own_address, own.db.path()).await;
    eprintln!(
        "own mode ran the script in {:.1} s",
        started.elapsed().as_secs_f64()
    );

    let comparable_dump = |db: &Path| -> BTreeMap<String, Vec<String>> {
        dump(db, &root, None)
            .into_iter()
            .map(|(table, rows)| {
                // Upstream's event log maintenance marks where its next prune starts, on a timer
                // of its own; own mode has no maintenance yet.
                let mut rows: Vec<String> = rows
                    .iter()
                    .filter(|row| !row.contains(r#""projection_name":"event-log-prune-mark""#))
                    .map(|row| comparable(row))
                    .collect();
                rows.sort();
                (table, rows)
            })
            .collect()
    };
    let upstream_tables = comparable_dump(&upstream_db);
    let own_tables = comparable_dump(own.db.path());
    let mut differences = table_differences(&upstream_tables, &own_tables);
    let normalized = |replies: &[Value]| -> Vec<Value> {
        replies
            .iter()
            .map(|reply| normalize_value(reply, &root))
            .collect()
    };
    differences.extend(reply_differences(
        &normalized(&upstream_replies),
        &normalized(&own_replies),
    ));
    for (thread, items) in &upstream_streams {
        let upstream_lines = stream_lines(items, &root);
        let own_lines = stream_lines(&own_streams[thread], &root);
        std::fs::write(
            scratch.join(format!("{thread}.upstream.jsonl")),
            upstream_lines.join("\n"),
        )
        .unwrap();
        std::fs::write(
            scratch.join(format!("{thread}.own.jsonl")),
            own_lines.join("\n"),
        )
        .unwrap();
        if upstream_lines != own_lines {
            let at = upstream_lines
                .iter()
                .zip(&own_lines)
                .position(|(left, right)| left != right)
                .unwrap_or(upstream_lines.len().min(own_lines.len()));
            differences.push(format!(
                "{thread}'s stream differs at item {at} of {} and {}",
                upstream_lines.len(),
                own_lines.len()
            ));
        }
    }
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}

// ---- Measuring ----

fn millis(at: &str) -> f64 {
    at.parse::<jiff::Timestamp>().unwrap().as_millisecond() as f64
}

/// Each finished run of `threads`: milliseconds from its request to its first stored item from
/// the provider and to its end.
fn latencies(db: &Path, threads: &[String]) -> Vec<(f64, f64)> {
    let connection =
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut out = Vec::new();
    for thread in threads {
        let runs: Vec<(String, String, String)> = connection
            .prepare(
                "SELECT run_id, json_extract(payload_json, '$.requestedAt'), \
                 json_extract(payload_json, '$.completedAt') \
                 FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
            )
            .unwrap()
            .query_map([thread], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        for (run, requested, completed) in runs {
            let first: String = connection
                .query_row(
                    "SELECT MIN(occurred_at) FROM orchestration_events WHERE stream_id = ?1 \
                     AND json_extract(metadata_json, '$.runId') = ?2 AND command_id IS NULL \
                     AND event_type IN ('turn-item.updated', 'message.updated')",
                    [thread, &run],
                    |row| row.get(0),
                )
                .unwrap();
            let requested = millis(&requested);
            out.push((millis(&first) - requested, millis(&completed) - requested));
        }
    }
    out
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// One server's numbers: sequential turns, then several at once.
async fn measure_server(label: &str, address: &str, db: &Path) {
    let mut socket = open(address).await;
    let mut id = 5000;
    // A first turn warms the provider up; it is not counted.
    for (thread, scenario) in [("m-warm", "multi-turn")] {
        id += 1;
        call(&mut socket, id, DISPATCH, &create_thread(thread, scenario)).await;
        id += 1;
        call(&mut socket, id, DISPATCH, &message(thread, 0)).await;
        quiet(db, thread, 1).await;
    }
    let sequential: Vec<String> = (0..5).map(|round| format!("m-seq-{round}")).collect();
    for thread in &sequential {
        id += 1;
        call(
            &mut socket,
            id,
            DISPATCH,
            &create_thread(thread, "showcase"),
        )
        .await;
        id += 1;
        call(&mut socket, id, DISPATCH, &message(thread, 0)).await;
        quiet(db, thread, 1).await;
    }
    let numbers = latencies(db, &sequential);
    eprintln!(
        "{label}: one turn at a time: first item {:.0} ms, turn end {:.0} ms (medians of {})",
        median(numbers.iter().map(|(first, _)| *first).collect()),
        median(numbers.iter().map(|(_, end)| *end).collect()),
        numbers.len()
    );
    let concurrent: Vec<String> = (0..4).map(|index| format!("m-heavy-{index}")).collect();
    for thread in &concurrent {
        id += 1;
        call(
            &mut socket,
            id,
            DISPATCH,
            &create_thread(thread, "bench-heavy"),
        )
        .await;
    }
    let started = Instant::now();
    let sends = concurrent.iter().map(|thread| {
        let address = address.to_owned();
        let thread = thread.clone();
        tokio::spawn(async move {
            let mut socket = open(&address).await;
            call(&mut socket, 1, DISPATCH, &message(&thread, 0)).await
        })
    });
    for send in sends.collect::<Vec<_>>() {
        send.await.unwrap();
    }
    for thread in &concurrent {
        quiet(db, thread, 1).await;
    }
    let wall = started.elapsed().as_secs_f64() * 1000.0;
    let numbers = latencies(db, &concurrent);
    let events: i64 = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM orchestration_events WHERE stream_id LIKE 'm-heavy-%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    eprintln!(
        "{label}: 4 heavy turns at once: all done in {wall:.0} ms, first item {:.0} ms, turn end {:.0} ms (medians), {events} events stored",
        median(numbers.iter().map(|(first, _)| *first).collect()),
        median(numbers.iter().map(|(_, end)| *end).collect()),
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn measure() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        turn_settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&upstream_address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await["_tag"],
        "Success"
    );
    drop(socket);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();
    let (own, own_address): (Arc<Own>, String) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &scratch));

    measure_server("upstream", &upstream_address, &upstream_db).await;
    measure_server("own mode", &own_address, own.db.path()).await;
    eprintln!("resident memory: upstream {} KB", rss_kb(upstream.pid()));
    drop(upstream);
}

/// Own mode alone: a session whose turn ended is released once it stayed idle, its record
/// `stopped`, and the thread's next message opens it again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn idle_release() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let base = scratch.join("own");
    std::fs::create_dir_all(base.join("userdata")).unwrap();
    std::fs::write(
        base.join("userdata/settings.json"),
        turn_settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let (own, address): (Arc<Own>, String) = start_own(&base).await;
    own.attach_bridge(bridge_command(&node, &scratch));
    own.turns.set_session_idle_timeout(Duration::from_secs(1));
    let db = own.db.path().to_owned();
    let mut socket = open(&address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await["_tag"],
        "Success"
    );
    let exit = call(
        &mut socket,
        2,
        DISPATCH,
        &create_thread("t-idle", "multi-turn"),
    )
    .await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let session = |db: &Path| -> (String, i64) {
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .query_row(
                "SELECT status, (SELECT COUNT(*) FROM orchestration_events \
                   WHERE stream_id = 't-idle' AND event_type = 'provider-session.attached') \
                 FROM orchestration_v2_projection_provider_sessions WHERE thread_id = 't-idle'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap_or_default()
    };
    let wait_for = |status: &'static str, db: PathBuf| async move {
        let started = Instant::now();
        while session(&db).0 != status {
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the session never became {status}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };

    let exit = call(&mut socket, 3, DISPATCH, &message("t-idle", 0)).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    quiet(&db, "t-idle", 1).await;
    wait_for("stopped", db.clone()).await;
    assert_eq!(session(&db).1, 1);

    let exit = call(&mut socket, 4, DISPATCH, &message("t-idle", 1)).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    quiet(&db, "t-idle", 2).await;
    let completed: i64 =
        Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM orchestration_v2_projection_runs \
             WHERE thread_id = 't-idle' AND status = 'completed'",
                [],
                |row| row.get(0),
            )
            .unwrap();
    assert_eq!(
        completed, 2,
        "the second turn ran on the session opened again"
    );
    assert_eq!(session(&db).1, 2);
    wait_for("stopped", db.clone()).await;
}

/// Own mode alone: a launch that asks for a generated title keeps the one it was launched with,
/// as a generation that failed does, since own mode generates no titles yet; its run still
/// runs. A launch into a worktree of a project outside Git is refused before anything is
/// written.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn launch_titles() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let base = scratch.join("own");
    std::fs::create_dir_all(base.join("userdata")).unwrap();
    std::fs::write(
        base.join("userdata/settings.json"),
        turn_settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let (own, address): (Arc<Own>, String) = start_own(&base).await;
    own.attach_bridge(bridge_command(&node, &scratch));
    let db = own.db.path().to_owned();
    let mut socket = open(&address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await["_tag"],
        "Success"
    );

    let mut input = launch("l-title", "t-title", "p-main", true);
    input["generateTitle"] = json!(true);
    let exit = call(&mut socket, 2, LAUNCH, &input).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    assert!(
        exit.to_string()
            .contains(r#""titleRegeneration":{"requestId":"l-title""#),
        "{exit}"
    );
    quiet(&db, "t-title", 1).await;
    let (title, regeneration, run, effect): (String, Option<String>, String, String) =
        Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .query_row(
                "SELECT json_extract(thread.payload_json, '$.title'), \
                 json_extract(thread.payload_json, '$.titleRegeneration'), \
                 (SELECT status FROM orchestration_v2_projection_runs WHERE thread_id = 't-title'), \
                 (SELECT status FROM orchestration_v2_effect_outbox \
                   WHERE effect_id = 'effect:l-title:thread-title.generate') \
                 FROM orchestration_v2_projection_threads AS thread WHERE thread_id = 't-title'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
    assert_eq!(
        (title.as_str(), regeneration, run.as_str(), effect.as_str()),
        ("Launch t-title", None, "completed", "succeeded")
    );

    let mut input = launch("l-worktree", "t-worktree", "p-main", true);
    input["workspaceStrategy"] = json!({ "type": "worktree", "baseRef": "main" });
    let exit = call(&mut socket, 3, LAUNCH, &input).await;
    assert_ne!(exit["_tag"], "Success");
    assert!(
        exit.to_string().contains(r#"is not a Git repository."#),
        "{exit}"
    );
    let threads: i64 = Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM orchestration_v2_projection_threads WHERE thread_id = 't-worktree'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(threads, 0);
}
