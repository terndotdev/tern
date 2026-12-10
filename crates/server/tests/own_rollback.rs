//! Own mode's rollbacks against upstream's, in a project that is a Git repository: a thread
//! rewound to its start, whose next turn runs on the fresh session the rewind left, a thread
//! rewound to its first turn, and a thread in a worktree rewound to its first turn with its files,
//! then the rewinds both refuse (one that restores files in the project's folder, one to a
//! checkpoint that does not exist, one on a missing thread), compared table by table and answer by
//! answer, with each checkpoint ref's tree and the worktree's files.
//!
//! `differential` starts a scratch upstream server whose only provider is the dev Replay agent,
//! runs the script through it, puts the repository back as it was, then runs the script through
//! own mode with its provider bridge on a copy of the database taken before:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_rollback -- --ignored differential --nocapture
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
use tern_server::own::turns::ids;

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

fn in_git_project(mut create: Value) -> Value {
    create["projectId"] = json!("p-git");
    create
}

/// `checkpoint.rollback` to the checkpoint of the thread's run `ordinal` (0: its start).
fn rollback(command: &str, thread: &str, ordinal: i64, restore_files: Option<bool>) -> Value {
    let scope = ids::root_scope(thread);
    let mut command = json!({
        "type": "checkpoint.rollback",
        "commandId": command,
        "threadId": thread,
        "scopeId": scope,
        "checkpointId": ids::checkpoint(&scope, ordinal),
    });
    if let Some(restore_files) = restore_files {
        command["restoreFiles"] = json!(restore_files);
    }
    command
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

/// The files in `folder`, by name.
fn files(folder: &Path) -> Value {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != ".git")
        .collect();
    names.sort();
    json!(names)
}

/// Runs the script; the answers, the repository's checkpoint refs and the worktree's files.
async fn script(address: &str, db: &Path, repository: &Path, worktree: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let mut id = 100;
    let mut send = async |socket: &mut Socket, step: &str, command: Value| {
        id += 1;
        let exit = call(socket, id, DISPATCH, &command).await;
        replies.push(json!({ "step": step, "exit": exit }));
    };
    for (thread, folder) in [
        ("t-start", repository),
        ("t-keep", repository),
        ("t-tree", worktree),
    ] {
        let mut create = in_git_project(create_thread(thread, "multi-turn"));
        if folder == worktree {
            create["branch"] = json!("feature");
            create["worktreePath"] = json!(worktree);
        }
        send(&mut socket, &format!("create {thread}"), create).await;
        for index in 0..2 {
            // Each turn leaves a file of its own, which the checkpoints hold.
            std::fs::write(folder.join(format!("{thread}-{index}.txt")), "x\n").unwrap();
            send(
                &mut socket,
                &format!("message {index} to {thread}"),
                message(thread, index),
            )
            .await;
            quiet(db, thread, index + 1).await;
        }
    }
    // Back to the thread's start, then a turn on the fresh session the rewind left.
    send(
        &mut socket,
        "rewind t-start to its start",
        rollback("s-t-start-r0", "t-start", 0, Some(false)),
    )
    .await;
    quiet(db, "t-start", 2).await;
    send(&mut socket, "message 2 to t-start", message("t-start", 2)).await;
    quiet(db, "t-start", 3).await;
    // Back to the first turn.
    send(
        &mut socket,
        "rewind t-keep to its first turn",
        rollback("s-t-keep-r1", "t-keep", 1, Some(false)),
    )
    .await;
    quiet(db, "t-keep", 2).await;
    // The fresh session the rewind left gets the kept conversation with the next turn.
    send(&mut socket, "message 2 to t-keep", message("t-keep", 2)).await;
    quiet(db, "t-keep", 3).await;
    // Back to the first turn with the worktree's files.
    send(
        &mut socket,
        "rewind t-tree to its first turn with its files",
        rollback("s-t-tree-r1", "t-tree", 1, None),
    )
    .await;
    quiet(db, "t-tree", 2).await;
    // Refused: files outside a worktree, a missing checkpoint, a missing thread.
    send(
        &mut socket,
        "rewind t-keep restoring files",
        rollback("s-t-keep-files", "t-keep", 1, None),
    )
    .await;
    send(
        &mut socket,
        "rewind t-keep to a missing checkpoint",
        rollback("s-t-keep-r9", "t-keep", 9, Some(false)),
    )
    .await;
    send(
        &mut socket,
        "rewind t-missing",
        rollback("s-t-missing-r0", "t-missing", 0, Some(false)),
    )
    .await;
    replies.push(json!({ "step": "refs", "refs": refs(repository) }));
    replies.push(json!({ "step": "worktree", "files": files(worktree) }));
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
    let worktree_path = root.join("tree");
    git(
        &repository_path,
        &["worktree", "add", "-q", "-b", "feature", "../tree"],
    );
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
    let upstream_replies = script(
        &upstream_address,
        &upstream_db,
        &repository_path,
        &worktree_path,
    )
    .await;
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
    let own_replies = script(
        &own_address,
        own.db.path(),
        &repository_path,
        &worktree_path,
    )
    .await;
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
