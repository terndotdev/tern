//! Own mode's scheduled tasks against upstream's (`ScheduledTaskService`), with the dev Replay
//! agent for the turns their runs start.
//!
//! `differential` seeds a scratch upstream with a project and a thread, stops it, and writes
//! three tasks into its database as a server that was down would leave them: one due an hour ago,
//! a fixed-time one missed half an hour ago, and one still marked running. Own mode takes a copy,
//! then both start on their databases, so both catch up on start as upstream does: the due task
//! runs, the missed one is rescheduled with its notice, and the cut run is recorded interrupted.
//! The same script then saves, edits, switches and deletes tasks, runs one that launches a thread
//! and one bound to a thread twice (the second queues behind the first), runs one bound to that
//! thread in a fresh session, and saves a one-time task
//! a few seconds ahead, which the runner starts and removes once its turn completed. Answers,
//! every table and the task list are compared once every run settled.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_scheduled_tasks -- --ignored differential --nocapture
//! ```
//!
//! No clock is faked: the one-time task is saved six seconds ahead and the runner ticks every
//! five, so the script waits about ten seconds for it.

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use regex::Regex;
use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::{self, Own};
use tokio_tungstenite::tungstenite::Message;

use harness::replay::*;
use harness::*;

const UPSERT: &str = "scheduledTasks.upsert";

/// Values that differ between two runs of one turn: how long a plan step took.
static DURATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());

/// Fire times inside encoded ids (`scheduled-task%3A<id>%3A<millis>%3Amanual`).
static ENCODED_MILLIS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(%3A|%253A)1[789]\d{11}\b").unwrap());

/// Checkpoint refs name a hash of the thread id, which holds a launched thread's random part.
static CHECKPOINT_REF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(refs/t3/orchestration-v2/checkpoints/)[A-Za-z0-9_-]+").unwrap());

fn comparable(text: &str) -> String {
    let text = DURATION.replace_all(text, "${1}<ms>");
    let text = ENCODED_MILLIS.replace_all(&text, "${1}<millis>");
    CHECKPOINT_REF
        .replace_all(&text, "${1}<thread>")
        .into_owned()
}

/// Shell profiles that pin `PATH`, so a login shell the servers start finds no tool of the
/// developer's (`/etc/zprofile`'s `path_helper` adds Homebrew's).
fn pin_profiles(home: &Path, fakes: &Path) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::create_dir_all(fakes).unwrap();
    let line = format!("export PATH={}:/usr/bin:/bin\n", fakes.display());
    for profile in [
        ".zshenv",
        ".zprofile",
        ".zshrc",
        ".zlogin",
        ".bash_profile",
        ".profile",
        ".bashrc",
    ] {
        std::fs::write(home.join(profile), &line).unwrap();
    }
}

fn bridge_command(node: &Path, scratch: &Path) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    pin_profiles(&home, &scratch.join("fakes"));
    std::fs::create_dir_all(&tmp).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    let mut command = source_bridge(node)
        .env("HOME", &home)
        .env("PATH", path)
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    command
}

fn query(db: &Path, sql: &str) -> i64 {
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|connection| connection.query_row(sql, [], |row| row.get(0)))
        .unwrap_or(0)
}

