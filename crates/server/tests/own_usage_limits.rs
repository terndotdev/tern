//! How soon own mode's config stream carries a Claude instance's new usage limits, against
//! upstream's: a `rate_limit_event` the CLI reports during a turn, and a turn that fails on the
//! usage limit, after which upstream reads the limits again (`ProviderEventIngestor`) without
//! waiting for its next provider check.
//!
//! The agent is `fixtures/fake-claude.mjs`, whose usage probe (`get_usage`) answers with the use
//! a file holds, and whose `RATE` turns report a use of their own. No client reports activity, so
//! neither server checks its providers on its interval: every change the stream carries comes
//! from the turn. Each side waits for the new use on `subscribeServerConfig`, and both must
//! carry it, with the same windows. The delays are timed from when the fake CLI reported.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_usage_limits -- --ignored differential --nocapture
//! ```

mod harness;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::{self, Own};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const INSTANCE: &str = "claudeFake";
const AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake-claude.mjs"
);
const THREAD: &str = "limits";
/// How long a change may take to reach the stream before the side counts as never carrying it.
const PATIENCE: Duration = Duration::from_secs(60);

/// The fake CLI's command for one side, which records into `log` and reads its usage from
/// `usage`.
fn agent_command(scratch: &Path, node: &Path, side: &str, log: &Path, usage: &Path) -> PathBuf {
    let bin = scratch.join(format!("agent-bin-{side}"));
    std::fs::create_dir_all(&bin).unwrap();
    let command = bin.join("claude");
    std::fs::write(
        &command,
        format!(
            "#!/bin/sh\nFAKE_CLAUDE_LOG='{}' FAKE_CLAUDE_USAGE='{}' exec '{}' '{}' \"$@\"\n",
            log.display(),
            usage.display(),
            node.display(),
            Path::new(AGENT).display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    command
}

fn set_usage(usage: &Path, five_hour: u32) {
    std::fs::write(usage, json!({ "fiveHour": five_hour }).to_string()).unwrap();
}

fn settings(command: &Path, claude_home: &Path) -> Value {
    json!({
        "responseStreamingMode": "turn",
        "providerInstances": {
            INSTANCE: {
                "displayName": "Claude (fake)",
                "driver": "claudeAgent",
                "config": {
                    "binaryPath": command,
                    "homePath": claude_home,
                },
            },
        },
    })
}

/// The bridge own mode runs: from source, with the scratch home and only Node and the system
/// tools on its path, as the scratch upstream runs its providers.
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

fn message(index: usize, text: &str) -> Value {
    json!({
        "type": "message.dispatch",
        "commandId": format!("s-{THREAD}-m{index}"),
        "threadId": format!("t-{THREAD}"),
        "messageId": format!("m-{THREAD}-{index}"),
        "text": text,
        "attachments": [],
        "createdBy": "user",
        "creationSource": "web",
        "dispatchMode": { "type": "start_immediately" },
        "deliveryIntent": "auto",
    })
}

/// The fake instance's usage windows in a provider list, without when they were checked.
fn windows(providers: &Value) -> Option<Value> {
    let provider = providers
        .as_array()?
        .iter()
        .find(|provider| provider["instanceId"] == INSTANCE)?;
    let windows = provider["usageLimits"]["windows"].as_array()?;
    Some(Value::Array(
        windows
            .iter()
            .map(|window| {
                json!({
                    "id": window["id"],
                    "usedPercent": window["usedPercent"],
                    "resetsAt": window["resetsAt"],
                })
            })
            .collect(),
    ))
}

/// The session window's use the stream last carried.
fn five_hour(providers: &Value) -> Option<f64> {
    windows(providers)?
        .as_array()?
        .iter()
        .find(|window| window["id"] == "five_hour")?["usedPercent"]
        .as_f64()
}

/// Reads `subscribeServerConfig` in the background: the providers its last snapshot or status
/// update carried.
async fn watch_config(address: &str) -> watch::Receiver<Value> {
    let mut socket = open(address).await;
    start_stream(&mut socket, 1, "subscribeServerConfig", &json!({})).await;
    let (sender, receiver) = watch::channel(Value::Null);
    tokio::spawn(async move {
        while let Some(Ok(message)) = socket.next().await {
            let Message::Text(text) = message else {
                continue;
            };
            let value: Value = serde_json::from_str(&text).unwrap();
            for message in value.as_array().cloned().unwrap_or_else(|| vec![value]) {
                match message["_tag"].as_str() {
                    Some("Ping") => {
                        let _ = socket.send(Message::text(r#"{"_tag":"Pong"}"#)).await;
                    }
                    Some("Chunk") if message["requestId"] == "1" => {
                        for item in message["values"].as_array().into_iter().flatten() {
                            match item["type"].as_str() {
                                Some("snapshot") => {
                                    sender.send_replace(item["config"]["providers"].clone());
                                }
                                Some("providerStatuses") => {
                                    sender.send_replace(item["payload"]["providers"].clone());
                                }
                                _ => {}
                            }
                        }
                        let ack = json!({ "_tag": "Ack", "requestId": "1" });
                        let _ = socket.send(Message::text(ack.to_string())).await;
                    }
                    _ => {}
                }
            }
        }
    });
    receiver
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// Waits until the stream carries the session window at `percent`: when it did, in milliseconds
/// since the epoch, or `None` when it did not within [`PATIENCE`].
async fn carried(config: &mut watch::Receiver<Value>, percent: f64) -> Option<u64> {
    let reached = tokio::time::timeout(
        PATIENCE,
        config.wait_for(|providers| five_hour(providers) == Some(percent)),
    )
    .await;
    matches!(reached, Ok(Ok(_))).then(now_millis)
}

/// How long after the fake CLI's `event` report `arrived` is.
fn since_report(log: &Path, event: &str, arrived: Option<u64>) -> Option<Duration> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let at = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|record| record["event"] == event)?["at"]
        .as_u64()?;
    Some(Duration::from_millis(arrived?.saturating_sub(at)))
}

/// Waits until the thread has `runs` runs, none under way.
async fn quiet(db: &Path, runs: i64) {
    let started = Instant::now();
    loop {
        let settled: bool = rusqlite::Connection::open_with_flags(
            db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .and_then(|connection| {
            connection.query_row(
                "SELECT (SELECT COUNT(*) FROM orchestration_v2_projection_runs WHERE thread_id = ?1) >= ?2 \
                 AND NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
                   AND status IN ('preparing', 'queued', 'starting', 'running', 'waiting'))",
                rusqlite::params![format!("t-{THREAD}"), runs],
                |row| row.get(0),
            )
        })
        .unwrap_or(false);
        if settled {
            return;
        }
        assert!(started.elapsed() < PATIENCE, "the thread did not settle");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// What one side's stream carried: how long each change took to arrive, and the windows after.
#[derive(Debug)]
struct Run {
    rate: Option<Duration>,
    limit: Option<Duration>,
    windows: Option<Value>,
}

async fn script(address: &str, db: &Path, usage: &Path, log: &Path) -> Run {
    let mut config = watch_config(address).await;
    // The first provider check reads the use the file holds.
    assert!(
        carried(&mut config, 10.).await.is_some(),
        "the first check carried no usage: {}",
        *config.borrow()
    );
    let mut socket = open(address).await;
    let create = json!({
        "type": "thread.create",
        "commandId": format!("s-{THREAD}"),
        "threadId": format!("t-{THREAD}"),
        "projectId": format!("p-{THREAD}"),
        "title": "Limits",
        "createdBy": "user",
        "creationSource": "web",
        "modelSelection": { "instanceId": INSTANCE, "model": "claude-sonnet-4-6" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "branch": null,
        "worktreePath": null,
    });
    let exit = call(&mut socket, 1, DISPATCH, &create).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");

    // The CLI reports the window's use during the turn.
    let exit = call(&mut socket, 2, DISPATCH, &message(0, "Report it. RATE 42")).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let rate = since_report(log, "rate", carried(&mut config, 42.).await);
    quiet(db, 1).await;

    // A turn fails on the usage limit, and the probe now reads the window full.
    set_usage(usage, 100);
    let exit = call(&mut socket, 3, DISPATCH, &message(1, "Go on. LIMIT")).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let limit = since_report(log, "limit", carried(&mut config, 100.).await);
    quiet(db, 2).await;
    let windows = windows(&config.borrow());
    Run {
        rate,
        limit,
        windows,
    }
}

fn shown(delay: Option<Duration>) -> String {
    delay.map_or_else(
        || format!("never within {} s", PATIENCE.as_secs()),
        |delay| format!("{:.0} ms", delay.as_secs_f64() * 1000.),
    )
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join(THREAD)).unwrap();
    let upstream_usage = scratch.join("usage-upstream.json");
    let own_usage = scratch.join("usage-own.json");
    set_usage(&upstream_usage, 10);
    set_usage(&own_usage, 10);
    let upstream_log = scratch.join("agent-upstream.jsonl");
    let own_log = scratch.join("agent-own.jsonl");
    let upstream_command =
        agent_command(&scratch, &node, "upstream", &upstream_log, &upstream_usage);
    let own_command = agent_command(&scratch, &node, "own", &own_log, &own_usage);
    let claude_home = scratch.join("claude-home");
    std::fs::create_dir_all(&claude_home).unwrap();
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        settings(&upstream_command, &claude_home).to_string(),
    )
    .unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    let upstream = start_upstream_with(&checkout, &node, &scratch, &[("PATH", path)]);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&upstream_address).await;
    let project = json!({ "type": "project.create", "commandId": format!("s-p-{THREAD}"), "projectId": format!("p-{THREAD}"), "title": THREAD, "workspaceRoot": root.join(THREAD) });
    let exit = call(&mut socket, 1, "projects.mutate", &project).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    drop(socket);
    tokio::time::sleep(Duration::from_secs(1)).await;

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    let own_settings = settings_text(&upstream.base_dir).unwrap().replace(
        &*upstream_command.to_string_lossy(),
        &own_command.to_string_lossy(),
    );
    std::fs::write(own_base.join("userdata/settings.json"), own_settings).unwrap();

    let upstream_run = script(
        &upstream_address,
        &upstream_db,
        &upstream_usage,
        &upstream_log,
    )
    .await;
    let (own, own_address): (Arc<Own>, String) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &checkout, &scratch));
    let own_run = script(&own_address, own.db.path(), &own_usage, &own_log).await;

    eprintln!(
        "a rate_limit_event reached the config stream in {} upstream, {} in own mode",
        shown(upstream_run.rate),
        shown(own_run.rate)
    );
    eprintln!(
        "a usage limit's new use reached the config stream in {} upstream, {} in own mode",
        shown(upstream_run.limit),
        shown(own_run.limit)
    );
    assert!(
        upstream_run.rate.is_some() && upstream_run.limit.is_some(),
        "upstream did not carry the changes: {upstream_run:?}"
    );
    assert!(
        own_run.rate.is_some(),
        "own mode did not carry the rate_limit_event"
    );
    assert!(
        own_run.limit.is_some(),
        "own mode did not read the limits again after the usage limit"
    );
    assert_eq!(upstream_run.windows, own_run.windows);
}
