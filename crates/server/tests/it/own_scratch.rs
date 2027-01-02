//! The No project in own mode: clients get it from `projects.ensureScratch`, and its new
//! threads each work in a folder of their own in `~/.tern/scratch` (or `<base dir>/scratch`
//! without a home). Earlier threads stay in `<base dir>/scratch` and keep working alongside new
//! ones. On a database copied from another base dir it moves into this server's scratch when own
//! mode opens, and a thread launched then works there, never in the other base.

use std::path::Path;

use serde_json::{Value, json};
use tern_protocol::project::{CREATE_FROM_THREAD, ENSURE_SCRATCH};
use tern_protocol::server::SUBSCRIBE_SERVER_CONFIG;
use tern_server::own::Own;
use tern_server::own::access::{Client, Issue, SESSION_TTL_MS};
use tern_server_wire::Answer;

use crate::common::{
    PATIENCE, Socket, Streamed, TestResult, call, collect, connect, fake_provider, recorded_git,
    scratch_tools, serve_on_loopback, start_stream,
};

fn exit(answer: Answer) -> TestResult<Value> {
    match answer {
        Answer::Exit(Ok(value)) => Ok(value),
        Answer::Exit(Err(error)) => Err(format!("scratch launch failed: {error}").into()),
        Answer::Defect(defect) => Err(format!("scratch launch returned a defect: {defect}").into()),
    }
}

fn launch(command: &str, strategy: Value) -> Value {
    json!({
        "commandId": command,
        "projectId": "np",
        "title": "Sketch a parser",
        "generateTitle": false,
        "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "workspaceStrategy": strategy,
    })
}

