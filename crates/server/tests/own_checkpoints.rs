//! Own mode's checkpoints against upstream's, in a project that is a Git repository: a launch
//! that records the checked out branch and runs its first turn, turns whose checkpoints snapshot
//! the folder into refs, a file the user writes between turns, and `orchestration.getTurnDiff`
//! over every range and the refusals and `getFullThreadDiff`, compared table by table and answer by answer, with each
//! checkpoint ref's tree.
//!
//! `differential` starts a scratch upstream server whose only provider is the dev Replay agent,
//! runs the script through it, puts the repository back as it was, then runs the script through
//! own mode with its provider bridge on a copy of the database taken before:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_checkpoints -- --ignored differential --nocapture
//! ```

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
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
const TURN_DIFF: &str = "orchestration.getTurnDiff";

/// Values that differ between two runs of one turn: how long a plan step took.
static DURATION: std::sync::LazyLock<Regex> =
    std::sync::LazyLock::new(|| Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());

fn comparable(text: &str) -> String {
    DURATION.replace_all(text, "${1}<ms>").into_owned()
}

/// Only Node and the system tools: no source control CLI is reached.
fn tool_path(node: &Path) -> String {
    format!("{}:/usr/bin:/bin", node.parent().unwrap().display())
}

fn bridge_command(node: &Path, scratch: &Path) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let mut command = source_bridge(node)
        .env("HOME", &home)
        .env("PATH", tool_path(node))
        .env("TMPDIR", &tmp)
        .env("GIT_CONFIG_NOSYSTEM", "1");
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

fn launch(command: &str, thread: &str, scenario: &str) -> Value {
    json!({
        "commandId": command,
        "threadId": thread,
        "projectId": "p-git",
        "title": format!("Launch {thread}"),
        "generateTitle": false,
        "modelSelection": { "instanceId": "devReplay", "model": scenario },
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "workspaceStrategy": { "type": "root" },
        "initialMessage": {
            "messageId": format!("m-{thread}"),
            "text": format!("First message to {thread}"),
            "attachments": [],
        },
    })
}

fn in_git_project(mut create: Value) -> Value {
    create["projectId"] = json!("p-git");
    create
}

fn turn_diff(thread: &str, from: u64, to: u64) -> Value {
    json!({ "threadId": thread, "fromTurnCount": from, "toTurnCount": to })
}

/// Each checkpoint ref in the repository with its tree, which names the files it holds.
fn refs(repository: &Path) -> Value {
    let output = Command::new("git")
        .arg("-C")
        .arg(repository)
        .args(["for-each-ref", "--format=%(refname) %(tree)", "refs/t3/"])
        .output()
        .unwrap();
    let mut lines: Vec<String> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    lines.sort();
    json!(lines)
}

/// Runs the script; the answers and the repository's checkpoint refs.
async fn script(address: &str, db: &Path, repository: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let mut id = 100;
    let step = |name: &str, exit: Value, replies: &mut Vec<Value>| {
        replies.push(json!({ "step": name, "exit": exit }));
    };
    // A launch into the repository, which records `main`, then its run.
    id += 1;
    let exit = call(
        &mut socket,
        id,
        LAUNCH,
        &launch("l-git", "t-launch", "multi-turn"),
    )
    .await;
    step("launch t-launch", exit, &mut replies);
    quiet(db, "t-launch", 1).await;
    // The user writes a file between turns; the next turn's checkpoint lists it.
    std::fs::write(repository.join("notes.txt"), "one\ntwo\n").unwrap();
    std::fs::write(repository.join("README.md"), "# Repository\n\nChanged.\n").unwrap();
    id += 1;
    let exit = call(&mut socket, id, DISPATCH, &message("t-launch", 1)).await;
    step("message 1 to t-launch", exit, &mut replies);
    quiet(db, "t-launch", 2).await;
    // A turn that changes nothing.
    id += 1;
    let exit = call(&mut socket, id, DISPATCH, &message("t-launch", 2)).await;
    step("message 2 to t-launch", exit, &mut replies);
    quiet(db, "t-launch", 3).await;
    // A thread made with `thread.create` in the repository, after a commit.
    git(repository, &["add", "-A"]);
    git(repository, &["commit", "-q", "-m", "notes"]);
    id += 1;
    let exit = call(
        &mut socket,
        id,
        DISPATCH,
        &in_git_project(create_thread("t-create", "todo-list")),
    )
    .await;
    step("create t-create", exit, &mut replies);
    std::fs::remove_file(repository.join("notes.txt")).unwrap();
    id += 1;
    let exit = call(&mut socket, id, DISPATCH, &message("t-create", 0)).await;
    step("message 0 to t-create", exit, &mut replies);
    quiet(db, "t-create", 1).await;
    for (thread, from, to) in [
        ("t-launch", 0, 1),
        ("t-launch", 1, 2),
        ("t-launch", 0, 2),
        ("t-launch", 2, 3),
        ("t-launch", 0, 3),
        ("t-launch", 2, 2),
        ("t-launch", 0, 4),
        ("t-create", 0, 1),
        ("t-missing", 0, 1),
    ] {
        id += 1;
        let exit = call(&mut socket, id, TURN_DIFF, &turn_diff(thread, from, to)).await;
        step(&format!("diff {thread} {from}..{to}"), exit, &mut replies);
    }
    id += 1;
    let exit = call(
        &mut socket,
        id,
        TURN_DIFF,
        &json!({ "threadId": "t-launch", "fromTurnCount": 2, "toTurnCount": 1 }),
    )
    .await;
    step("diff t-launch 2..1", exit, &mut replies);
    for (thread, to) in [("t-launch", 2), ("t-launch", 0), ("t-missing", 1)] {
        id += 1;
        let payload = json!({ "threadId": thread, "toTurnCount": to });
        let exit = call(&mut socket, id, "orchestration.getFullThreadDiff", &payload).await;
        step(&format!("full diff {thread} ..{to}"), exit, &mut replies);
    }
    replies.push(json!({ "step": "refs", "refs": refs(repository) }));
    replies
}