/// Waits until `sql` counts `count`.
async fn until(db: &Path, what: &str, sql: &str, count: i64) {
    let started = Instant::now();
    while query(db, sql) != count {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "never had {what}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Waits until no run is under way or queued, no effect is left and no task runs.
async fn quiet(db: &Path) {
    let started = Instant::now();
    let mut calm = 0;
    while calm < 10 {
        let busy = query(
            db,
            "SELECT (SELECT COUNT(*) FROM orchestration_v2_projection_runs \
               WHERE status IN ('preparing', 'queued', 'starting', 'running')) \
             + (SELECT COUNT(*) FROM orchestration_v2_effect_outbox \
               WHERE status IN ('pending', 'running')) \
             + (SELECT COUNT(*) FROM scheduled_tasks WHERE last_run_status = 'running')",
        );
        calm = if busy == 0 { calm + 1 } else { 0 };
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "the threads did not settle"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn iso_in(seconds: i64) -> String {
    jiff::Timestamp::now()
        .checked_add(jiff::SignedDuration::from_secs(seconds))
        .unwrap()
        .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// A task as the composer saves it, on the Replay agent.
fn task(command_id: &str, fields: Value) -> Value {
    let mut input = json!({
        "commandId": command_id,
        "title": format!("Task {command_id}"),
        "prompt": format!("Prompt of {command_id}"),
        "enabled": true,
        "schedule": { "type": "interval", "everyMs": 3_600_000 },
        "projectId": "p-main",
        "workspaceStrategy": { "type": "root" },
        "modelSelection": { "instanceId": "devReplay", "model": "todo-list" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
    });
    for (key, value) in fields.as_object().unwrap() {
        input[key] = value.clone();
    }
    input
}

/// Rows a server that was down leaves: due an hour ago, a fixed-time run missed half an hour
/// ago, and a run cut while it was marked running.
fn seed_rows(db: &Path) {
    let connection = Connection::open(db).unwrap();
    let insert = |id: &str, schedule: Value, next: &str, status: &str, last: Option<&str>| {
        connection
            .execute(
                "INSERT INTO scheduled_tasks (task_id, title, prompt, enabled, schedule_json, \
                 project_id, thread_id, workspace_strategy_json, model_selection_json, \
                 runtime_mode, interaction_mode, created_by, creation_source, created_at, \
                 updated_at, next_run_at, last_run_at, last_run_status, last_run_error, \
                 run_count, thread_mode) VALUES (?1, ?2, ?3, 1, ?4, 'p-main', NULL, \
                 '{\"type\":\"root\"}', \
                 '{\"instanceId\":\"devReplay\",\"model\":\"todo-list\"}', 'full-access', \
                 'default', 'user', 'web', ?5, ?5, ?6, ?7, ?8, NULL, 0, 'new_thread')",
                rusqlite::params![
                    id,
                    format!("Seeded {id}"),
                    format!("Prompt of {id}"),
                    schedule.to_string(),
                    iso_in(-7200),
                    next,
                    last,
                    status,
                ],
            )
            .unwrap();
    };
    insert(
        "seed-due",
        json!({ "type": "interval", "everyMs": 3_600_000 }),
        &iso_in(-3600),
        "never",
        None,
    );
    insert(
        "seed-missed",
        json!({ "type": "fixed_time", "timeOfDay": "03:00" }),
        &iso_in(-1800),
        "never",
        None,
    );
    insert(
        "seed-cut",
        json!({ "type": "interval", "everyMs": 3_600_000 }),
        &iso_in(1800),
        "running",
        Some(&iso_in(-600)),
    );
}

/// The first element of `scheduledTasks.subscribe`.
async fn subscribed(socket: &mut Socket, id: u64) -> Value {
    let request = json!({ "_tag": "Request", "id": id.to_string(), "tag": "scheduledTasks.subscribe", "payload": {}, "headers": [] });
    socket
        .send(Message::text(request.to_string()))
        .await
        .unwrap();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(30), socket.next())
            .await
            .expect("a chunk in time")
            .unwrap()
            .unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        let value: Value = serde_json::from_str(&text).unwrap();
        for message in value.as_array().cloned().unwrap_or_else(|| vec![value]) {
            if message["_tag"] == "Chunk" && message["requestId"] == id.to_string().as_str() {
                let interrupt = json!({ "_tag": "Interrupt", "requestId": id.to_string() });
                socket
                    .send(Message::text(interrupt.to_string()))
                    .await
                    .unwrap();
                return message["values"][0].clone();
            }
        }
    }
}

async fn script(address: &str, db: &Path) -> (Vec<Value>, Value) {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let mut id = 0;
    let mut send = async |socket: &mut Socket, step: &str, method: &str, payload: Value| {
        id += 1;
        let exit = call(socket, id, method, &payload).await;
        json!({ "step": step, "exit": exit })
    };
    // The catch-up on start: the due task's run settles first.
    until(
        db,
        "the due task's run",
        "SELECT COUNT(*) FROM scheduled_tasks WHERE task_id = 'seed-due' AND run_count = 1",
        1,
    )
    .await;
    quiet(db).await;

    let steps = [
        ("save hourly", task("c-hourly", json!({}))),
        (
            "save a past time",
            task(
                "c-past",
                json!({ "schedule": { "type": "once", "runAt": "2020-01-01T00:00:00+09:00" } }),
            ),
        ),
        (
            "save weekly",
            task(
                "c-weekly",
                json!({ "enabled": false, "schedule": { "type": "fixed_time", "timeOfDay": " 9:30 ", "weekdays": [1, 3] } }),
            ),
        ),
        (
            "save bound",
            task("c-bound", json!({ "threadId": "t-bound" })),
        ),
        (
            "save bound fresh",
            task(
                "c-fresh",
                json!({ "threadId": "t-bound", "threadMode": "fresh_session" }),
            ),
        ),
        (
            "save a missing thread",
            task("c-missing", json!({ "threadId": "t-missing" })),
        ),
        (
            "save a worktree outside Git",
            task(
                "c-worktree",
                json!({ "enabled": false, "workspaceStrategy": { "type": "worktree", "baseRef": "main" } }),
            ),
        ),
        (
            "edit weekly",
            task(
                "c-other",
                json!({ "id": "scheduled-task:c-weekly", "requireExisting": true, "title": "Weekly review", "enabled": false, "schedule": { "type": "fixed_time", "timeOfDay": "09:30", "weekdays": [3, 1] } }),
            ),
        ),
        (
            "edit a deleted task",
            task(
                "c-other",
                json!({ "id": "scheduled-task:gone", "requireExisting": true }),
            ),
        ),
    ];
    for (step, payload) in steps {
        replies.push(send(&mut socket, step, UPSERT, payload).await);
    }
    for (step, enabled) in [("pause hourly", false), ("resume hourly", true)] {
        replies.push(
            send(
                &mut socket,
                step,
                "scheduledTasks.setEnabled",
                json!({ "id": "scheduled-task:c-hourly", "enabled": enabled }),
            )
            .await,
        );
    }
    replies.push(
        send(
            &mut socket,
            "run a missing task",
            "scheduledTasks.runNow",
            json!({ "id": "scheduled-task:gone" }),
        )
        .await,
    );
    replies.push(
        send(
            &mut socket,
            "run hourly",
            "scheduledTasks.runNow",
            json!({ "id": "scheduled-task:c-hourly" }),
        )
        .await,
    );
    quiet(db).await;
    // The second run queues behind the first, as a turn of its own.
    for step in ["run bound", "run bound again"] {
        replies.push(
            send(
                &mut socket,
                step,
                "scheduledTasks.runNow",
                json!({ "id": "scheduled-task:c-bound" }),
            )
            .await,
        );
    }
    quiet(db).await;
    // A fresh-session run starts a new conversation on the bound thread.
    replies.push(
        send(
            &mut socket,
            "run bound fresh",
            "scheduledTasks.runNow",
            json!({ "id": "scheduled-task:c-fresh" }),
        )
        .await,
    );
    quiet(db).await;
    replies.push(
        send(
            &mut socket,
            "save soon",
            UPSERT,
            task(
                "c-soon",
                json!({ "schedule": { "type": "once", "runAt": iso_in(6) } }),
            ),
        )
        .await,
    );
    // The runner starts it, and its completed turn spends it.
    until(
        db,
        "the one-time task's run",
        "SELECT COUNT(*) FROM orchestration_v2_projection_messages \
         WHERE json_extract(payload_json, '$.scheduledTaskId') = 'scheduled-task:c-soon'",
        1,
    )
    .await;
    quiet(db).await;
    until(
        db,
        "the spent one-time task removed",
        "SELECT COUNT(*) FROM scheduled_tasks WHERE task_id = 'scheduled-task:c-soon'",
        0,
    )
    .await;
    replies.push(
        send(
            &mut socket,
            "delete weekly",
            "scheduledTasks.delete",
            json!({ "id": "scheduled-task:c-weekly" }),
        )
        .await,
    );
    id += 1;
    let list = subscribed(&mut socket, id).await;
    (replies, list)
}

#[tokio::test]
#[ignore = "needs Node and an installed upstream checkout"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    pin_profiles(&scratch.join("upstream-home"), &scratch.join("fakes"));
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    let mut settings = settings(&node, &checkout);
    settings["responseStreamingMode"] = json!("turn");
    std::fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();
    let env = [(
        "PATH",
        format!("{}:/usr/bin:/bin", scratch.join("fakes").display()),
    )];

    // The project and the bound thread, then the server goes down.
    let upstream = start_upstream_with(&checkout, &node, &scratch, &env);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    let exit = call(&mut socket, 1, "projects.mutate", &project).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let exit = call(
        &mut socket,
        2,
        "orchestration.dispatchCommand",
        &create_thread("t-bound", "multi-turn"),
    )
    .await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    drop(socket);
    tokio::time::sleep(Duration::from_secs(1)).await;
    drop(upstream);
    seed_rows(&upstream_db);

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    std::fs::copy(
        userdata.join("settings.json"),
        own_base.join("userdata/settings.json"),
    )
    .unwrap();

    let upstream = start_upstream_with(&checkout, &node, &scratch, &env);
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let (own, own_address): (Arc<Own>, String) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &scratch));
    own.recover(own::turns::recovery::Trigger::Startup).await;
    own.run_scheduled_tasks();

    let started = Instant::now();
    let (upstream_replies, upstream_list) = script(&upstream_address, &upstream_db).await;
    eprintln!(
        "upstream ran the script in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    let started = Instant::now();
    let (own_replies, own_list) = script(&own_address, own.db.path()).await;
    eprintln!(
        "own mode ran the script in {:.1} s",
        started.elapsed().as_secs_f64()
    );

    let comparable_dump = |db: &Path| -> BTreeMap<String, Vec<String>> {
        dump(db, &root, None)
            .into_iter()
            .map(|(table, rows)| {
                // Upstream's event log maintenance marks where its next prune starts on a timer.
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
    let mut differences = table_differences(
        &comparable_dump(&upstream_db),
        &comparable_dump(own.db.path()),
    );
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
    // Both list the newest first, and tasks created within one millisecond of each other by
    // their ids; whether two were depends on timing, so the lists compare in id order.
    let by_id = |list: &Value| {
        let mut list = list.clone();
        if let Some(tasks) = list["tasks"].as_array_mut() {
            tasks.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        }
        list
    };
    let (upstream_list, own_list) = (
        normalize_value(&by_id(&upstream_list), &root),
        normalize_value(&by_id(&own_list), &root),
    );
    if !same_text(&upstream_list, &own_list) {
        differences.push(format!(
            "the task lists differ: upstream {upstream_list}, own mode {own_list}"
        ));
    }
    std::fs::write(
        scratch.join("replies.json"),
        serde_json::to_string_pretty(&json!({
            "upstream": normalized(&upstream_replies),
            "own": normalized(&own_replies),
        }))
        .unwrap(),
    )
    .unwrap();
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