fn worktree_of(own: &Own, thread_id: &str) -> rusqlite::Result<String> {
    own.db.read(|tx| {
        tx.query_row(
            "SELECT json_extract(payload_json, '$.worktreePath') \
                 FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [thread_id],
            |row| row.get(0),
        )
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copied_no_project_launches_into_this_base() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = tern_server_files::canonicalize(dir.path())?;
    let (other, base, home) = (root.join("other"), root.join("own"), root.join("home"));
    let old = other.join("scratch");
    std::fs::create_dir_all(&old)?;
    std::fs::create_dir_all(&base)?;
    std::fs::create_dir_all(&home)?;

    // The database as a copy from `other` holds it.
    {
        let own = Own::open_with(&base, &base, scratch_tools(&home))?;
        own.projects
            .mutate(&json!({
                "type": "project.create", "commandId": "c-np", "projectId": "np",
                "title": "No project", "workspaceRoot": old,
            }))
            .await
            .map_err(|error| format!("seed copied scratch project: {error:?}"))?;
    }

    let own = Own::open_with(&base, &base, scratch_tools(&home))?;
    let scratch = home.join(".tern").join("scratch");
    let project_root: String = own.db.read(|tx| {
        tx.query_row(
            "SELECT workspace_root FROM projection_projects WHERE project_id = 'np'",
            [],
            |row| row.get(0),
        )
    })?;
    assert_eq!(Path::new(&project_root), scratch);

    // A root launch, and a worktree launch, which the No project turns into one.
    for (command, strategy) in [
        ("l-root", json!({ "type": "root" })),
        (
            "l-worktree",
            json!({ "type": "worktree", "baseRef": "main" }),
        ),
    ] {
        let launched = exit(own.threads.launch(&launch(command, strategy)).await)?;
        let thread_id = launched["threadId"]
            .as_str()
            .ok_or("scratch launch returned no thread id")?
            .to_owned();
        let folder = worktree_of(&own, &thread_id)?;
        let folder = Path::new(&folder);
        assert_eq!(folder.parent(), Some(scratch.as_path()), "{command}");
        assert!(folder.is_dir(), "{command}");
        assert!(
            folder
                .file_name()
                .ok_or("scratch launch returned a path with no folder name")?
                .to_string_lossy()
                .contains("-sketch-a-parser-"),
            "{command}: {}",
            folder.display()
        );
        // The same launch again answers with the folder it made.
        let again = exit(
            own.threads
                .launch(&launch(command, json!({ "type": "root" })))
                .await,
        )?;
        assert_eq!(again["resumed"], true);
        assert_eq!(worktree_of(&own, &thread_id)?, folder.to_string_lossy());
    }
    assert_eq!(std::fs::read_dir(&old)?.count(), 0);
    assert_eq!(std::fs::read_dir(&scratch)?.count(), 2);
    Ok(())
}

/// A session on own mode with only `scopes`.
async fn session(own: &Own, port: u16, scopes: &[&str]) -> TestResult<Socket> {
    let scopes: Vec<String> = scopes.iter().map(|&scope| scope.to_owned()).collect();
    let issued = own
        .access
        .issue(
            &Issue {
                subject: "cli-issued-session",
                scopes: &scopes,
                method: "bearer-access-token",
                ttl_ms: SESSION_TTL_MS,
                renewal_window_ms: None,
                proof_key: None,
                client: &Client::default(),
            },
            jiff::Timestamp::now().as_millisecond(),
        )
        .map_err(|error| format!("issue a session: {error:?}"))?;
    connect(&format!("ws://127.0.0.1:{port}/ws"), &issued.token).await
}

/// The config snapshot a new client reads from `subscribeServerConfig`.
async fn config_snapshot(own: &Own, port: u16) -> TestResult<Value> {
    let mut socket = session(own, port, &["orchestration:read"]).await?;
    start_stream(&mut socket, 1, SUBSCRIBE_SERVER_CONFIG, &json!({})).await?;
    let mut config = Streamed::default();
    collect(&mut socket, 1, &mut config, |items| !items.is_empty()).await?;
    let snapshot = config.items.first().ok_or("no config snapshot")?;
    Ok(snapshot["config"].clone())
}

/// `scratchWorkspaceRoot` in the config a new client reads.
async fn advertised(own: &Own, port: u16) -> TestResult<Value> {
    Ok(config_snapshot(own, port).await?["scratchWorkspaceRoot"].clone())
}

fn projects(own: &Own) -> rusqlite::Result<Vec<String>> {
    own.db.read(|tx| {
        tx.prepare("SELECT project_id FROM projection_projects WHERE deleted_at IS NULL")?
            .query_map([], |row| row.get(0))?
            .collect()
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn clients_start_threads_without_a_project() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = tern_server_files::canonicalize(dir.path())?;
    let (base, home) = (root.join("own"), root.join("home"));
    std::fs::create_dir_all(&base)?;
    std::fs::create_dir_all(&home)?;
    let own = Own::open_with(&base, &base, scratch_tools(&home))?;
    let port = serve_on_loopback(own.clone()).await?.port();
    let scratch = home.join(".tern").join("scratch");
    assert_eq!(advertised(&own, port).await?, json!(scratch));

    // Reading is not enough, and nothing is made for a client that may only read.
    let mut reader = session(&own, port, &["orchestration:read"]).await?;
    let refused = call(&mut reader, 2, ENSURE_SCRATCH, &json!({})).await?;
    assert_eq!(refused["_tag"], "Failure", "{refused}");
    assert_eq!(
        refused["cause"][0]["error"]["requiredPermission"],
        "orchestration:operate"
    );
    assert!(projects(&own)?.is_empty());
    assert!(!scratch.exists());

    // Two clients at once, then one again: the same project each time.
    let operate = ["orchestration:operate"];
    let mut left = session(&own, port, &operate).await?;
    let mut right = session(&own, port, &operate).await?;
    let none = json!({});
    let (first, second) = tokio::join!(
        call(&mut left, 3, ENSURE_SCRATCH, &none),
        call(&mut right, 3, ENSURE_SCRATCH, &none),
    );
    let first = first?;
    assert_eq!(first["_tag"], "Success", "{first}");
    assert_eq!(second?, first);
    assert_eq!(call(&mut left, 4, ENSURE_SCRATCH, &none).await?, first);
    let project = first["value"]["projectId"].clone();
    assert_eq!(json!(projects(&own)?), json!([project]));

    let mut input = launch("l-scratch", json!({ "type": "root" }));
    input["projectId"] = project;
    let launched = call(&mut left, 5, "orchestration.launchThread", &input).await?;
    assert_eq!(launched["_tag"], "Success", "{launched}");
    let thread = launched["value"]["threadId"]
        .as_str()
        .ok_or("no thread id")?;
    let folder = worktree_of(&own, thread)?;
    assert_eq!(Path::new(&folder).parent(), Some(scratch.as_path()));
    assert!(Path::new(&folder).is_dir());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_home_threads_without_a_project_stay_in_the_base_dir() -> TestResult {
    let dir = tempfile::tempdir()?;
    let base = tern_server_files::canonicalize(dir.path())?;
    let mut tools = scratch_tools(&base);
    tools.env.push(("HOME".into(), None));
    let own = Own::open_with(&base, &base, tools)?;
    let port = serve_on_loopback(own.clone()).await?.port();
    let scratch = base.join("scratch");
    assert_eq!(advertised(&own, port).await?, json!(scratch));
    let mut socket = session(&own, port, &["orchestration:operate"]).await?;
    let ensured = call(&mut socket, 2, ENSURE_SCRATCH, &json!({})).await?;
    let project = ensured["value"]["projectId"].clone();
    let mut input = launch("l-no-home", json!({ "type": "root" }));
    input["projectId"] = project;
    let launched = call(&mut socket, 3, "orchestration.launchThread", &input).await?;
    let thread = launched["value"]["threadId"]
        .as_str()
        .ok_or("no thread id")?;
    let folder = worktree_of(&own, thread)?;
    assert_eq!(Path::new(&folder).parent(), Some(scratch.as_path()));
    assert!(Path::new(&folder).is_dir());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn earlier_scratch_threads_stay_in_place_and_new_ones_go_to_home_scratch() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = tern_server_files::canonicalize(dir.path())?;
    let (base, home) = (root.join("own"), root.join("home"));
    std::fs::create_dir_all(&base)?;
    std::fs::create_dir_all(&home)?;

    // First start without a home simulates an earlier tern that kept No project in `<base>/scratch`.
    let old_thread_id: String;
    let old_folder: String;
    {
        let mut no_home = scratch_tools(&home);
        no_home.env.push(("HOME".into(), None));
        let own = Own::open_with(&base, &base, no_home)?;
        let np = own.projects.ensure_scratch().await?;
        let mut input = launch("l-old", json!({ "type": "root" }));
        input["projectId"] = json!(np);
        let launched = exit(own.threads.launch(&input).await)?;
        old_thread_id = launched["threadId"]
            .as_str()
            .ok_or("no thread id")?
            .to_owned();
        old_folder = worktree_of(&own, &old_thread_id)?;
        assert_eq!(
            Path::new(&old_folder).parent(),
            Some(base.join("scratch").as_path())
        );
    }

    // Reopen with a home: one No project, pointing at `~/.tern/scratch`; old thread stays put,
    // new thread lands in `~/.tern/scratch`; a second start keeps the same single No project.
    let home_scratch = home.join(".tern").join("scratch");
    let new_thread_id: String;
    {
        let own = Own::open_with(&base, &base, scratch_tools(&home))?;
        assert_eq!(projects(&own)?.len(), 1);
        let np = own.projects.ensure_scratch().await?;
        assert_eq!(projects(&own)?, std::slice::from_ref(&np));
        assert_eq!(worktree_of(&own, &old_thread_id)?, old_folder);
        let mut input = launch("l-new", json!({ "type": "root" }));
        input["projectId"] = json!(np);
        let launched = exit(own.threads.launch(&input).await)?;
        new_thread_id = launched["threadId"]
            .as_str()
            .ok_or("no thread id")?
            .to_owned();
        let new_folder = worktree_of(&own, &new_thread_id)?;
        assert_eq!(
            Path::new(&new_folder).parent(),
            Some(home_scratch.as_path())
        );
        assert!(Path::new(&new_folder).is_dir());
    }
    {
        let own = Own::open_with(&base, &base, scratch_tools(&home))?;
        assert_eq!(projects(&own)?.len(), 1);
        assert_eq!(worktree_of(&own, &old_thread_id)?, old_folder);
        assert_eq!(
            Path::new(&worktree_of(&own, &new_thread_id)?).parent(),
            Some(home_scratch.as_path())
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_home_folder_in_a_repository_offers_no_threads_without_a_project() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = tern_server_files::canonicalize(dir.path())?;
    let (base, home) = (root.join("data"), root.join("home"));
    std::fs::create_dir_all(&base)?;
    std::fs::create_dir_all(&home)?;
    recorded_git(&home, &["init", "--quiet"])?;
    let own = Own::open_with(&base, &base, scratch_tools(&home))?;
    let port = serve_on_loopback(own.clone()).await?.port();
    assert_eq!(advertised(&own, port).await?, Value::Null);
    let mut socket = session(&own, port, &["orchestration:operate"]).await?;
    let refused = call(&mut socket, 2, ENSURE_SCRATCH, &json!({})).await?;
    let error = &refused["cause"][0]["error"];
    assert_eq!(error["_tag"], "OrchestrationDispatchCommandError");
    assert!(error["message"].to_string().contains("Git repository"));
    assert!(projects(&own)?.is_empty());
    assert!(!home.join(".tern").join("scratch").exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_a_scratch_thread_into_a_project_over_ws_stops_scratch_instructions() -> TestResult
{
    let dir = tempfile::tempdir()?;
    let root = tern_server_files::canonicalize(dir.path())?;
    let (base, home) = (root.join("own"), root.join("home"));
    std::fs::create_dir_all(&base)?;
    std::fs::create_dir_all(&home)?;
    let own = Own::open_with(&base, &base, scratch_tools(&home))?;
    let mut turns = fake_provider::controlled(&own);
    let port = serve_on_loopback(own.clone()).await?.port();

    let mut operate = session(&own, port, &["orchestration:operate"]).await?;
    let ensured = call(&mut operate, 1, ENSURE_SCRATCH, &json!({})).await?;
    let no_project_id = ensured["value"]["projectId"].clone();
    let mut launch_input = launch("l-promote", json!({ "type": "root" }));
    launch_input["projectId"] = no_project_id;
    let launched = call(&mut operate, 2, "orchestration.launchThread", &launch_input).await?;
    let thread_id = launched["value"]["threadId"]
        .as_str()
        .ok_or("no thread id")?
        .to_owned();

    // First turn while in the No project carries `runtimePolicy.scratch = true`.
    let started = call(
        &mut operate,
        3,
        "orchestration.dispatchCommand",
        &crate::common::replay::message(&thread_id, 1),
    )
    .await?;
    assert_eq!(started["_tag"], "Success", "{started}");
    let first_turn = tokio::time::timeout(PATIENCE, turns.recv())
        .await?
        .ok_or("first turn never arrived")?;
    assert_eq!(first_turn.input["runtimePolicy"]["scratch"], json!(true));
    first_turn.finish("completed").await?;
    // Wait until the run is settled so promotion sees no unfinished work.
    tokio::time::timeout(PATIENCE, async {
        loop {
            let active: i64 = own
                .db
                .read(|tx| {
                    tx.query_row(
                        "SELECT COUNT(*) FROM orchestration_v2_projection_runs \
                         WHERE thread_id = ?1 AND status IN ('preparing', 'queued', 'starting', 'running')",
                        [&thread_id],
                        |row| row.get(0),
                    )
                })
                .unwrap_or(1);
            if active == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await?;

    // A read-only client cannot promote the thread.
    let mut reader = session(&own, port, &["orchestration:read"]).await?;
    let refused = call(
        &mut reader,
        4,
        CREATE_FROM_THREAD,
        &json!({ "threadId": thread_id }),
    )
    .await?;
    assert_eq!(refused["_tag"], "Failure", "{refused}");
    assert_eq!(
        refused["cause"][0]["error"]["requiredPermission"],
        "orchestration:operate"
    );

    // Promoting moves the thread into a new project at its scratch folder.
    let promoted = call(
        &mut operate,
        5,
        CREATE_FROM_THREAD,
        &json!({ "threadId": thread_id }),
    )
    .await?;
    assert_eq!(promoted["_tag"], "Success", "{promoted}");
    let project_id = promoted["value"]["projectId"]
        .as_str()
        .ok_or("no promoted projectId")?;
    assert_ne!(
        project_id,
        ensured["value"]["projectId"].as_str().unwrap_or("")
    );

    // Next turn after promotion no longer carries `runtimePolicy.scratch`.
    let started = call(
        &mut operate,
        6,
        "orchestration.dispatchCommand",
        &crate::common::replay::message(&thread_id, 2),
    )
    .await?;
    assert_eq!(started["_tag"], "Success", "{started}");
    let second_turn = tokio::time::timeout(PATIENCE, turns.recv())
        .await?
        .ok_or("second turn never arrived")?;
    assert_ne!(second_turn.input["runtimePolicy"]["scratch"], json!(true));
    second_turn.finish("completed").await?;
    Ok(())
}
