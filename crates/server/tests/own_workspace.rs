//! Own mode's workspace: terminals, which run in Rust (`tern-server-terminals`).
//!
//! The tests need Node and an installed upstream checkout, and start shells, so each runs with a
//! scratch home whose profiles pin `PATH` to Node and the system's folders, and a scratch `TMPDIR`:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<empty scratch dir> \
//!   cargo test -p tern-server --test own_workspace -- --ignored <test> --nocapture
//! ```

mod harness;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::Own;

use harness::replay::*;
use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";

/// The shell profiles a login shell reads, each pinned to `path`, so a terminal never reaches
/// the developer's tools (`/etc/zprofile`'s `path_helper` adds Homebrew's folder before them).
const PROFILES: &[&str] = &[
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".zlogin",
    ".bash_profile",
    ".profile",
    ".bashrc",
];

/// A scratch home whose shell profiles keep `PATH` to `path`.
fn pinned_home(home: &Path, path: &str) {
    std::fs::create_dir_all(home).unwrap();
    for profile in PROFILES {
        std::fs::write(home.join(profile), format!("export PATH='{path}'\n")).unwrap();
    }
}

fn bridge_command(node: &Path, scratch: &Path) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    pinned_home(&home, &path);
    let mut command = source_bridge(node)
        .env("HOME", &home)
        .env("PATH", path)
        .env("SHELL", login_shell())
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    command
}

struct Setup {
    own: Arc<Own>,
    address: String,
    root: PathBuf,
}

async fn setup() -> Setup {
    // The bridge's log, which hosts the terminals, for a test that fails.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            std::env::var("RUST_LOG")
                .unwrap_or_else(|_| "warn,tern_server::bridge=info".to_owned()),
        )
        .with_writer(std::io::stderr)
        .try_init();
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let base = scratch.join("own");
    std::fs::create_dir_all(base.join("userdata")).unwrap();
    std::fs::write(
        base.join("userdata/settings.json"),
        settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let (own, address) = start_own(&base).await;
    own.attach_bridge(bridge_command(&node, &scratch));
    let mut socket = open(&address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await["_tag"],
        "Success"
    );
    Setup { own, address, root }
}

/// The text a terminal stream printed so far.
fn printed(items: &[Value]) -> String {
    items
        .iter()
        .filter(|item| item["type"] == "output")
        .filter_map(|item| item["data"].as_str())
        .collect()
}

