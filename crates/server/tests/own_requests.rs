//! Own mode's runtime requests, queued turns and Stop against upstream's: turns of the dev Replay
//! agent that wait on an approval or a question, answered, declined or stopped, with messages
//! queued behind them, edited, cancelled, started and resumed, a thread archived with queued
//! messages, and one deleted while its turn waits, compared table by table, answer by answer,
//! item by item of `orchestration.subscribeThread`, and by the thread's shell each time a request
//! waits.
//!
//! A turn that waits on the user is where both servers hold still, so every command lands at the
//! same point of its turn whatever the timing. `differential` starts a scratch upstream server
//! whose only provider is the Replay agent, copies the database once the project exists, runs
//! the same script through both, and compares:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_requests -- --ignored differential --nocapture
//! ```
//!
//! There is no recorded replay: a turn needs the Replay agent, which needs Node and upstream.

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::Own;

use harness::replay::*;
use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const SHELL: &str = "orchestration.subscribeShell";

fn read_only(db: &Path) -> Connection {
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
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

/// Waits until the thread has a pending runtime request other than the ones answered, with its
/// card waiting, and returns its id. The request's node, the request and its card land in that
/// order, each written on its own, and with the card the turn holds still until it is answered.
async fn pending(db: &Path, thread: &str, answered: &[String]) -> String {
    let started = Instant::now();
    loop {
        let found: Option<String> = read_only(db)
            .query_row(
                "SELECT runtime_request_id FROM orchestration_v2_projection_runtime_requests r \
                 WHERE thread_id = ?1 AND status = 'pending' \
                 AND runtime_request_id NOT IN (SELECT value FROM json_each(?2)) \
                 AND EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items i \
                   WHERE i.thread_id = r.thread_id AND i.status = 'waiting' \
                   AND json_extract(i.payload_json, '$.requestId') = r.runtime_request_id) \
                 ORDER BY created_at LIMIT 1",
                rusqlite::params![thread, serde_json::to_string(answered).unwrap()],
                |row| row.get(0),
            )
            .optional()
            .unwrap();
        if let Some(found) = found {
            return found;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "{thread} asked nothing"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The thread's shell in a `subscribeShell` snapshot, as a client sees it while a request waits.
async fn shell_of(address: &str, thread: &str) -> Value {
    let mut socket = open(address).await;
    let mut streamed = Streamed::default();
    start_stream(
        &mut socket,
        1,
        SHELL,
        &json!({ "requestCompletionMarker": true }),
    )
    .await;
    collect(
        &mut socket,
        1,
        &mut streamed,
        |items| items.iter().any(|item| item["kind"] == "synchronized"),
        Duration::from_secs(20),
    )
    .await;
    streamed
        .items
        .first()
        .and_then(|item| item["snapshot"]["threads"].as_array())
        .and_then(|threads| threads.iter().find(|shell| shell["id"] == thread))
        .cloned()
        .unwrap_or(Value::Null)
}

/// Waits until no run of the thread is under way or queued to start, and its effects ran.
async fn idle(db: &Path, thread: &str) {
    let started = Instant::now();
    loop {
        let busy: i64 = read_only(db)
            .query_row(
                "SELECT (SELECT COUNT(*) FROM orchestration_v2_projection_runs \
                   WHERE thread_id = ?1 AND (status IN ('preparing', 'starting', 'running', 'waiting') \
                   OR (status = 'queued' AND COALESCE(json_extract(payload_json, '$.queueHeld'), 0) = 0))) \
                 + (SELECT COUNT(*) FROM orchestration_v2_effect_outbox \
                   WHERE thread_id = ?1 AND status IN ('pending', 'running'))",
                [thread],
                |row| row.get(0),
            )
            .unwrap_or(1);
        if busy == 0 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "{thread} did not go idle"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The run a message started or queued.
fn run_of(db: &Path, message: &str) -> String {
    read_only(db)
        .query_row(
            "SELECT run_id FROM orchestration_v2_projection_runs \
             WHERE json_extract(payload_json, '$.userMessageId') = ?1",
            [message],
            |row| row.get(0),
        )
        .unwrap()
}

/// A message to the thread, sent as tern's composer sends it in `mode`.
fn send(thread: &str, index: usize, mode: &str) -> Value {
    let mut payload = message(thread, index);
    match mode {
        "queue" => {
            payload["dispatchMode"] = json!({ "type": "queue_after_active" });
            payload.as_object_mut().unwrap().remove("deliveryIntent");
        }
        "steer" => payload["deliveryIntent"] = json!("steer"),
        _ => {}
    }
    payload
}

fn command(kind: &str, id: &str, thread: &str, fields: Value) -> Value {
    let mut payload = json!({ "type": kind, "commandId": id, "threadId": thread });
    for (key, value) in fields.as_object().unwrap() {
        payload[key] = value.clone();
    }
    payload
}

/// One script step.
enum Step {
    /// Sends a command and keeps its answer.
    Dispatch(&'static str, Value),
    /// Answers the thread's next pending request.
    Respond(&'static str, Value),
    /// Answers the request answered last again.
    RespondAgain(&'static str, Value),
    /// A queued-run command on the run of a message.
    OnRun(&'static str, &'static str, &'static str, Value),
    /// Waits for a pending request.
    Pending,
    /// Waits until nothing runs.
    Idle,
}

fn steps(thread: &'static str) -> Vec<Step> {
    use Step::*;
    let to = |index: usize, mode: &str| send(thread, index, mode);
    match thread {
        // Answered: a turn waits on its approval while two messages queue behind it, one of them
        // edited. Accepting lets the turn end and the first queued message start, which asks
        // again; the answered request is answered again once that one waits, where both servers
        // hold still; declining ends that turn and starts the edited one, which Stop ends.
        "r-approve" => vec![
            Dispatch("m0", to(0, "auto")),
            Pending,
            Dispatch("m1 auto while running", to(1, "auto")),
            Dispatch("m2 queued", to(2, "queue")),
            OnRun(
                "queued-run.edit",
                "edit m2",
                "m-r-approve-2",
                json!({ "text": "Edited message 2" }),
            ),
            Respond("accept", json!({ "decision": "accept" })),
            Pending,
            RespondAgain("accept again", json!({ "decision": "accept" })),
            Respond("decline", json!({ "decision": "decline" })),
            Pending,
            Dispatch(
                "stop",
                command("thread.stop", "c-r-approve-stop", thread, json!({})),
            ),
            Idle,
        ],
        // A question answered.
        "r-question" => vec![
            Dispatch("m0", to(0, "auto")),
            Pending,
            Respond(
                "answer",
                json!({ "answers": { "schema_vs_ui_flexibility": "Strict schemas (Recommended)" } }),
            ),
            Idle,
        ],
        // Stop holds the queue: a queued message cancelled, Stop, a held message started by
        // hand, Stop again, a message to the idle thread, one queued behind it and held by
        // another Stop, the queue resumed, and a Stop with nothing under way.
        "r-stop" => vec![
            Dispatch("m0", to(0, "auto")),
            Pending,
            Dispatch("m1 queued", to(1, "queue")),
            Dispatch("m2 queued", to(2, "queue")),
            OnRun("queued-run.cancel", "cancel m2", "m-r-stop-2", json!({})),
            Dispatch(
                "stop 1",
                command("thread.stop", "c-r-stop-1", thread, json!({})),
            ),
            Idle,
            OnRun("queued-run.start", "start m1", "m-r-stop-1", json!({})),
            Pending,
            Dispatch(
                "stop 2",
                command("thread.stop", "c-r-stop-2", thread, json!({})),
            ),
            Idle,
            Dispatch("m3 to the idle thread", to(3, "auto")),
            Pending,
            Dispatch("m4 queued", to(4, "queue")),
            Dispatch(
                "stop 3",
                command("thread.stop", "c-r-stop-3", thread, json!({})),
            ),
            Idle,
            Dispatch(
                "resume",
                command("queue.resume", "c-r-stop-resume", thread, json!({})),
            ),
            Pending,
            Dispatch(
                "stop 4",
                command("thread.stop", "c-r-stop-4", thread, json!({})),
            ),
            Idle,
            Dispatch(
                "stop idle",
                command("thread.stop", "c-r-stop-idle", thread, json!({})),
            ),
            Dispatch(
                "respond to a missing request",
                command(
                    "runtime-request.respond",
                    "c-r-stop-missing",
                    thread,
                    json!({ "requestId": "missing-request", "decision": "accept" }),
                ),
            ),
        ],
        // Archiving cancels the messages a Stop held in the queue and detaches the session.
        "r-archive" => vec![
            Dispatch("m0", to(0, "auto")),
            Pending,
            Dispatch("m1 queued", to(1, "queue")),
            Dispatch("m2 queued", to(2, "queue")),
            Dispatch(
                "stop",
                command("thread.stop", "c-r-archive-stop", thread, json!({})),
            ),
            Idle,
            Dispatch(
                "archive",
                command("thread.archive", "c-r-archive", thread, json!({})),
            ),
            Idle,
        ],
        // Deleting a thread whose turn waits on an approval, with a message queued behind it,
        // cancels both and the question.
        "r-delete" => vec![
            Dispatch("m0", to(0, "auto")),
            Pending,
            Dispatch("m1 queued", to(1, "queue")),
            Dispatch(
                "delete",
                command("thread.delete", "c-r-delete", thread, json!({})),
            ),
            Idle,
        ],
        _ => unreachable!(),
    }
}

const THREADS: &[(&str, &str)] = &[
    ("r-approve", "approval"),
    ("r-question", "question"),
    ("r-stop", "approval"),
    ("r-archive", "approval"),
    ("r-delete", "approval"),
];

/// Runs the script: each thread created, then its steps. Each thread's `subscribeThread` stream
/// is read from its creation on.
async fn script(address: &str, db: &Path) -> (Vec<Value>, BTreeMap<String, Vec<Value>>) {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let mut streams = BTreeMap::new();
    let mut id = 100;
    for (thread, scenario) in THREADS {
        id += 1;
        let exit = call(&mut socket, id, DISPATCH, &create_thread(thread, scenario)).await;
        replies.push(json!({ "step": format!("create {thread}"), "exit": exit }));
        let watcher = watch_thread(address, thread).await;
        let mut answered: Vec<String> = Vec::new();
        let mut respond_index = 0;
        for step in steps(thread) {
            id += 1;
            let (name, payload) = match step {
                Step::Pending => {
                    pending(db, thread, &answered).await;
                    let shell = shell_of(address, thread).await;
                    replies.push(json!({ "step": format!("{thread}: shell"), "shell": shell }));
                    continue;
                }
                Step::Idle => {
                    idle(db, thread).await;
                    continue;
                }
                Step::Dispatch(name, payload) => (name.to_owned(), payload),
                Step::Respond(name, fields) => {
                    let request = pending(db, thread, &answered).await;
                    answered.push(request.clone());
                    respond_index += 1;
                    let mut fields = fields;
                    fields["requestId"] = json!(request);
                    (
                        name.to_owned(),
                        command(
                            "runtime-request.respond",
                            &format!("c-{thread}-respond-{respond_index}"),
                            thread,
                            fields,
                        ),
                    )
                }
                Step::RespondAgain(name, fields) => {
                    let mut fields = fields;
                    fields["requestId"] = json!(answered.last().unwrap());
                    (
                        name.to_owned(),
                        command(
                            "runtime-request.respond",
                            &format!("c-{thread}-respond-again"),
                            thread,
                            fields,
                        ),
                    )
                }
                Step::OnRun(kind, name, message, fields) => {
                    let run = run_of(db, message);
                    let mut fields = fields;
                    fields["runId"] = json!(run);
                    (
                        name.to_owned(),
                        command(
                            kind,
                            &format!("c-{thread}-{}", name.replace(' ', "-")),
                            thread,
                            fields,
                        ),
                    )
                }
            };
            let exit = call(&mut socket, id, DISPATCH, &payload).await;
            replies.push(json!({ "step": format!("{thread}: {name}"), "exit": exit }));
            // Let the command's effects and reactions land before the next step.
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        idle(db, thread).await;
        let streamed = watcher.finish(db).await;
        streams.insert((*thread).to_owned(), streamed.items);
    }
    (replies, streams)
}

fn stream_lines(items: &[Value], root: &Path) -> Vec<String> {
    items
        .iter()
        .map(|item| normalize(&item.to_string(), root))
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
    let mut turn_settings = settings(&node, &checkout);
    turn_settings["responseStreamingMode"] = json!("turn");
    std::fs::write(userdata.join("settings.json"), turn_settings.to_string()).unwrap();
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
    if std::env::var_os("TERN_UPSTREAM_ONLY").is_some() {
        // Records what upstream does, for porting.
        std::fs::write(
            scratch.join("upstream-tables.json"),
            serde_json::to_string_pretty(&dump(&upstream_db, &root, None)).unwrap(),
        )
        .unwrap();
        std::fs::write(
            scratch.join("replies.json"),
            serde_json::to_string_pretty(&upstream_replies).unwrap(),
        )
        .unwrap();
        for (thread, items) in &upstream_streams {
            std::fs::write(
                scratch.join(format!("{thread}.upstream.jsonl")),
                stream_lines(items, &root).join("\n"),
            )
            .unwrap();
        }
        return;
    }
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
                let mut rows: Vec<String> = rows
                    .into_iter()
                    .filter(|row| !row.contains(r#""projection_name":"event-log-prune-mark""#))
                    .collect();
                rows.sort();
                (table, rows)
            })
            .collect()
    };
    let upstream_tables = comparable_dump(&upstream_db);
    let own_tables = comparable_dump(own.db.path());
    std::fs::write(
        scratch.join("upstream-tables.json"),
        serde_json::to_string_pretty(&upstream_tables).unwrap(),
    )
    .unwrap();
    std::fs::write(
        scratch.join("own-tables.json"),
        serde_json::to_string_pretty(&own_tables).unwrap(),
    )
    .unwrap();
    let mut differences = table_differences(&upstream_tables, &own_tables);
    let normalized = |replies: &[Value]| -> Vec<Value> {
        replies
            .iter()
            .map(|reply| normalize_value(reply, &root))
            .collect()
    };
    std::fs::write(
        scratch.join("replies.json"),
        serde_json::to_string_pretty(&json!({
            "upstream": normalized(&upstream_replies),
            "own": normalized(&own_replies),
        }))
        .unwrap(),
    )
    .unwrap();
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
    std::fs::write(scratch.join("differences.txt"), differences.join("\n")).unwrap();
    eprintln!("{} differences", differences.len());
    for difference in differences.iter().take(80) {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
