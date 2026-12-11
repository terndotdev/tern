//! Own mode's `limitRecovery` metadata commands, snooze updates, auto-arming, and reset-time
//! resume (`UsageLimitRecoveryWorker`, `usageLimitContinuationOfRunId`) against upstream's,
//! compared table by table and answer by answer.
//!
//! The usage limits come from `fixtures/fake-claude.mjs`, a stand-in for the Claude Code CLI that
//! upstream's Claude adapter drives through the Agent SDK and own mode's Claude adapter through
//! its Node pipe: a prompt that says LIMIT fails on Claude's usage limit. Its reset time is
//! written into the failure, as the providers that report one do. No model runs.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_limit_recovery -- --ignored differential --nocapture
//! ```

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::{self, Own};

use harness::replay::*;
use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const CLAUDE: &str = "claudeFake";
const AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake-claude.mjs"
);
const FUTURE: &str = "2099-01-01T00:00:00.000Z";

static DURATION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());
static ENCODED_MILLIS: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"%3A1[789]\d{11}").unwrap());

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_millis() as i64
}

fn iso(millis: i64) -> String {
    jiff::Timestamp::from_millisecond(millis)
        .expect("timestamp in range")
        .to_string()
}

fn query(db: &Path, sql: &str) -> i64 {
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|connection| connection.query_row(sql, [], |row| row.get(0)))
        .unwrap_or(0)
}