/// Terminals in own mode: one opens in the thread's project folder and runs what is written to
/// it, the metadata stream lists it, `terminal.close` stops it, and deleting the thread stops
/// the terminals it still has (`terminal.cleanup`).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn terminals() {
    let Setup { own, address, root } = setup().await;
    let mut socket = open(&address).await;
    let exit = call(
        &mut socket,
        2,
        DISPATCH,
        &create_thread("t-term", "multi-turn"),
    )
    .await;
    assert_eq!(exit["_tag"], "Success", "{exit}");

    let mut metadata_socket = open(&address).await;
    start_stream(
        &mut metadata_socket,
        1,
        "subscribeTerminalMetadata",
        &json!({}),
    )
    .await;
    let mut metadata = Streamed::default();
    collect(
        &mut metadata_socket,
        1,
        &mut metadata,
        |items| !items.is_empty(),
        Duration::from_secs(60),
    )
    .await;
    assert_eq!(
        metadata.items[0]["type"], "snapshot",
        "{:?}",
        metadata.items
    );

    let cwd = root.join("main");
    let attach = |terminal: &str| {
        json!({
            "threadId": "t-term",
            "terminalId": terminal,
            "cwd": cwd,
            "cols": 80,
            "rows": 24,
        })
    };
    start_stream(&mut socket, 3, "terminal.attach", &attach("first")).await;
    let mut first = Streamed::default();
    collect(
        &mut socket,
        3,
        &mut first,
        |items| {
            items
                .iter()
                .any(|item| item["type"] == "started" || item["type"] == "snapshot")
        },
        Duration::from_secs(60),
    )
    .await;
    assert!(first.exit.is_none(), "{:?}", first.exit);

    let write = json!({ "threadId": "t-term", "terminalId": "first", "data": "echo tern-$((40+2)) \"$PWD\"\r" });
    let exit = call_beside(&mut socket, 4, "terminal.write", &write, 3, &mut first).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let expected = format!("tern-42 {}", cwd.display());
    collect(
        &mut socket,
        3,
        &mut first,
        |items| printed(items).contains(&expected),
        Duration::from_secs(30),
    )
    .await;
    assert!(
        printed(&first.items).contains(&expected),
        "{}\n{:?}",
        printed(&first.items),
        first.items
    );

    collect(
        &mut metadata_socket,
        1,
        &mut metadata,
        |items| {
            items
                .iter()
                .any(|item| item["type"] == "upsert" && item["terminal"]["terminalId"] == "first")
        },
        Duration::from_secs(30),
    )
    .await;
    assert!(
        metadata
            .items
            .iter()
            .any(|item| item["type"] == "upsert" && item["terminal"]["terminalId"] == "first"),
        "{:?}",
        metadata.items
    );

    let resize = json!({ "threadId": "t-term", "terminalId": "first", "cols": 100, "rows": 30 });
    let exit = call_beside(&mut socket, 5, "terminal.resize", &resize, 3, &mut first).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let close = json!({ "threadId": "t-term", "terminalId": "first", "deleteHistory": true });
    let exit = call_beside(&mut socket, 6, "terminal.close", &close, 3, &mut first).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    collect(
        &mut socket,
        3,
        &mut first,
        |items| {
            items
                .iter()
                .any(|item| item["type"] == "closed" || item["type"] == "exited")
        },
        Duration::from_secs(30),
    )
    .await;

    // A terminal the thread still has when it is deleted stops with it.
    let mut second_socket = open(&address).await;
    start_stream(&mut second_socket, 1, "terminal.attach", &attach("second")).await;
    let mut second = Streamed::default();
    collect(
        &mut second_socket,
        1,
        &mut second,
        |items| {
            items
                .iter()
                .any(|item| item["type"] == "started" || item["type"] == "snapshot")
        },
        Duration::from_secs(60),
    )
    .await;
    let delete =
        json!({ "type": "thread.delete", "commandId": "s-t-term-delete", "threadId": "t-term" });
    let exit = call_beside(&mut socket, 7, DISPATCH, &delete, 3, &mut first).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let started = Instant::now();
    while !metadata
        .items
        .iter()
        .any(|item| item["type"] == "remove" && item["terminalId"] == "second")
    {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the deleted thread's terminal stayed: {:?}",
            metadata.items
        );
        collect(
            &mut metadata_socket,
            1,
            &mut metadata,
            |_| false,
            Duration::from_millis(500),
        )
        .await;
    }
    drop(own);
}

