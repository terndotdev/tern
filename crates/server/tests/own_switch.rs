//! Own mode's provider switches against upstream's: a thread that moves to a second Replay
//! instance after two turns, whose next turns carry the conversation over in a summary, then moves
//! back and catches its first provider thread up on what it missed; a switch to an instance that
//! does not exist; and a switch before a thread's first turn. Tables and answers are compared.
//!
//! `differential` starts a scratch upstream server whose only provider is the dev Replay agent,
//! runs the script through it, puts the repository back as it was, then runs the script through
//! own mode with its provider bridge on a copy of the database taken before:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_switch -- --ignored differential --nocapture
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

/// The second Replay instance, a copy of the first.
const SECOND: &str = "devReplayB";

fn in_git_project(mut create: Value) -> Value {
    create["projectId"] = json!("p-git");
    create
}

/// `thread.model-selection.set` to `instance`.
fn select(command: &str, thread: &str, instance: &str) -> Value {
    json!({
        "type": "thread.model-selection.set",
        "commandId": command,
        "threadId": thread,
        "modelSelection": { "instanceId": instance, "model": "multi-turn" },
    })
}

/// Runs the script; the answers.
async fn script(address: &str, db: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let mut id = 100;
    let mut send = async |socket: &mut Socket, step: &str, command: Value| {
        id += 1;
        let exit = call(socket, id, DISPATCH, &command).await;
        replies.push(json!({ "step": step, "exit": exit }));
    };
    // Two turns on the first instance, then two on the second with the conversation handed
    // over, then one back on the first with what it missed.
    let thread = "t-switch";
    send(
        &mut socket,
        "create t-switch",
        in_git_project(create_thread(thread, "multi-turn")),
    )
    .await;
    for index in 0..2 {
        send(
            &mut socket,
            &format!("message {index}"),
            message(thread, index),
        )
        .await;
        quiet(db, thread, index + 1).await;
    }
    send(
        &mut socket,
        "switch to the second instance",
        select("s-t-switch-b", thread, SECOND),
    )
    .await;
    quiet(db, thread, 2).await;
    for index in 2..4 {
        send(
            &mut socket,
            &format!("message {index}"),
            message(thread, index),
        )
        .await;
        quiet(db, thread, index + 1).await;
    }
    send(
        &mut socket,
        "switch back",
        select("s-t-switch-a", thread, "devReplay"),
    )
    .await;
    quiet(db, thread, 4).await;
    send(&mut socket, "message 4", message(thread, 4)).await;
    quiet(db, thread, 5).await;
    // Refused: an instance that does not exist.
    send(
        &mut socket,
        "switch to a missing instance",
        select("s-t-switch-missing", thread, "devMissing"),
    )
    .await;
    // A switch before the thread's first turn starts it on the second instance.
    let early = "t-early";
    send(
        &mut socket,
        "create t-early",
        in_git_project(create_thread(early, "multi-turn")),
    )
    .await;
    send(
        &mut socket,
        "switch t-early",
        select("s-t-early-b", early, SECOND),
    )
    .await;
    send(&mut socket, "message 0 to t-early", message(early, 0)).await;
    quiet(db, early, 1).await;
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
        .arg(&root)
        .arg(&pristine)
        .status()
        .unwrap();
    assert!(copied.success());

    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    let mut settings = settings(&node, &checkout);
    settings["responseStreamingMode"] = json!("turn");
    let first = settings["providerInstances"]["devReplay"].clone();
    settings["providerInstances"][SECOND] = first;
    settings["providerInstances"][SECOND]["displayName"] = json!("Replay (dev) B");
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
        ("SHELL", "/bin/zsh".to_owned()),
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
    let upstream_replies = script(&upstream_address, &upstream_db).await;
    eprintln!(
        "upstream ran the script in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    // The repository as it was before upstream's script.
    std::fs::remove_dir_all(&root).unwrap();
    let restored = Command::new("cp")
        .arg("-R")
        .arg(&pristine)
        .arg(&root)
        .status()
        .unwrap();
    assert!(restored.success());

    let home = scratch.join("own-home");
    std::fs::create_dir_all(&home).unwrap();
    let (own, own_address): (Arc<Own>, String) =
        start_own_with(&own_base, scratch_tools(&home)).await;
    own.attach_bridge(bridge_command(&node, &scratch));
    let started = Instant::now();
    let own_replies = script(&own_address, own.db.path()).await;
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
