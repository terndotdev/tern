//! Own mode's checkpoints in projects that track other folders and in repositories with
//! submodules, against upstream's: a project folder holding a repository of its own and one it
//! ignores, a task folder whose repository worktrees sit inside the thread's, a repository with a
//! submodule, and a worktree of it with the submodule checked out. Turns change files in the
//! thread's folder and in the repositories between them; then every range's
//! `orchestration.getTurnDiff`, `getFullThreadDiff`, rewinds of the conversation alone, which drop
//! the repositories' discarded snapshots, and rewinds with files, which restore a task folder's
//! repositories too, compared table by table and answer by answer, with each repository's
//! checkpoint refs and the files the rewinds put back.
//!
//! `differential` starts a scratch upstream server whose only provider is the dev Replay agent,
//! runs the script through it, puts the folders back as they were, then runs the script through
//! own mode with its provider bridge on a copy of the database taken before:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_tracked_folders -- --ignored differential --nocapture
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

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

/// The folders the script works in, under the scratch workspace.
struct Folders {
    /// The project folder, a repository holding `lib` (a repository of its own) and `vendor`
    /// (one it ignores).
    tracked: PathBuf,
    /// A task folder: a worktree of `tracked` with worktrees of `lib` and `vendor` inside it.
    task: PathBuf,
    /// A repository with the submodule `mod`.
    sub: PathBuf,
    /// A worktree of `sub` with its submodule checked out.
    subtree: PathBuf,
}

/// A script's socket and the answers so far.
struct Run<'a> {
    socket: Socket,
    db: &'a Path,
    id: u64,
    replies: Vec<Value>,
}

impl Run<'_> {
    async fn step(&mut self, step: &str, method: &str, payload: Value) {
        self.id += 1;
        let exit = call(&mut self.socket, self.id, method, &payload).await;
        self.replies.push(json!({ "step": step, "exit": exit }));
    }

    /// Message `index` to `thread`, once its run settled and its effects ran.
    async fn turn(&mut self, thread: &str, index: usize) {
        self.step(
            &format!("message {index} to {thread}"),
            DISPATCH,
            message(thread, index),
        )
        .await;
        quiet(self.db, thread, index + 1).await;
    }
}

