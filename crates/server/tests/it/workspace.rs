//! Own mode's workspace: terminals, launches into worktrees and tracked folders, and settlement,
//! with turns on a provider that runs in the test process (`common::fake_provider`), so no Node
//! or model runs. Terminals and scripts start the login shell.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tern_server::own::Own;

use crate::common::replay::*;
use crate::common::{self, *};

const DISPATCH: &str = "orchestration.dispatchCommand";

struct Setup {
    own: Arc<Own>,
    address: String,
    root: PathBuf,
    _dir: tempfile::TempDir,
}

async fn setup() -> TestResult<Setup> {
    let dir = tempfile::tempdir()?;
    let scratch = tern_server_files::canonicalize(dir.path())?;
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main"))?;
    let base = scratch.join("own");
    std::fs::create_dir_all(base.join("userdata"))?;
    // Terminals and scripts start their shells in a scratch home, away from the developer's
    // startup files and history.
    let home = scratch.join("home");
    std::fs::create_dir_all(&home)?;
    let (own, address) = start_own_with(&base, scratch_tools(&home)).await?;
    fake_provider::attach(&own);
    let mut socket = open(&address).await?;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await?["_tag"],
        "Success"
    );
    Ok(Setup {
        own,
        address,
        root,
        _dir: dir,
    })
}

/// A thread on the fake provider.
fn thread(thread: &str) -> Value {
    let mut create = create_thread(thread, "default");
    create["modelSelection"] = fake_provider::selection();
    create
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
async fn terminals() -> TestResult {
    let Setup {
        own,
        address,
        root,
        _dir,
    } = setup().await?;
    let mut socket = open(&address).await?;
    let exit = call(&mut socket, 2, DISPATCH, &thread("t-term")).await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");

    let mut metadata_socket = open(&address).await?;
    start_stream(
        &mut metadata_socket,
        1,
        "subscribeTerminalMetadata",
        &json!({}),
    )
    .await?;
    let mut metadata = Streamed::default();
    collect(
        &mut metadata_socket,
        1,
        &mut metadata,
        |items| !items.is_empty(),
        Duration::from_secs(60),
    )
    .await?;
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
    start_stream(&mut socket, 3, "terminal.attach", &attach("first")).await?;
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
    .await?;
    assert!(first.exit.is_none(), "{:?}", first.exit);

    let print = if cfg!(windows) {
        "\"tern-$(40+2) $PWD\"\r"
    } else {
        "echo tern-$((40+2)) \"$PWD\"\r"
    };
    let write = json!({ "threadId": "t-term", "terminalId": "first", "data": print });
    let exit = call_beside(&mut socket, 4, "terminal.write", &write, 3, &mut first).await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let expected = format!("tern-42 {}", cwd.display());
    collect(
        &mut socket,
        3,
        &mut first,
        |items| printed(items).contains(&expected),
        Duration::from_secs(30),
    )
    .await?;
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
    .await?;
    assert!(
        metadata
            .items
            .iter()
            .any(|item| item["type"] == "upsert" && item["terminal"]["terminalId"] == "first"),
        "{:?}",
        metadata.items
    );

    let resize = json!({ "threadId": "t-term", "terminalId": "first", "cols": 100, "rows": 30 });
    let exit = call_beside(&mut socket, 5, "terminal.resize", &resize, 3, &mut first).await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let close = json!({ "threadId": "t-term", "terminalId": "first", "deleteHistory": true });
    let exit = call_beside(&mut socket, 6, "terminal.close", &close, 3, &mut first).await?;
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
    .await?;

    // A terminal the thread still has when it is deleted stops with it.
    let mut second_socket = open(&address).await?;
    start_stream(&mut second_socket, 1, "terminal.attach", &attach("second")).await?;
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
    .await?;
    let delete =
        json!({ "type": "thread.delete", "commandId": "s-t-term-delete", "threadId": "t-term" });
    let exit = call_beside(&mut socket, 7, DISPATCH, &delete, 3, &mut first).await?;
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
        .await?;
    }
    drop(own);
    Ok(())
}