/// A repository with one commit on `main`.
fn build_repository(path: &Path) {
    repository(path);
    std::fs::write(path.join("README.md"), "# Repository\n").unwrap();
    std::fs::write(path.join("lib.txt"), "alpha\nbeta\n").unwrap();
    git(path, &["add", "-A"]);
    git(path, &["commit", "-q", "-m", "first"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    let repository_path = root.join("git");
    build_repository(&repository_path);
    let pristine = scratch.join("pristine");
    let copied = Command::new("cp")
        .arg("-R")
        .arg(&repository_path)
        .arg(&pristine)
        .status()
        .unwrap();
    assert!(copied.success());

    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    let mut settings = settings(&node, &checkout);
    settings["responseStreamingMode"] = json!("turn");
    std::fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();
    // Upstream puts its login shell's PATH first; the scratch home's profiles keep only this.
    let upstream_home = scratch.join("upstream-home");
    std::fs::create_dir_all(&upstream_home).unwrap();
    let path = tool_path(&node);
    for profile in [
        ".zshenv",
        ".zprofile",
        ".zshrc",
        ".bash_profile",
        ".bashrc",
        ".profile",
    ] {
        std::fs::write(
            upstream_home.join(profile),
            format!("export PATH='{path}'\n"),
        )
        .unwrap();
    }
    let env = vec![
        ("PATH", path.clone()),
        ("SHELL", login_shell().to_owned()),
        ("GIT_CONFIG_NOSYSTEM", "1".to_owned()),
    ];
    let upstream = start_upstream_with(&checkout, &node, &scratch, &env);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&upstream_address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-git", "projectId": "p-git", "title": "Repository", "workspaceRoot": repository_path });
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

    let started = Instant::now();
    let upstream_replies = script(&upstream_address, &upstream_db, &repository_path).await;
    eprintln!(
        "upstream ran the script in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    // The repository as it was before upstream's script.
    std::fs::remove_dir_all(&repository_path).unwrap();
    let restored = Command::new("cp")
        .arg("-R")
        .arg(&pristine)
        .arg(&repository_path)
        .status()
        .unwrap();
    assert!(restored.success());

    let home = scratch.join("own-home");
    std::fs::create_dir_all(&home).unwrap();
    let (own, own_address): (Arc<Own>, String) =
        start_own_with(&own_base, scratch_tools(&home)).await;
    own.attach_bridge(bridge_command(&node, &scratch));
    let started = Instant::now();
    let own_replies = script(&own_address, own.db.path(), &repository_path).await;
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
                    .map(|row| comparable(&row))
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
    let (upstream_replies, own_replies) = (normalized(&upstream_replies), normalized(&own_replies));
    std::fs::write(
        scratch.join("replies.upstream.json"),
        serde_json::to_string_pretty(&upstream_replies).unwrap(),
    )
    .unwrap();
    std::fs::write(
        scratch.join("replies.own.json"),
        serde_json::to_string_pretty(&own_replies).unwrap(),
    )
    .unwrap();
    differences.extend(reply_differences(&upstream_replies, &own_replies));
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