/// Runs the script; the answers, each repository's checkpoint refs and the files rewinds touch.
async fn script(address: &str, db: &Path, folders: &Folders) -> Vec<Value> {
    let Folders {
        tracked,
        task,
        sub,
        subtree,
    } = folders;
    let mut run = Run {
        socket: open(address).await,
        db,
        id: 100,
        replies: Vec::new(),
    };
    for (thread, project, worktree) in [
        ("t-root", "p-tracked", None),
        ("t-task", "p-tracked", Some(task)),
        ("t-sub", "p-sub", None),
        ("t-subtree", "p-sub", Some(subtree)),
    ] {
        let mut create = create_thread(thread, "multi-turn");
        create["projectId"] = json!(project);
        if let Some(worktree) = worktree {
            create["branch"] = json!("feature");
            create["worktreePath"] = json!(worktree);
        }
        run.step(&format!("create {thread}"), DISPATCH, create)
            .await;
    }
    // In the project's folder: a turn that changes nothing, one after the user changed the folder
    // and both repositories, one that changes nothing, and one after only `lib` changed.
    run.turn("t-root", 0).await;
    write(&tracked.join("README.md"), "# Tracked\n\nChanged.\n");
    write(&tracked.join("lib/new.txt"), "new\n");
    write(&tracked.join("vendor/v.txt"), "vendor\nchanged\n");
    run.turn("t-root", 1).await;
    run.turn("t-root", 2).await;
    write(&tracked.join("lib/lib.txt"), "alpha\nbeta\ngamma\n");
    run.turn("t-root", 3).await;

    // In the task folder: its own file and `lib`, then `vendor`.
    run.turn("t-task", 0).await;
    write(
        &task.join("README.md"),
        "# Tracked\n\nIn the task folder.\n",
    );
    write(&task.join("lib/lib.txt"), "alpha\n");
    run.turn("t-task", 1).await;
    write(&task.join("vendor/v.txt"), "vendor\nin the task folder\n");
    run.turn("t-task", 2).await;

    // In the repository with a submodule, and in its worktree.
    run.turn("t-sub", 0).await;
    write(&sub.join("a.txt"), "a\n");
    write(&sub.join("mod/m.txt"), "module\nchanged\n");
    run.turn("t-sub", 1).await;
    run.turn("t-subtree", 0).await;
    write(&subtree.join("b.txt"), "b\n");
    write(&subtree.join("mod/m.txt"), "module\nin the worktree\n");
    run.turn("t-subtree", 1).await;

    for (thread, from, to) in [
        ("t-root", 0, 1),
        ("t-root", 1, 2),
        ("t-root", 0, 2),
        ("t-root", 2, 3),
        ("t-root", 3, 4),
        ("t-root", 0, 4),
        ("t-task", 0, 2),
        ("t-task", 2, 3),
        ("t-task", 0, 3),
        ("t-sub", 1, 2),
        ("t-sub", 0, 2),
        ("t-subtree", 1, 2),
    ] {
        run.step(
            &format!("diff {thread} {from}..{to}"),
            TURN_DIFF,
            json!({ "threadId": thread, "fromTurnCount": from, "toTurnCount": to }),
        )
        .await;
    }
    for (thread, to) in [("t-root", 4), ("t-task", 3), ("t-sub", 2), ("t-subtree", 2)] {
        run.step(
            &format!("full diff {thread} ..{to}"),
            "orchestration.getFullThreadDiff",
            json!({ "threadId": thread, "toTurnCount": to }),
        )
        .await;
    }

    // The conversation alone, back to the second turn; the repositories' snapshots at the
    // discarded runs are gone, and the next turn's diff starts at the turn the rewind kept.
    run.step(
        "rewind t-root to its second turn",
        DISPATCH,
        rollback("s-t-root-r2", "t-root", 2, Some(false)),
    )
    .await;
    quiet(db, "t-root", 4).await;
    write(&tracked.join("lib/lib.txt"), "alpha\n");
    run.turn("t-root", 4).await;
    run.step(
        "diff t-root 2..5 after the rewind",
        TURN_DIFF,
        json!({ "threadId": "t-root", "fromTurnCount": 2, "toTurnCount": 5 }),
    )
    .await;
    // Refused: files in the project's folder.
    run.step(
        "rewind t-root restoring files",
        DISPATCH,
        rollback("s-t-root-files", "t-root", 1, None),
    )
    .await;
    // The task folder with its repositories, back to its first turn.
    run.step(
        "rewind t-task to its first turn with its files",
        DISPATCH,
        rollback("s-t-task-r1", "t-task", 1, None),
    )
    .await;
    quiet(db, "t-task", 3).await;
    run.step(
        "rewind t-sub to its start",
        DISPATCH,
        rollback("s-t-sub-r0", "t-sub", 0, Some(false)),
    )
    .await;
    quiet(db, "t-sub", 2).await;
    run.step(
        "rewind t-subtree to its first turn with its files",
        DISPATCH,
        rollback("s-t-subtree-r1", "t-subtree", 1, None),
    )
    .await;
    quiet(db, "t-subtree", 2).await;

    for (name, repository) in [
        ("tracked", tracked.clone()),
        ("lib", tracked.join("lib")),
        ("vendor", tracked.join("vendor")),
        ("sub", sub.clone()),
        ("sub/mod", sub.join("mod")),
        ("subtree/mod", subtree.join("mod")),
    ] {
        run.replies
            .push(json!({ "step": format!("refs {name}"), "refs": refs(&repository) }));
    }
    for path in [
        task.join("README.md"),
        task.join("lib/lib.txt"),
        task.join("vendor/v.txt"),
        subtree.join("b.txt"),
        subtree.join("mod/m.txt"),
    ] {
        run.replies.push(json!({
            "step": format!("file {}", path.display()),
            "text": std::fs::read_to_string(&path).ok(),
        }));
    }
    run.replies
}

