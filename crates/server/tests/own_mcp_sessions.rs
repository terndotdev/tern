//! The agent tools a thread's provider session gets, in own mode against upstream's: a new
//! session, a second turn on it, and a session loaded again after the server restarted.
//!
//! The agent is `fixtures/fake-acp-agent.mjs` on ACP v1, a local ACP registry instance whose
//! command upstream gives no flavor, so own mode runs it on its Rust ACP adapter. With
//! `MCP_PROBE_LOG` set it records the MCP servers each session opens or loads with and asks the
//! thread's tool server for its tools (`initialize`, `tools/list`) with the credential it was
//! handed, on each open and each prompt.
//! Both sides must hand every session the tool server, and every probe must list the tools: own
//! mode exactly the ones it serves, upstream at least those.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> TERN_HARNESS_DIR=<scratch dir> \
//!   cargo test -p tern-server --test own_mcp_sessions -- --ignored differential --nocapture
//! ```

mod harness;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::Own;

use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const INSTANCE: &str = "mcpFake";
const AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake-acp-agent.mjs"
);

/// The tools own mode lists to a thread, the device tools among them as
/// upstream lists them to every thread.
const SERVED: &[&str] = &[
    "delegate_task",
    "device_close",
    "device_list",
    "device_open",
    "device_screenshot",
    "link_pull_request",
    "link_pull_requests",
    "list_thread_pull_requests",
    "orchestrator_capabilities",
    "t3_thread_launch",
    "t3_thread_list",
    "t3_thread_organize",
    "t3_thread_read",
    "t3_thread_send",
    "t3_thread_wait",
    "task_cancel",
    "task_status",
    "unlink_pull_request",
    "unlink_pull_requests",
    "unwatch_pull_request",
    "watch_pull_request",
];