async fn until(db: &Path, what: &str, sql: &str) {
    let started = Instant::now();
    while query(db, sql) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "never had {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn quiet(db: &Path) {
    let started = Instant::now();
    let mut calm = 0;
    while calm < 5 {
        let busy = query(
            db,
            "SELECT (SELECT COUNT(*) FROM orchestration_v2_projection_runs \
               WHERE status IN ('preparing', 'starting', 'running')) \
             + (SELECT COUNT(*) FROM orchestration_v2_effect_outbox WHERE status IN ('pending', 'running'))",
        );
        calm = if busy == 0 { calm + 1 } else { 0 };
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "the threads did not settle"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn reset_at(db: &Path, thread: &str, reset_at: &str) {
    let connection = Connection::open(db).unwrap();
    connection.busy_timeout(Duration::from_secs(10)).unwrap();
    let changed = connection
        .execute(
            "UPDATE orchestration_v2_projection_turn_items \
             SET payload_json = json_set(payload_json, '$.failure.resetAt', ?2) \
             WHERE thread_id = ?1 AND type = 'error' \
               AND json_extract(payload_json, '$.failure.class') = 'usage_limit'",
            rusqlite::params![thread, reset_at],
        )
        .unwrap();
    assert!(changed > 0, "{thread} failed on a usage limit");
}

fn create_claude_thread(thread: &str) -> Value {
    let mut command = create_thread(thread, "default");
    command["modelSelection"] = json!({ "instanceId": CLAUDE, "model": "claude-sonnet-4-6" });
    command
}

/// A message whose turn fails on Claude's usage limit.
fn limited(thread: &str, index: usize) -> Value {
    let mut command = message(thread, index);
    command["text"] = json!(format!("Message {index} to {thread}. LIMIT"));
    command
}

fn metadata_update(thread: &str, command_id: &str, limit_recovery: Value) -> Value {
    json!({
        "type": "thread.metadata.update",
        "commandId": command_id,
        "threadId": thread,
        "limitRecovery": limit_recovery,
    })
}

async fn script(address: &str, db: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let mut id = 0;
    let mut send_method = async |socket: &mut Socket, step: &str, method: &str, payload: Value| {
        id += 1;
        let exit = call(socket, id, method, &payload).await;
        json!({ "step": step, "exit": exit })
    };

    // Part A: `thread.metadata.update` `limitRecovery` validation and application.
    replies.push(
        send_method(
            &mut socket,
            "create t-manual",
            DISPATCH,
            create_claude_thread("t-manual"),
        )
        .await,
    );
    replies.push(
        send_method(
            &mut socket,
            "message t-manual",
            DISPATCH,
            limited("t-manual", 0),
        )
        .await,
    );
    quiet(db).await;

    // Missing resetAt on failure refuses with provider limit changed.
    replies.push(
        send_method(
            &mut socket,
            "reject missing resetAt",
            DISPATCH,
            metadata_update(
                "t-manual",
                "c-missing-reset",
                json!({
                    "runId": "run:thread:t-manual:ordinal:1",
                    "resetAt": FUTURE,
                    "autoResume": true,
                    "snooze": true,
                }),
            ),
        )
        .await,
    );

    reset_at(db, "t-manual", FUTURE);

    // Wrong runId refuses.
    replies.push(
        send_method(
            &mut socket,
            "reject wrong runId",
            DISPATCH,
            metadata_update(
                "t-manual",
                "c-wrong-run",
                json!({
                    "runId": "run:thread:t-manual:ordinal:99",
                    "resetAt": FUTURE,
                    "autoResume": true,
                }),
            ),
        )
        .await,
    );

    // Arm with autoResume and snooze: stamps requestId and sets snoozedUntil/snoozedAt.
    replies.push(
        send_method(
            &mut socket,
            "arm with snooze",
            DISPATCH,
            metadata_update(
                "t-manual",
                "c-arm-snooze",
                json!({
                    "runId": "run:thread:t-manual:ordinal:1",
                    "resetAt": FUTURE,
                    "autoResume": true,
                    "snooze": true,
                }),
            ),
        )
        .await,
    );

    // Disarm autoResume & pass snooze=false: keeps snoozedUntil, updates limitRecovery.
    replies.push(
        send_method(
            &mut socket,
            "disarm keep snooze",
            DISPATCH,
            metadata_update(
                "t-manual",
                "c-disarm",
                json!({
                    "runId": "run:thread:t-manual:ordinal:1",
                    "resetAt": FUTURE,
                    "autoResume": false,
                    "snooze": false,
                }),
            ),
        )
        .await,
    );

    // Clear with limitRecovery: null -> clears limitRecovery and snooze, sets lastSnoozeWakeAt.
    replies.push(
        send_method(
            &mut socket,
            "clear limitRecovery",
            DISPATCH,
            metadata_update("t-manual", "c-clear", Value::Null),
        )
        .await,
    );

    // Past reset refusal and settled thread refusal.
    replies.push(
        send_method(
            &mut socket,
            "create t-past-err",
            DISPATCH,
            create_claude_thread("t-past-err"),
        )
        .await,
    );
    replies.push(
        send_method(
            &mut socket,
            "message t-past-err",
            DISPATCH,
            limited("t-past-err", 0),
        )
        .await,
    );
    quiet(db).await;
    let passed_reset = iso(now_millis() + 500);
    reset_at(db, "t-past-err", &passed_reset);
    tokio::time::sleep(Duration::from_millis(900)).await;
    replies.push(
        send_method(
            &mut socket,
            "reject snooze past reset",
            DISPATCH,
            metadata_update(
                "t-past-err",
                "c-past-snooze",
                json!({
                    "runId": "run:thread:t-past-err:ordinal:1",
                    "resetAt": passed_reset,
                    "autoResume": false,
                    "snooze": true,
                }),
            ),
        )
        .await,
    );
    replies.push(
        send_method(
            &mut socket,
            "settle t-past-err",
            DISPATCH,
            json!({
                "type": "thread.settle",
                "commandId": "c-settle-past-err",
                "threadId": "t-past-err",
            }),
        )
        .await,
    );
    replies.push(
        send_method(
            &mut socket,
            "reject settled thread",
            DISPATCH,
            metadata_update(
                "t-past-err",
                "c-settled-arm",
                json!({
                    "runId": "run:thread:t-past-err:ordinal:1",
                    "resetAt": passed_reset,
                    "autoResume": true,
                }),
            ),
        )
        .await,
    );

    // Part B: UsageLimitRecoveryWorker auto-arms and auto-resumes when reset expires.
    replies.push(
        send_method(
            &mut socket,
            "create t-auto",
            DISPATCH,
            create_claude_thread("t-auto"),
        )
        .await,
    );
    replies.push(
        send_method(
            &mut socket,
            "message t-auto",
            DISPATCH,
            limited("t-auto", 0),
        )
        .await,
    );
    quiet(db).await;
    // Settle t-manual so only t-auto exercises auto-arm + near-future reset resume cleanly.
    replies.push(
        send_method(
            &mut socket,
            "settle t-manual",
            DISPATCH,
            json!({
                "type": "thread.settle",
                "commandId": "c-settle-manual",
                "threadId": "t-manual",
            }),
        )
        .await,
    );

    let near_reset = iso(now_millis() + 12_000);
    reset_at(db, "t-auto", &near_reset);
    let mut settings_reply = send_method(
        &mut socket,
        "enable limit recovery settings",
        "server.updateSettings",
        json!({
            "patch": {
                "autoResumeLimitedThreads": true,
                "snoozeLimitedThreads": true,
            }
        }),
    )
    .await;
    if let Some(value) = settings_reply["exit"].get_mut("value") {
        *value = json!({
            "autoResumeLimitedThreads": value["autoResumeLimitedThreads"],
            "snoozeLimitedThreads": value["snoozeLimitedThreads"],
        });
    }
    replies.push(settings_reply);

    until(
        db,
        "t-auto limitRecovery auto-armed with snooze",
        "SELECT COUNT(*) FROM orchestration_v2_projection_threads \
         WHERE thread_id = 't-auto' \
           AND json_extract(payload_json, '$.limitRecovery.runId') = 'run:thread:t-auto:ordinal:1' \
           AND json_extract(payload_json, '$.limitRecovery.autoResume') = 1 \
           AND json_extract(payload_json, '$.snoozedUntil') IS NOT NULL",
    )
    .await;

    until(
        db,
        "t-auto auto-resumed run ordinal 2",
        "SELECT COUNT(*) FROM orchestration_v2_projection_runs \
         WHERE thread_id = 't-auto' AND ordinal = 2",
    )
    .await;
    quiet(db).await;

    replies
}

/// The fake Claude Code, as the Claude instance's binary.
fn agent_command(scratch: &Path, node: &Path) -> PathBuf {
    let bin = scratch.join("agent-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let command = bin.join("claude");
    std::fs::write(
        &command,
        format!(
            "#!/bin/sh\nexec '{}' '{}' \"$@\"\n",
            node.display(),
            Path::new(AGENT).display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    command
}

fn bridge_command(node: &Path, checkout: &Path, scratch: &Path) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    let mut command = own::source_bridge(node, checkout)
        .env("HOME", &home)
        .env("PATH", path)
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    command
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs upstream's checkout and Node"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    let mut settings = holding_settings(&node, &checkout);
    settings["responseStreamingMode"] = json!("turn");
    let claude_home = scratch.join("claude-home");
    std::fs::create_dir_all(&claude_home).unwrap();
    settings["providerInstances"][CLAUDE] = json!({
        "displayName": "Claude (fake)",
        "driver": "claudeAgent",
        "config": { "binaryPath": agent_command(&scratch, &node), "homePath": claude_home },
    });
    std::fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&upstream_address).await;
    let project = json!({
        "type": "project.create",
        "commandId": "s-p-main",
        "projectId": "p-main",
        "title": "Main",
        "workspaceRoot": root.join("main"),
    });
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
    own.attach_bridge(bridge_command(&node, &checkout, &scratch));
    own.recover_limited_threads();

    let upstream_replies = script(&upstream_address, &upstream_db).await;
    let own_replies = script(&own_address, own.db.path()).await;

    let comparable_dump = |db: &Path| -> BTreeMap<String, Vec<String>> {
        dump(db, &root, None)
            .into_iter()
            .map(|(table, rows)| {
                let rows = if table == "orchestration_events" {
                    session_status_apart(rows)
                } else {
                    rows
                };
                let rows = rows
                    .into_iter()
                    .filter(|row| !row.contains(r#""projection_name":"event-log-prune-mark""#))
                    .map(|row| DURATION.replace_all(&row, "${1}<ms>").into_owned())
                    .map(|row| ENCODED_MILLIS.replace_all(&row, "%3A<millis>").into_owned())
                    .collect();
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
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