/// A repository with one commit on `main` holding `files`.
fn build_repository(path: &Path, files: &[(&str, &str)]) {
    repository(path);
    for (name, text) in files {
        write(&path.join(name), text);
    }
    git(path, &["add", "-A"]);
    git(path, &["commit", "-q", "-m", "first"]);
}

/// The folders the script works in.
fn build(root: &Path) -> Folders {
    let tracked = root.join("tracked");
    build_repository(
        &tracked,
        &[("README.md", "# Tracked\n"), (".gitignore", "vendor/\n")],
    );
    build_repository(&tracked.join("lib"), &[("lib.txt", "alpha\nbeta\n")]);
    build_repository(&tracked.join("vendor"), &[("v.txt", "vendor\n")]);
    let task = root.join("task");
    git(
        &tracked,
        &["worktree", "add", "-q", "-b", "feature", "../task"],
    );
    for name in ["lib", "vendor"] {
        let target = task.join(name);
        git(
            &tracked.join(name),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature",
                target.to_str().unwrap(),
            ],
        );
    }
    let module = root.join("module");
    build_repository(&module, &[("m.txt", "module\n")]);
    let sub = root.join("sub");
    build_repository(&sub, &[("README.md", "# Sub\n")]);
    git(
        &sub,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            module.to_str().unwrap(),
            "mod",
        ],
    );
    git(&sub, &["commit", "-q", "-m", "module"]);
    let subtree = root.join("subtree");
    git(
        &sub,
        &["worktree", "add", "-q", "-b", "feature", "../subtree"],
    );
    git(
        &subtree,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "-q",
            "--init",
        ],
    );
    Folders {
        tracked,
        task,
        sub,
        subtree,
    }
}

/// Records `task` as a task folder of `p-tracked`, as `TaskFolders.create` would have.
fn record_task_folder(db: &Path, folders: &Folders) {
    let task = folders.task.display().to_string();
    let repositories: Vec<Value> = ["lib", "vendor"]
        .iter()
        .map(|name| {
            json!({
                "repositoryPath": folders.tracked.join(name),
                "worktreePath": folders.task.join(name),
                "name": name,
            })
        })
        .collect();
    Connection::open(db)
        .unwrap()
        .execute(
            "INSERT INTO task_folders (root, real_root, project_id, project_root, anchor, \
               project_path, project_is_worktree, repositories_json, created_at) \
             VALUES (?1, ?1, 'p-tracked', ?2, ?2, ?1, 1, ?3, '2026-12-01T00:00:00.000Z')",
            rusqlite::params![
                task,
                folders.tracked.display().to_string(),
                Value::Array(repositories).to_string(),
            ],
        )
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    let folders = build(&root);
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
    for (index, (id, title, folder)) in [
        ("p-tracked", "Tracked", &folders.tracked),
        ("p-sub", "Sub", &folders.sub),
    ]
    .into_iter()
    .enumerate()
    {
        let project = json!({ "type": "project.create", "commandId": format!("s-{id}"), "projectId": id, "title": title, "workspaceRoot": folder });
        let exit = call(&mut socket, index as u64 + 1, "projects.mutate", &project).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }
    drop(socket);
    tokio::time::sleep(Duration::from_secs(1)).await;
    record_task_folder(&upstream_db, &folders);

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();

    let started = Instant::now();
    let upstream_replies = script(&upstream_address, &upstream_db, &folders).await;
    eprintln!(
        "upstream ran the script in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    // The folders as they were before upstream's script.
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
    let own_replies = script(&own_address, own.db.path(), &folders).await;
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