/// The fake agent's command, which records into `log`.
fn agent_command(scratch: &Path, node: &Path, side: &str, log: &Path) -> PathBuf {
    let bin = scratch.join(format!("agent-bin-{side}"));
    std::fs::create_dir_all(&bin).unwrap();
    let command = bin.join("fake-acp-agent");
    std::fs::write(
        &command,
        format!(
            "#!/bin/sh\nMCP_PROBE_LOG='{}' exec '{}' '{}' \"$@\"\n",
            log.display(),
            node.display(),
            Path::new(AGENT).display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    command
}

fn settings(command: &Path) -> Value {
    json!({
        "responseStreamingMode": "turn",
        "providerInstances": {
            INSTANCE: {
                "displayName": "MCP probe",
                "driver": "acpRegistry",
                "config": { "source": "local", "commandPath": command, "commandArgs": [] },
            },
        },
    })
}

fn bridge_command(node: &Path, scratch: &Path, side: &str) -> bridge::Command {
    let home = scratch.join(format!("bridge-home-{side}"));
    let tmp = scratch.join(format!("bridge-tmp-{side}"));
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

fn create_project(root: &Path) -> Value {
    json!({ "type": "project.create", "commandId": "s-p", "projectId": "p-main", "title": "Main", "workspaceRoot": root })
}

fn create_thread() -> Value {
    json!({
        "type": "thread.create",
        "commandId": "s-t",
        "threadId": "t-main",
        "projectId": "p-main",
        "title": "Main",
        "createdBy": "user",
        "creationSource": "web",
        "modelSelection": { "instanceId": INSTANCE, "model": "default" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "branch": null,
        "worktreePath": null,
    })
}

fn message(index: usize) -> Value {
    json!({
        "type": "message.dispatch",
        "commandId": format!("s-m{index}"),
        "threadId": "t-main",
        "messageId": format!("m-{index}"),
        "text": format!("Message {index}"),
        "attachments": [],
        "createdBy": "user",
        "creationSource": "web",
        "dispatchMode": { "type": "start_immediately" },
        "deliveryIntent": "auto",
    })
}

/// Waits until the thread has `runs` runs, none is under way and its effects have run. A
/// checkpoint still capturing when the server stops is left running in the database, and the
/// second own-mode server, which starts without a recovery, would wait on it for good.
///
/// It allows as long as the other harnesses' `settle` does: a runner busy with two harnesses
/// at once can take most of two minutes to start the agent and capture a checkpoint. When it
/// still times out, it names the runs and the effects it waited on.
async fn quiet(db: &Path, runs: i64) {
    let started = Instant::now();
    loop {
        let settled: bool = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|connection| {
                connection.query_row(
                    "SELECT (SELECT COUNT(*) FROM orchestration_v2_projection_runs \
                       WHERE thread_id = 't-main' AND status IN ('completed', 'failed', 'interrupted', 'cancelled')) >= ?1 \
                     AND NOT EXISTS (SELECT 1 FROM orchestration_v2_effect_outbox \
                       WHERE thread_id = 't-main' AND status IN ('pending', 'running'))",
                    [runs],
                    |row| row.get(0),
                )
            })
            .unwrap_or(false);
        if settled {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "run {runs} did not settle: {}",
            waiting_on(db)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
}

/// The thread's runs and its unfinished effects, for a `quiet` that timed out.
fn waiting_on(db: &Path) -> String {
    let rows = |sql: &str| -> Vec<String> {
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|connection| {
                let mut statement = connection.prepare(sql)?;
                statement
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect()
            })
            .unwrap_or_else(|error| vec![format!("unreadable: {error}")])
    };
    let runs = rows(
        "SELECT run_id || ' ' || status FROM orchestration_v2_projection_runs \
         WHERE thread_id = 't-main' ORDER BY ordinal",
    );
    let effects = rows(
        "SELECT effect_type || ' ' || status || ' (available ' || available_at || ', attempts ' \
           || attempt_count || COALESCE(', ' || last_error, '') || ')' \
         FROM orchestration_v2_effect_outbox \
         WHERE thread_id = 't-main' AND status IN ('pending', 'running') ORDER BY created_at",
    );
    format!("runs {runs:?}, effects waiting {effects:?}")
}

async fn send(address: &str, id: u64, payload: &Value) {
    let mut socket = open(address).await;
    let exit = call(&mut socket, id, DISPATCH, payload).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
}

/// The fake agent's records.
fn probes(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    // A repository on a forge, as most projects are: the tool server asks whether it serves
    // the thread's project on a session's first request.
    let root = scratch.join("workspace");
    repository(&root);
    git(&root, &["commit", "-q", "--allow-empty", "-m", "initial"]);
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/demo.git",
        ],
    );
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());

    // Upstream: a new session for two turns, then a restart and a turn that loads it again.
    let upstream_log = scratch.join("probes-upstream.jsonl");
    let command = agent_command(&scratch, &node, "upstream", &upstream_log);
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        settings(&command).to_string(),
    )
    .unwrap();
    let upstream = start_upstream_with(&checkout, &node, &scratch, &[("PATH", path.clone())]);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let address = |upstream: &Upstream| {
        format!(
            "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
            upstream.port, upstream.token
        )
    };
    let upstream_address = address(&upstream);
    {
        let mut socket = open(&upstream_address).await;
        let exit = call(&mut socket, 1, "projects.mutate", &create_project(&root)).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }
    send(&upstream_address, 2, &create_thread()).await;
    send(&upstream_address, 3, &message(0)).await;
    quiet(&upstream_db, 1).await;
    send(&upstream_address, 4, &message(1)).await;
    quiet(&upstream_db, 2).await;
    drop(upstream);
    let upstream = start_upstream_with(&checkout, &node, &scratch, &[("PATH", path)]);
    send(&address(&upstream), 5, &message(2)).await;
    quiet(&upstream_db, 3).await;
    drop(upstream);

    // Own mode: the same, the restart a second server on a copy of the first one's database.
    let own_log = scratch.join("probes-own.jsonl");
    let command = agent_command(&scratch, &node, "own", &own_log);
    let first_base = scratch.join("own-first");
    std::fs::create_dir_all(first_base.join("userdata")).unwrap();
    std::fs::write(
        first_base.join("userdata/settings.json"),
        settings(&command).to_string(),
    )
    .unwrap();
    let (first, first_address): (Arc<Own>, String) = start_own(&first_base).await;
    first.attach_bridge(bridge_command(&node, &scratch, "own-first"));
    {
        let mut socket = open(&first_address).await;
        let exit = call(&mut socket, 1, "projects.mutate", &create_project(&root)).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }
    send(&first_address, 2, &create_thread()).await;
    send(&first_address, 3, &message(0)).await;
    quiet(first.db.path(), 1).await;
    send(&first_address, 4, &message(1)).await;
    quiet(first.db.path(), 2).await;
    let second_base = scratch.join("own-second");
    harness::copy_database(first.db.path(), &second_base.join("userdata"));
    std::fs::write(
        second_base.join("userdata/settings.json"),
        settings(&command).to_string(),
    )
    .unwrap();
    let (second, second_address): (Arc<Own>, String) = start_own(&second_base).await;
    second.attach_bridge(bridge_command(&node, &scratch, "own-second"));
    send(&second_address, 5, &message(2)).await;
    quiet(second.db.path(), 3).await;

    let upstream_probes = probes(&upstream_log);
    let own_probes = probes(&own_log);
    eprintln!("upstream: {upstream_probes:#?}\nown mode: {own_probes:#?}");
    // The sessions opened, loaded and prompted, and whether each had the tool server. A
    // provider's sessions opened without a thread, to read what it offers, have none.
    let events = |probes: &[Value]| -> Vec<(String, bool)> {
        let mut events: Vec<(String, bool)> = probes
            .iter()
            .filter(|probe| probe["event"] == "session/prompt" || probe["hasToolServer"] == true)
            .map(|probe| {
                (
                    probe["event"].as_str().unwrap().to_owned(),
                    probe["hasToolServer"] == true,
                )
            })
            .collect();
        events.sort();
        events
    };
    assert_eq!(events(&own_probes), events(&upstream_probes));
    assert!(
        own_probes
            .iter()
            .any(|probe| probe["event"] == "session/load" || probe["event"] == "session/resume"),
        "the restart loaded the session again"
    );
    let served: Vec<Value> = SERVED.iter().map(|name| json!(name)).collect();
    let listings = |probes: &[Value]| -> Vec<Value> {
        probes
            .iter()
            .filter(|probe| probe["hasToolServer"] == true)
            .cloned()
            .collect()
    };
    for probe in listings(&upstream_probes) {
        let tools = probe["tools"].as_array().cloned().unwrap_or_default();
        assert!(
            served.iter().all(|name| tools.contains(name)),
            "upstream lists the served tools: {probe}"
        );
    }
    for probe in listings(&own_probes) {
        assert_eq!(
            probe["currentThreadId"], "t-main",
            "the fake agent can call a native tool: {probe}"
        );
        assert_eq!(
            probe["tools"],
            json!(served),
            "own mode lists them: {probe}"
        );
    }
}