fn launch(command: &str, thread: &str, strategy: Value) -> Value {
    json!({
        "commandId": command,
        "threadId": thread,
        "projectId": "p-main",
        "title": format!("Thread {thread}"),
        "generateTitle": false,
        "modelSelection": fake_provider::selection(),
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "workspaceStrategy": strategy,
        "initialMessage": { "messageId": format!("m-{thread}"), "text": "Fix the build", "attachments": [] },
    })
}

/// The project's setup script, written as a project copied from T3 Code holds it.
fn set_setup_script(db: &Path, command: &str) -> rusqlite::Result<()> {
    let connection = rusqlite::Connection::open(db)?;
    connection.busy_timeout(Duration::from_secs(10))?;
    let scripts = json!([{
        "id": "setup",
        "name": "Setup",
        "command": command,
        "icon": "configure",
        "runOnWorktreeCreate": true,
        // Waited for before the turn starts, so a failure fails the run.
        "async": false,
    }]);
    connection.execute(
        "UPDATE projection_projects SET scripts_json = ?1 WHERE project_id = 'p-main'",
        [scripts.to_string()],
    )?;
    Ok(())
}

/// A thread's branch and worktree as the shell has them.
fn workspace_of(db: &Path, thread: &str) -> rusqlite::Result<(Option<String>, Option<String>)> {
    rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?
        .query_row(
            "SELECT json_extract(payload_json, '$.branch'), json_extract(payload_json, '$.worktreePath') \
             FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [thread],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
}

fn run_status(db: &Path, thread: &str) -> rusqlite::Result<String> {
    rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?
        .query_row(
            "SELECT status FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
            [thread],
            |row| row.get(0),
        )
}

fn item_titles(db: &Path, thread: &str) -> rusqlite::Result<Vec<String>> {
    let connection =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut statement = connection.prepare(
        "SELECT json_extract(payload_json, '$.title') FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 ORDER BY ordinal",
    )?;
    let mut titles = Vec::new();
    for title in statement.query_map([thread], |row| row.get::<_, Option<String>>(0))? {
        if let Some(title) = title? {
            titles.push(title);
        }
    }
    Ok(titles)
}

/// Launches into worktrees in own mode: the checks before anything is written, a new worktree
/// on a temporary branch whose setup script runs in it before the turn, the notice when the
/// branch cannot be renamed (no text generator here), a launch into that worktree, and a launch
/// on a named branch whose setup script fails, which fails the run.
#[tokio::test(flavor = "multi_thread")]
async fn worktree_launches() -> TestResult {
    let Setup {
        own,
        address,
        root,
        _dir,
    } = setup().await?;
    let repository = root.join("main");
    common::git(&repository, &["init", "-q"])?;
    std::fs::write(repository.join("README.md"), "tern\n")?;
    common::git(&repository, &["add", "."])?;
    common::git(&repository, &["commit", "-qm", "first"])?;
    let db = own.db.path().to_owned();
    let mut socket = open(&address).await?;
    // tern sends no scripts; a project copied from T3 Code carries them.
    set_setup_script(&db, &writes("prepared", "setup.txt"))?;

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
    .await?;
    assert_eq!(exit["_tag"], "Failure", "{exit}");
    let error = &exit["cause"][0]["error"];
    assert_eq!(error["_tag"], "OrchestrationV2ThreadLaunchError", "{exit}");
    assert!(
        error["message"]
            .as_str()
            .ok_or("fixture RPC error has no message text")?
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
    .await?;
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
    .await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    settle(&db, "t-wt", 1).await;
    assert_eq!(run_status(&db, "t-wt")?, "completed");
    let (branch, worktree) = workspace_of(&db, "t-wt")?;
    let (branch, worktree) = (
        branch.ok_or("fixture worktree has no branch")?,
        PathBuf::from(worktree.ok_or("fixture thread has no worktree")?),
    );
    assert!(branch.starts_with("tern/"), "{branch}");
    // With `worktreesDirectory` empty, it goes under the home's `.tern/worktrees`, here the
    // scratch home the server's Git runs with.
    let home = root
        .parent()
        .ok_or("fixture root has no parent")?
        .join("home");
    assert_eq!(
        worktree.parent(),
        Some(home.join(".tern/worktrees/main").as_path()),
        "{}",
        worktree.display()
    );
    assert_eq!(
        std::fs::read_to_string(worktree.join("setup.txt"))?,
        "prepared"
    );
    let titles = item_titles(&db, "t-wt")?;
    assert!(titles.contains(&"Workspace ready".to_owned()), "{titles:?}");
    assert!(
        titles.contains(&"Branch not renamed".to_owned()),
        "{titles:?}"
    );

    // Into the worktree another thread made: its branch is recorded and the script runs again.
    std::fs::remove_file(worktree.join("setup.txt"))?;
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
    .await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    settle(&db, "t-existing", 1).await;
    assert_eq!(run_status(&db, "t-existing")?, "completed");
    assert_eq!(
        workspace_of(&db, "t-existing")?,
        (Some(branch.clone()), Some(worktree.display().to_string()))
    );
    assert!(worktree.join("setup.txt").exists());

    // A setup script that fails fails the run, which keeps its worktree.
    set_setup_script(&db, "exit 3")?;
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
    .await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    settle(&db, "t-named", 1).await;
    assert_eq!(run_status(&db, "t-named")?, "failed");
    let (branch, worktree) = workspace_of(&db, "t-named")?;
    assert_eq!(branch.as_deref(), Some("fix/build"));
    assert!(PathBuf::from(worktree.ok_or("fixture thread has no worktree")?).exists());
    let titles = item_titles(&db, "t-named")?;
    assert!(
        titles.contains(&"Workspace preparation failed".to_owned()),
        "{titles:?}"
    );
    drop(own);
    Ok(())
}

/// A checkout read follows Git and leaves the branch recorded at launch intact.
#[tokio::test(flavor = "multi_thread")]
async fn checkout_status_follows_external_worktree_switches() -> TestResult {
    let Setup {
        own,
        address,
        root,
        _dir,
    } = setup().await?;
    let repository = root.join("main");
    common::git(&repository, &["init", "-qb", "main"])?;
    common::git(&repository, &["commit", "--allow-empty", "-qm", "first"])?;
    let db = own.db.path();
    let mut socket = open(&address).await?;
    let launched = call(
        &mut socket,
        2,
        "orchestration.launchThread",
        &launch(
            "c-head",
            "t-head",
            json!({"type": "worktree", "baseRef": "main", "branch": "feat/recorded"}),
        ),
    )
    .await?;
    assert_eq!(launched["_tag"], "Success", "{launched}");
    settle(db, "t-head", 1).await;
    assert_eq!(run_status(db, "t-head")?, "completed");
    let recorded = workspace_of(db, "t-head")?;
    assert_eq!(recorded.0.as_deref(), Some("feat/recorded"));
    let worktree = Path::new(
        recorded
            .1
            .as_deref()
            .ok_or("fixture thread has no recorded worktree")?,
    );
    let input = json!({"cwd": worktree, "localOnly": true});

    let initial = call(&mut socket, 3, "vcs.refreshStatus", &input).await?;
    assert_eq!(initial["value"]["refName"], "feat/recorded", "{initial}");

    common::git(worktree, &["switch", "-qc", "feat/actual"])?;
    let moved = call(&mut socket, 4, "vcs.refreshStatus", &input).await?;
    assert_eq!(moved["value"]["refName"], "feat/actual", "{moved}");

    common::git(worktree, &["switch", "-q", "--detach"])?;
    let detached = call(&mut socket, 5, "vcs.refreshStatus", &input).await?;
    assert_eq!(detached["value"]["isRepo"], true, "{detached}");
    assert_eq!(detached["value"]["refName"], Value::Null, "{detached}");

    common::git(
        &repository,
        &[
            "worktree",
            "remove",
            worktree
                .to_str()
                .ok_or("fixture worktree path is not UTF-8")?,
        ],
    )?;
    let gone = call(&mut socket, 6, "vcs.refreshStatus", &input).await?;
    assert!(
        gone["_tag"] == "Failure" || gone["value"]["isRepo"] == false,
        "{gone}"
    );
    assert_eq!(workspace_of(db, "t-head")?, recorded);
    Ok(())
}

/// A project's settle script, which runs in a thread's worktree once the thread settles.
fn set_settle_script(db: &Path, command: &str) -> rusqlite::Result<()> {
    let connection = rusqlite::Connection::open(db)?;
    connection.busy_timeout(Duration::from_secs(10))?;
    let scripts = json!([{
        "id": "settle",
        "name": "Settle",
        "command": command,
        "icon": "configure",
        "runOnWorktreeCreate": false,
        "runOnSettle": true,
    }]);
    connection.execute(
        "UPDATE projection_projects SET scripts_json = ?1 WHERE project_id = 'p-main'",
        [scripts.to_string()],
    )?;
    Ok(())
}

/// Moves every time a thread's activity is read from back to `at`, as if nobody had touched it
/// since.
fn age(db: &Path, thread: &str, at: &str) -> rusqlite::Result<()> {
    let connection = rusqlite::Connection::open(db)?;
    connection.busy_timeout(Duration::from_secs(10))?;
    connection.execute(
        "UPDATE orchestration_v2_projection_messages SET updated_at = ?2 WHERE thread_id = ?1",
        [thread, at],
    )?;
    connection.execute(
        "UPDATE orchestration_v2_projection_runs SET requested_at = ?2, completed_at = ?2, \
             payload_json = json_set(payload_json, '$.startedAt', ?2) WHERE thread_id = ?1",
        [thread, at],
    )?;
    Ok(())
}

fn settled(db: &Path, thread: &str) -> rusqlite::Result<(Option<String>, Option<String>)> {
    rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?
        .query_row(
            "SELECT json_extract(payload_json, '$.settledOverride'), json_extract(payload_json, '$.settledAt') \
             FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [thread],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
}

async fn wait_for_file(path: &Path) -> TestResult {
    let started = Instant::now();
    while !path.exists() {
        if started.elapsed() >= Duration::from_secs(30) {
            return Err(format!("{} never appeared", path.display()).into());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ok(())
}

/// Automatic settlement in own mode: a thread quiet for longer than the setting's seven days
/// settles at its last activity and runs the project's settle script in its worktree, a thread
/// whose terminal still runs a program stays open until the program ends, and a recent thread
/// stays open.
#[tokio::test(flavor = "multi_thread")]
async fn automatic_settlement() -> TestResult {
    let Setup {
        own,
        address,
        root,
        _dir,
    } = setup().await?;
    let repository = root.join("main");
    common::git(&repository, &["init", "-q"])?;
    std::fs::write(repository.join("README.md"), "tern\n")?;
    common::git(&repository, &["add", "."])?;
    common::git(&repository, &["commit", "-qm", "first"])?;
    let db = own.db.path().to_owned();
    let mut socket = open(&address).await?;
    set_settle_script(&db, &writes("settled", "settled.txt"))?;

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
        .await?;
        assert_eq!(exit["_tag"], "Success", "{exit}");
        settle(&db, thread, 1).await;
        assert_eq!(run_status(&db, thread)?, "completed");
    }
    let last_activity = "2026-01-02T03:04:05.000Z";
    age(&db, "t-quiet", last_activity)?;
    age(&db, "t-busy", last_activity)?;

    // A program still running in the busy thread's terminal.
    let busy_worktree = PathBuf::from(
        workspace_of(&db, "t-busy")?
            .1
            .ok_or("busy fixture thread has no worktree")?,
    );
    let attach = json!({ "threadId": "t-busy", "terminalId": "work", "cwd": busy_worktree, "cols": 80, "rows": 24 });
    let mut terminal_socket = open(&address).await?;
    start_stream(&mut terminal_socket, 1, "terminal.attach", &attach).await?;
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
    .await?;
    // PowerShell's own `sleep` is no program.
    let wait = if cfg!(windows) {
        "ping -n 600 127.0.0.1\r"
    } else {
        "sleep 600\r"
    };
    let write = json!({ "threadId": "t-busy", "terminalId": "work", "data": wait });
    assert_eq!(
        call(&mut socket, 5, "terminal.write", &write).await?["_tag"],
        "Success"
    );
    // The terminal manager notices a running program on its next poll.
    tokio::time::sleep(Duration::from_secs(3)).await;

    own.threads.sweep().await;
    assert_eq!(
        settled(&db, "t-quiet")?,
        (Some("settled".into()), Some(last_activity.into()))
    );
    assert_eq!(settled(&db, "t-busy")?, (None, None));
    assert_eq!(settled(&db, "t-recent")?, (None, None));
    let quiet_worktree = PathBuf::from(
        workspace_of(&db, "t-quiet")?
            .1
            .ok_or("quiet fixture thread has no worktree")?,
    );
    wait_for_file(&quiet_worktree.join("settled.txt")).await?;
    assert!(!busy_worktree.join("settled.txt").exists());

    // Once the program ends, the next sweep settles the busy thread too.
    let close = json!({ "threadId": "t-busy", "terminalId": "work" });
    assert_eq!(
        call(&mut socket, 6, "terminal.close", &close).await?["_tag"],
        "Success"
    );
    own.threads.sweep().await;
    assert_eq!(settled(&db, "t-busy")?.0.as_deref(), Some("settled"));
    wait_for_file(&busy_worktree.join("settled.txt")).await?;
    assert_eq!(settled(&db, "t-recent")?, (None, None));
    drop(own);
    Ok(())
}

/// The normal RPC launch and settle commands see the same task folder. The only repositories
/// and scripts are fixtures inside the test's scratch directory.
#[tokio::test(flavor = "multi_thread")]
async fn tracked_folder_launch_and_settlement() -> TestResult {
    let Setup {
        own,
        address,
        root,
        _dir,
    } = setup().await?;
    let project = tern_server_files::canonicalize(root.join("main"))?;
    let nested = project.join("nested");
    let first = nested.join("first");
    let excluded = nested.join("z-excluded");
    for repository in [&first, &excluded] {
        std::fs::create_dir_all(repository)?;
        common::git(repository, &["init", "-qb", "main"])?;
        std::fs::write(repository.join("README.md"), "source\n")?;
        common::git(repository, &["add", "."])?;
        common::git(repository, &["commit", "-qm", "first"])?;
    }
    std::fs::write(project.join("notes"), "linked source file")?;
    let db = own.db.path().to_owned();
    set_setup_script(&db, &writes("ready", "setup-resource"))?;
    let mut socket = open(&address).await?;
    let method = "orchestration.launchThread";
    let config = project.join("tern.json");
    std::fs::write(
        &config,
        r#"{"worktreeLayout":{"create":"touch unexpected"}}"#,
    )?;
    let custom = launch(
        "c-tracked-custom",
        "t-tracked-custom",
        json!({
            "type": "worktree", "baseRef": "HEAD",
        }),
    );
    let exit = call(&mut socket, 1, method, &custom).await?;
    assert_eq!(exit["_tag"], "Failure", "{exit}");
    assert!(
        exit["cause"][0]["error"]["message"]
            .as_str()
            .ok_or("fixture RPC error has no message text")?
            .contains("worktree layout command")
    );
    assert!(!project.join("unexpected").exists());
    std::fs::remove_file(config)?;
    let refused = launch(
        "c-tracked-denied",
        "t-tracked-denied",
        json!({
            "type": "worktree", "baseRef": "HEAD", "repositories": [{ "path": root }],
        }),
    );
    let exit = call(&mut socket, 2, method, &refused).await?;
    assert_eq!(exit["_tag"], "Failure", "{exit}");
    assert!(
        exit["cause"][0]["error"]["message"]
            .as_str()
            .ok_or("fixture RPC error has no message text")?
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
    let exit = call(&mut socket, 3, method, &request).await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    settle(&db, "t-tracked", 1).await;
    assert_eq!(run_status(&db, "t-tracked")?, "completed");
    let (branch, path) = workspace_of(&db, "t-tracked")?;
    assert_eq!(branch.as_deref(), Some("task"));
    let path = PathBuf::from(path.ok_or("fixture thread has no worktree path")?);
    let checkout = path.join("nested").join("first");
    assert!(checkout.join(".git").is_file());
    assert!(!path.join("nested/z-excluded").exists());
    assert!(tern_server_files::links::leads_to(
        &path.join("notes"),
        &project.join("notes")
    )?);
    assert_eq!(
        std::fs::read_to_string(path.join("setup-resource"))?,
        "ready"
    );

    let connection =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (project_path, checkouts): (String, String) = connection.query_row(
        "SELECT project_path, repositories_json FROM task_folders WHERE project_id = 'p-main'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(Path::new(&project_path), path);
    assert_eq!(
        serde_json::from_str::<Value>(&checkouts)?,
        json!([
            { "name": "first", "repositoryPath": first, "worktreePath": checkout }
        ])
    );
    let exit = call(&mut socket, 4, method, &request).await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    assert_eq!(exit["value"]["resumed"], true, "{exit}");
    assert_eq!(
        connection.query_row("SELECT count(*) FROM task_folders", [], |row| row
            .get::<_, i64>(0))?,
        1
    );

    // Checkout of the second repository fails after the first was made. The thread never
    // binds to the failed attempt, and the earlier successful thread stays intact.
    std::fs::write(
        excluded.join("tern.json"),
        r#"{"worktreeSparsePatternsPath":"missing-patterns"}"#,
    )?;
    common::git(&excluded, &["add", "tern.json"])?;
    common::git(&excluded, &["commit", "-qm", "Missing patterns"])?;
    let fails = launch(
        "c-tracked-fails",
        "t-tracked-fails",
        json!({
            "type": "worktree", "baseRef": "HEAD", "branch": "failed-attempt",
        }),
    );
    let exit = call(&mut socket, 5, method, &fails).await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    settle(&db, "t-tracked-fails", 1).await;
    assert_eq!(run_status(&db, "t-tracked-fails")?, "failed");
    assert_eq!(workspace_of(&db, "t-tracked-fails")?.1, None);
    assert_eq!(
        connection.query_row("SELECT count(*) FROM task_folders", [], |row| row
            .get::<_, i64>(0))?,
        1,
    );
    let repository = first.clone();
    let output = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        tern_server_vcs::git::Call::new(
            "test.taskWorktrees",
            repository
                .to_str()
                .ok_or_else(|| std::io::Error::other("fixture repository path is not UTF-8"))?,
            &["worktree", "list", "--porcelain"],
        )
        .timeout(Duration::from_secs(5))
        .run()
        .map_err(|error| std::io::Error::other(format!("list fixture worktrees: {error:?}")))
    })
    .await??;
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

    // Both PowerShell and a POSIX shell know `rm`.
    let clean = format!("rm setup-resource; {}", writes("cleaned", "settled.txt"));
    set_settle_script(&db, &clean)?;
    let exit = call(
        &mut socket,
        6,
        DISPATCH,
        &json!({
            "type": "thread.settle", "commandId": "c-tracked-settle", "threadId": "t-tracked",
        }),
    )
    .await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    wait_for_file(&path.join("settled.txt")).await?;
    assert!(!path.join("setup-resource").exists());
    assert!(!project.join("settled.txt").exists());
    assert!(checkout.join(".git").is_file());
    assert!(first.join(".git").is_dir());
    assert!(excluded.join(".git").is_dir());
    Ok(())
}