fn launch(command: &str, thread: &str, strategy: Value) -> Value {
    json!({
        "commandId": command,
        "threadId": thread,
        "projectId": "p-main",
        "title": format!("Thread {thread}"),
        "generateTitle": false,
        "modelSelection": { "instanceId": "devReplay", "model": "multi-turn" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "workspaceStrategy": strategy,
        "initialMessage": { "messageId": format!("m-{thread}"), "text": "Fix the build", "attachments": [] },
    })
}

/// The project's setup script, written as a project copied from T3 Code holds it.
fn set_setup_script(db: &Path, command: &str) {
    let connection = rusqlite::Connection::open(db).unwrap();
    connection.busy_timeout(Duration::from_secs(10)).unwrap();
    let scripts = json!([{
        "id": "setup",
        "name": "Setup",
        "command": command,
        "icon": "configure",
        "runOnWorktreeCreate": true,
        // Waited for before the turn starts, so a failure fails the run.
        "async": false,
    }]);
    connection
        .execute(
            "UPDATE projection_projects SET scripts_json = ?1 WHERE project_id = 'p-main'",
            [scripts.to_string()],
        )
        .unwrap();
}

/// A thread's branch and worktree as the shell has them.
fn workspace_of(db: &Path, thread: &str) -> (Option<String>, Option<String>) {
    rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .query_row(
            "SELECT json_extract(payload_json, '$.branch'), json_extract(payload_json, '$.worktreePath') \
             FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [thread],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

fn run_status(db: &Path, thread: &str) -> String {
    rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .query_row(
            "SELECT status FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
            [thread],
            |row| row.get(0),
        )
        .unwrap()
}

fn item_titles(db: &Path, thread: &str) -> Vec<String> {
    let connection =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let mut statement = connection
        .prepare(
            "SELECT json_extract(payload_json, '$.title') FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 ORDER BY ordinal",
        )
        .unwrap();
    statement
        .query_map([thread], |row| row.get::<_, Option<String>>(0))
        .unwrap()
        .filter_map(|title| title.unwrap())
        .collect()
}

/// Launches into worktrees in own mode: the checks before anything is written, a new worktree
/// on a temporary branch whose setup script runs in it before the turn, the notice when the
/// branch cannot be renamed (no text generator here), a launch into that worktree, and a launch
/// on a named branch whose setup script fails, which fails the run.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn worktree_launches() {
    let Setup { own, address, root } = setup().await;
    let repository = root.join("main");
    harness::git(&repository, &["init", "-q"]);
    std::fs::write(repository.join("README.md"), "tern\n").unwrap();
    harness::git(&repository, &["add", "."]);
    harness::git(&repository, &["commit", "-qm", "first"]);
    let db = own.db.path().to_owned();
    let mut socket = open(&address).await;
    // tern sends no scripts; a project copied from T3 Code carries them.
    set_setup_script(&db, "printf prepared > setup.txt");

    // Refused before anything is written.
    let exit = call(
        &mut socket,
        3,
        "orchestration.launchThread",
        &launch(
            "c-bad-base",
            "t-bad-base",
            json!({ "type": "worktree", "baseRef": "nope" }),
        ),
    )
    .await;
    assert_eq!(exit["_tag"], "Failure", "{exit}");
    let error = &exit["cause"][0]["error"];
    assert_eq!(error["_tag"], "OrchestrationV2ThreadLaunchError", "{exit}");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .starts_with("Base ref \"nope\" does not resolve to a commit"),
        "{exit}"
    );
    let exit = call(
        &mut socket,
        4,
        "orchestration.launchThread",
        &launch(
            "c-taken",
            "t-taken",
            json!({ "type": "worktree", "baseRef": "main", "branch": "main" }),
        ),
    )
    .await;
    assert_eq!(
        exit["cause"][0]["error"]["message"], "Branch \"main\" already exists in project \"Main\".",
        "{exit}"
    );

    // A new worktree on a temporary branch.
    let exit = call(
        &mut socket,
        5,
        "orchestration.launchThread",
        &launch(
            "c-wt",
            "t-wt",
            json!({ "type": "worktree", "baseRef": "main" }),
        ),
    )
    .await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    settle(&db, "t-wt", 1).await;
    assert_eq!(run_status(&db, "t-wt"), "completed");
    let (branch, worktree) = workspace_of(&db, "t-wt");
    let (branch, worktree) = (branch.unwrap(), PathBuf::from(worktree.unwrap()));
    assert!(branch.starts_with("t3/"), "{branch}");
    assert_eq!(
        std::fs::read_to_string(worktree.join("setup.txt")).unwrap(),
        "prepared"
    );
    let titles = item_titles(&db, "t-wt");
    assert!(titles.contains(&"Workspace ready".to_owned()), "{titles:?}");
    assert!(
        titles.contains(&"Branch not renamed".to_owned()),
        "{titles:?}"
    );

    // Into the worktree another thread made: its branch is recorded and the script runs again.
    std::fs::remove_file(worktree.join("setup.txt")).unwrap();
    let exit = call(
        &mut socket,
        6,
        "orchestration.launchThread",
        &launch(
            "c-existing",
            "t-existing",
            json!({ "type": "existing_worktree", "worktreePath": worktree }),
        ),
    )
    .await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    settle(&db, "t-existing", 1).await;
    assert_eq!(run_status(&db, "t-existing"), "completed");
    assert_eq!(
        workspace_of(&db, "t-existing"),
        (Some(branch.clone()), Some(worktree.display().to_string()))
    );
    assert!(worktree.join("setup.txt").exists());

    // A setup script that fails fails the run, which keeps its worktree.
    set_setup_script(&db, "exit 3");
    let exit = call(
        &mut socket,
        8,
        "orchestration.launchThread",
        &launch(
            "c-named",
            "t-named",
            json!({ "type": "worktree", "baseRef": "main", "branch": "fix/build" }),
        ),
    )
    .await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    settle(&db, "t-named", 1).await;
    assert_eq!(run_status(&db, "t-named"), "failed");
    let (branch, worktree) = workspace_of(&db, "t-named");
    assert_eq!(branch.as_deref(), Some("fix/build"));
    assert!(PathBuf::from(worktree.unwrap()).exists());
    let titles = item_titles(&db, "t-named");
    assert!(
        titles.contains(&"Workspace preparation failed".to_owned()),
        "{titles:?}"
    );
    drop(own);
}

/// A project's settle script, which runs in a thread's worktree once the thread settles.
fn set_settle_script(db: &Path, command: &str) {
    let connection = rusqlite::Connection::open(db).unwrap();
    connection.busy_timeout(Duration::from_secs(10)).unwrap();
    let scripts = json!([{
        "id": "settle",
        "name": "Settle",
        "command": command,
        "icon": "configure",
        "runOnWorktreeCreate": false,
        "runOnSettle": true,
    }]);
    connection
        .execute(
            "UPDATE projection_projects SET scripts_json = ?1 WHERE project_id = 'p-main'",
            [scripts.to_string()],
        )
        .unwrap();
}

/// Moves every time a thread's activity is read from back to `at`, as if nobody had touched it
/// since.
fn age(db: &Path, thread: &str, at: &str) {
    let connection = rusqlite::Connection::open(db).unwrap();
    connection.busy_timeout(Duration::from_secs(10)).unwrap();
    connection
        .execute(
            "UPDATE orchestration_v2_projection_messages SET updated_at = ?2 WHERE thread_id = ?1",
            [thread, at],
        )
        .unwrap();
    connection
        .execute(
            "UPDATE orchestration_v2_projection_runs SET requested_at = ?2, completed_at = ?2, \
             payload_json = json_set(payload_json, '$.startedAt', ?2) WHERE thread_id = ?1",
            [thread, at],
        )
        .unwrap();
}

fn settled(db: &Path, thread: &str) -> (Option<String>, Option<String>) {
    rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .query_row(
            "SELECT json_extract(payload_json, '$.settledOverride'), json_extract(payload_json, '$.settledAt') \
             FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [thread],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

async fn wait_for_file(path: &Path) {
    let started = Instant::now();
    while !path.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{} never appeared",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Automatic settlement in own mode: a thread quiet for longer than the setting's seven days
/// settles at its last activity and runs the project's settle script in its worktree, a thread
/// whose terminal still runs a program stays open until the program ends, and a recent thread
/// stays open.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn automatic_settlement() {
    let Setup { own, address, root } = setup().await;
    let repository = root.join("main");
    harness::git(&repository, &["init", "-q"]);
    std::fs::write(repository.join("README.md"), "tern\n").unwrap();
    harness::git(&repository, &["add", "."]);
    harness::git(&repository, &["commit", "-qm", "first"]);
    let db = own.db.path().to_owned();
    let mut socket = open(&address).await;
    set_settle_script(&db, "printf settled > settled.txt");

    for (id, thread) in [(2, "t-quiet"), (3, "t-busy"), (4, "t-recent")] {
        let exit = call(
            &mut socket,
            id,
            "orchestration.launchThread",
            &launch(
                &format!("c-{thread}"),
                thread,
                json!({ "type": "worktree", "baseRef": "main" }),
            ),
        )
        .await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
        settle(&db, thread, 1).await;
        assert_eq!(run_status(&db, thread), "completed");
    }
    let last_activity = "2026-01-02T03:04:05.000Z";
    age(&db, "t-quiet", last_activity);
    age(&db, "t-busy", last_activity);

    // A program still running in the busy thread's terminal.
    let busy_worktree = PathBuf::from(workspace_of(&db, "t-busy").1.unwrap());
    let attach = json!({ "threadId": "t-busy", "terminalId": "work", "cwd": busy_worktree, "cols": 80, "rows": 24 });
    let mut terminal_socket = open(&address).await;
    start_stream(&mut terminal_socket, 1, "terminal.attach", &attach).await;
    let mut terminal = Streamed::default();
    collect(
        &mut terminal_socket,
        1,
        &mut terminal,
        |items| {
            items
                .iter()
                .any(|item| item["type"] == "started" || item["type"] == "snapshot")
        },
        Duration::from_secs(60),
    )
    .await;
    let write = json!({ "threadId": "t-busy", "terminalId": "work", "data": "sleep 600\r" });
    assert_eq!(
        call(&mut socket, 5, "terminal.write", &write).await["_tag"],
        "Success"
    );
    // The terminal manager notices a running program on its next poll.
    tokio::time::sleep(Duration::from_secs(3)).await;

    own.threads.sweep().await;
    assert_eq!(
        settled(&db, "t-quiet"),
        (Some("settled".into()), Some(last_activity.into()))
    );
    assert_eq!(settled(&db, "t-busy"), (None, None));
    assert_eq!(settled(&db, "t-recent"), (None, None));
    let quiet_worktree = PathBuf::from(workspace_of(&db, "t-quiet").1.unwrap());
    wait_for_file(&quiet_worktree.join("settled.txt")).await;
    assert!(!busy_worktree.join("settled.txt").exists());

    // Once the program ends, the next sweep settles the busy thread too.
    let close = json!({ "threadId": "t-busy", "terminalId": "work" });
    assert_eq!(
        call(&mut socket, 6, "terminal.close", &close).await["_tag"],
        "Success"
    );
    own.threads.sweep().await;
    assert_eq!(settled(&db, "t-busy").0.as_deref(), Some("settled"));
    wait_for_file(&busy_worktree.join("settled.txt")).await;
    assert_eq!(settled(&db, "t-recent"), (None, None));
    drop(own);
}

/// The normal RPC launch and settle commands see the same task folder. The provider is Replay,
/// and the only repositories and scripts are fixtures inside the harness's scratch directory.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn tracked_folder_launch_and_settlement() {
    let Setup { own, address, root } = setup().await;
    let project = root.join("main").canonicalize().unwrap();
    let first = project.join("nested/first");
    let excluded = project.join("nested/z-excluded");
    for repository in [&first, &excluded] {
        std::fs::create_dir_all(repository).unwrap();
        harness::git(repository, &["init", "-qb", "main"]);
        std::fs::write(repository.join("README.md"), "source\n").unwrap();
        harness::git(repository, &["add", "."]);
        harness::git(repository, &["commit", "-qm", "first"]);
    }
    std::fs::write(project.join("notes"), "linked source file").unwrap();
    let db = own.db.path().to_owned();
    set_setup_script(&db, "printf ready > setup-resource");
    let mut socket = open(&address).await;
    let method = "orchestration.launchThread";
    let config = project.join("t3.json");
    std::fs::write(
        &config,
        r#"{"worktreeLayout":{"create":"touch unexpected"}}"#,
    )
    .unwrap();
    let custom = launch(
        "c-tracked-custom",
        "t-tracked-custom",
        json!({
            "type": "worktree", "baseRef": "HEAD",
        }),
    );
    let exit = call(&mut socket, 1, method, &custom).await;
    assert_eq!(exit["_tag"], "Failure", "{exit}");
    assert!(
        exit["cause"][0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("worktree layout command")
    );
    assert!(!project.join("unexpected").exists());
    std::fs::remove_file(config).unwrap();
    let refused = launch(
        "c-tracked-denied",
        "t-tracked-denied",
        json!({
            "type": "worktree", "baseRef": "HEAD", "repositories": [{ "path": root }],
        }),
    );
    let exit = call(&mut socket, 2, method, &refused).await;
    assert_eq!(exit["_tag"], "Failure", "{exit}");
    assert!(
        exit["cause"][0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not a tracked Git repository")
    );

    let request = launch(
        "c-tracked",
        "t-tracked",
        json!({
            "type": "worktree", "baseRef": "HEAD", "branch": "task",
            "repositories": [{ "path": first }],
        }),
    );
    let exit = call(&mut socket, 3, method, &request).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    settle(&db, "t-tracked", 1).await;
    assert_eq!(run_status(&db, "t-tracked"), "completed");
    let (branch, path) = workspace_of(&db, "t-tracked");
    assert_eq!(branch.as_deref(), Some("task"));
    let path = PathBuf::from(path.unwrap());
    let checkout = path.join("nested/first");
    assert!(checkout.join(".git").is_file());
    assert!(!path.join("nested/z-excluded").exists());
    assert_eq!(
        std::fs::read_link(path.join("notes")).unwrap(),
        project.join("notes")
    );
    assert_eq!(
        std::fs::read_to_string(path.join("setup-resource")).unwrap(),
        "ready"
    );

    let connection =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let (project_path, checkouts): (String, String) = connection
        .query_row(
            "SELECT project_path, repositories_json FROM task_folders WHERE project_id = 'p-main'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(Path::new(&project_path), path);
    assert_eq!(
        serde_json::from_str::<Value>(&checkouts).unwrap(),
        json!([
            { "name": "first", "repositoryPath": first, "worktreePath": checkout }
        ])
    );
    let exit = call(&mut socket, 4, method, &request).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    assert_eq!(exit["value"]["resumed"], true, "{exit}");
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM task_folders", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );

    // Checkout of the second repository fails after the first was made. The thread never
    // binds to the failed attempt, and the earlier successful thread stays intact.
    std::fs::write(
        excluded.join("t3.json"),
        r#"{"worktreeSparsePatternsPath":"missing-patterns"}"#,
    )
    .unwrap();
    harness::git(&excluded, &["add", "t3.json"]);
    harness::git(&excluded, &["commit", "-qm", "Missing patterns"]);
    let fails = launch(
        "c-tracked-fails",
        "t-tracked-fails",
        json!({
            "type": "worktree", "baseRef": "HEAD", "branch": "failed-attempt",
        }),
    );
    let exit = call(&mut socket, 5, method, &fails).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    settle(&db, "t-tracked-fails", 1).await;
    assert_eq!(run_status(&db, "t-tracked-fails"), "failed");
    assert_eq!(workspace_of(&db, "t-tracked-fails").1, None);
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM task_folders", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1,
    );
    let repository = first.clone();
    let output = tokio::task::spawn_blocking(move || {
        tern_server_vcs::git::Call::new(
            "test.taskWorktrees",
            repository.to_str().unwrap(),
            &["worktree", "list", "--porcelain"],
        )
        .timeout(Duration::from_secs(5))
        .run()
        .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(output.exit_code, 0);
    let registered = &output.stdout;
    assert_eq!(
        registered
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count(),
        2,
        "{registered}"
    );
    assert!(!registered.contains("failed-attempt"), "{registered}");

    set_settle_script(&db, "rm setup-resource && printf cleaned > settled.txt");
    let exit = call(
        &mut socket,
        6,
        DISPATCH,
        &json!({
            "type": "thread.settle", "commandId": "c-tracked-settle", "threadId": "t-tracked",
        }),
    )
    .await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    wait_for_file(&path.join("settled.txt")).await;
    assert!(!path.join("setup-resource").exists());
    assert!(!project.join("settled.txt").exists());
    assert!(checkout.join(".git").is_file());
    assert!(first.join(".git").is_dir());
    assert!(excluded.join(".git").is_dir());
}
