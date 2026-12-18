//! A restart catches up on the terminal child and the wake left in a migrated own-mode store.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use rusqlite::Transaction;
use serde_json::{Value, json};
use tern_server::own::db::Database;
use tern_server::own::turns::write::{self, Domain};
use tern_server_provider::ids;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::timeout;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AT: &str = "2026-12-12T00:00:00.000Z";
const PATIENCE: Duration = Duration::from_secs(15);

async fn boot(base: &Path, home: &Path) -> TestResult<Child> {
    let shell = home.join("shell");
    // Run the PATH capture without loading a login profile or finding real provider CLIs.
    std::fs::write(&shell, "#!/bin/sh\nexec /bin/sh -c \"$2\"\n")?;
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o700))?;
    let mut server = Command::new(env!("CARGO_BIN_EXE_tern-server"))
        .args([
            "--listen",
            "127.0.0.1:0",
            "--no-dev-session",
            "--exit-with-stdin",
            "--own",
        ])
        .arg(base)
        .current_dir(base)
        .env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .env("SHELL", shell)
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_RUNTIME_DIR", home.join("runtime"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("TERN_KEYCHAIN", "off")
        .env("RUST_LOG", "tern_server_threads::threads::delegation=debug")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stderr = server
        .stderr
        .take()
        .ok_or("missing recovery server stderr")?;
    let mut lines = BufReader::new(stderr).lines();
    timeout(PATIENCE, async {
        loop {
            let line = lines
                .next_line()
                .await?
                .ok_or("server exited during recovery")?;
            assert!(
                !line.contains("could not") && !line.contains("retrying"),
                "{line}"
            );
            if line.contains("delegated task recovery finished") {
                return Ok::<_, Box<dyn std::error::Error>>(());
            }
        }
    })
    .await
    .map_err(|_| "delegated task recovery did not finish")??;
    Ok(server)
}

async fn stop(mut server: Child) -> TestResult {
    drop(server.stdin.take());
    let status = timeout(PATIENCE, server.wait())
        .await
        .map_err(|_| "recovery server did not stop after stdin closed")??;
    assert!(status.success(), "recovery server exited with {status}");
    Ok(())
}

fn apply(tx: &Transaction<'_>, kind: &'static str, thread_id: &str, payload: Value) -> TestResult {
    let Value::Object(payload) = payload else {
        return Err(format!("{kind} fixture payload must be an object").into());
    };
    // These projections are already committed when the follower starts. No live event will
    // announce them to the new server.
    write::apply(
        tx,
        &Domain {
            kind,
            thread_id: thread_id.to_owned(),
            occurred_at: AT.to_owned(),
            payload,
            ..Default::default()
        },
        None,
    )?;
    Ok(())
}

fn thread(
    id: &str,
    parent: Option<&str>,
    task: Option<&str>,
    provider_thread: Option<&str>,
) -> Value {
    json!({
        "createdBy": "user", "creationSource": "web", "id": id, "projectId": "project",
        "title": id, "providerInstanceId": "codex",
        "modelSelection": {"instanceId": "codex", "model": "synthetic-model"},
        "runtimeMode": "sandbox", "interactionMode": "default", "branch": null,
        "worktreePath": null, "activeProviderThreadId": provider_thread,
        "lineage": {"parentThreadId": parent, "relationshipToParent": parent.map(|_| "subagent"),
            "rootThreadId": parent.unwrap_or(id)},
        "forkedFrom": task.map(|task| json!({"type": "node", "threadId": parent, "runId": "parent-run", "nodeId": task})),
        "createdAt": AT, "updatedAt": AT, "archivedAt": null, "deletedAt": null,
    })
}

fn completed_run(
    id: &str,
    thread_id: &str,
    ordinal: i32,
    message: &str,
    provider_thread: Option<&str>,
) -> Value {
    json!({
        "id": id, "threadId": thread_id, "ordinal": ordinal, "providerInstanceId": "codex",
        "modelSelection": {"instanceId": "codex", "model": "synthetic-model"},
        "providerThreadId": provider_thread, "userMessageId": message,
        "rootNodeId": format!("{id}-root"), "status": "completed", "requestedAt": AT,
        "startedAt": AT, "completedAt": AT, "checkpointId": null, "activeAttemptId": null,
        "contextHandoffId": null,
    })
}

fn seed(db: &Database, workspace: &Path) -> TestResult {
    let workspace = workspace
        .to_str()
        .ok_or("recovery workspace path is not UTF-8")?;
    let child = &ids::delegated_task_thread("missed");
    let task = &ids::delegated_task_node("missed");
    db.write(|tx| {
        tx.execute(
            "INSERT INTO projection_projects (project_id, title, workspace_root, scripts_json, \
             created_at, updated_at) VALUES ('project', 'Synthetic project', ?1, '[]', ?2, ?2)",
            rusqlite::params![workspace, AT],
        )?;
        for (thread_id, run_id, child_id, task_id, result, delivery) in [
            ("parent", "parent-run", child.as_str(), task.as_str(), Value::Null, Value::Null),
            ("owed", "owed-run", "thread:delegated-task:owed", "node:delegated-task:owed", json!("Previously recorded"), json!({"state": "claimed"})),
        ] {
            let provider_thread = format!("{thread_id}-provider");
            apply(tx, "thread.created", thread_id, thread(thread_id, None, None, Some(&provider_thread)))?;
            let mut run = completed_run(run_id, thread_id, 1, "original-prompt", Some(&provider_thread));
            if thread_id == "owed" {
                run["delegatedCompletion"] = json!({"disposition": "open", "nextGeneration": 2,
                    "delivery": {"generation": 1, "messageId": "owed-wake", "taskIds": [task_id]}});
            }
            apply(tx, "run.created", thread_id, run)?;
            apply(tx, "subagent.updated", thread_id, json!({
                "id": task_id, "threadId": thread_id, "runId": run_id, "parentNodeId": format!("{run_id}-root"),
                "driver": "codex", "providerInstanceId": "codex", "childThreadId": child_id,
                "origin": "app_owned", "status": "completed", "title": "Synthetic delegation",
                "completionWake": "always", "completionDelivery": delivery, "result": result,
                "startedAt": AT, "completedAt": AT, "updatedAt": AT,
            }))?;
        }
        apply(tx, "run.created", "owed", completed_run("owed-wake-run", "owed", 2, "owed-wake", Some("owed-provider")))?;
        apply(tx, "message.updated", "owed", json!({
            "id": "owed-wake", "threadId": "owed", "runId": "owed-wake-run", "role": "user",
            "text": "Previously dispatched wake", "createdBy": "agent", "creationSource": "server",
            "delegatedCompletion": {"parentRunId": "owed-run", "generation": 1, "taskIds": ["node:delegated-task:owed"]},
            "attachments": [], "streaming": false, "createdAt": AT, "updatedAt": AT,
        }))?;
        apply(tx, "thread.created", child, thread(child, Some("parent"), Some(task), None))?;
        apply(tx, "run.created", child, completed_run("child-run", child, 1, "child-prompt", None))?;
        apply(tx, "message.updated", child, json!({
            "id": "child-answer", "threadId": child, "runId": "child-run", "role": "assistant",
            "text": "Found three files.", "attachments": [], "streaming": false,
            "createdAt": AT, "updatedAt": AT,
        }))
    })
}

#[derive(Debug, PartialEq, Eq)]
struct RecoveryState {
    tasks: Vec<(String, Option<String>, Option<String>)>,
    wakes: Vec<(String, String)>,
    transfers: i64,
}

fn state(db: &Database) -> rusqlite::Result<RecoveryState> {
    db.snapshot(|tx| {
        let tasks = tx.prepare("SELECT thread_id, json_extract(payload_json, '$.result'), \
            completion_delivery_state FROM orchestration_v2_projection_subagents ORDER BY thread_id")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let wakes = tx.prepare("SELECT thread_id, json_extract(payload_json, '$.text') \
            FROM orchestration_v2_projection_messages \
            WHERE json_type(payload_json, '$.delegatedCompletion') = 'object' ORDER BY thread_id")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let transfers = tx.query_row("SELECT count(*) FROM orchestration_v2_projection_context_transfers \
            WHERE type = 'subagent_result'", [], |row| row.get(0))?;
        Ok::<_, rusqlite::Error>(RecoveryState { tasks, wakes, transfers })
    })
}

fn finish_parent_wake_offline(db: &Database) -> TestResult {
    db.write(|tx| {
        let stored: String = tx.query_row(
            "SELECT run.payload_json FROM orchestration_v2_projection_runs AS run \
             JOIN orchestration_v2_projection_messages AS message ON message.run_id = run.run_id \
             WHERE run.thread_id = 'parent' \
               AND json_type(message.payload_json, '$.delegatedCompletion') = 'object'",
            [],
            |row| row.get(0),
        )?;
        let mut wake: Value = serde_json::from_str(&stored)?;
        wake["status"] = json!("completed");
        wake["completedAt"] = json!(AT);
        apply(tx, "run.updated", "parent", wake)
    })
}

#[tokio::test]
async fn own_startup_recovers_a_child_and_an_owed_wake_once() -> TestResult {
    let base = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let data = base.path().join("userdata");
    std::fs::create_dir(&data)?;
    std::fs::write(
        data.join("settings.json"),
        r#"{"enableProviderUpdateChecks":false}"#,
    )?;
    stop(boot(base.path(), home.path()).await?).await?;

    let db = Database::open(&data)?;
    assert_eq!(
        state(&db)?,
        RecoveryState {
            tasks: vec![],
            wakes: vec![],
            transfers: 0
        }
    );
    seed(&db, base.path())?;
    drop(db);

    // Stop this process between dispatching the new wake and observing a terminal run for it.
    // A graceful shutdown can cancel a live wake, which correctly reserves a new generation.
    let mut server = boot(base.path(), home.path()).await?;
    timeout(PATIENCE, server.kill())
        .await
        .map_err(|_| "recovery server did not stop after SIGKILL")??;
    let db = Database::open(&data)?;
    let recovered = state(&db)?;
    let RecoveryState {
        tasks,
        wakes,
        transfers,
    } = &recovered;
    assert_eq!(tasks.len(), 2);
    assert_eq!(
        tasks[0],
        (
            "owed".into(),
            Some("Previously recorded".into()),
            Some("delivered".into())
        )
    );
    assert_eq!(tasks[1].1.as_deref(), Some("Found three files."));
    assert_eq!(wakes.len(), 2);
    assert_eq!(
        wakes[0],
        ("owed".into(), "Previously dispatched wake".into())
    );
    assert_eq!(wakes[1].0, "parent");
    assert!(
        wakes[1].1.ends_with("[completed]:\nFound three files."),
        "{wakes:?}"
    );
    assert_eq!(*transfers, 1);
    finish_parent_wake_offline(&db)?;
    drop(db);

    stop(boot(base.path(), home.path()).await?).await?;
    let restarted = state(&Database::open(&data)?)?;
    assert_eq!(restarted.wakes, recovered.wakes);
    assert_eq!(restarted.transfers, recovered.transfers);
    assert_eq!(restarted.tasks[0], recovered.tasks[0]);
    assert_eq!(
        restarted.tasks[1],
        (
            "parent".into(),
            Some("Found three files.".into()),
            Some("delivered".into())
        )
    );

    stop(boot(base.path(), home.path()).await?).await?;
    assert_eq!(state(&Database::open(&data)?)?, restarted);
    Ok(())
}

#[tokio::test]
async fn restart_stores_each_tasks_own_result_once_even_when_delivery_was_disposed() -> TestResult {
    let base = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let data = base.path().join("userdata");
    std::fs::create_dir(&data)?;
    std::fs::write(
        data.join("settings.json"),
        r#"{"enableProviderUpdateChecks":false}"#,
    )?;
    stop(boot(base.path(), home.path()).await?).await?;
    let db = Database::open(&data)?;
    seed(&db, base.path())?;
    let child = ids::delegated_task_thread("missed");
    let original = ids::delegated_task_node("missed");
    let tagged = ids::delegated_task_node("second");
    db.write(|tx| {
        let stored:String=tx.query_row("SELECT payload_json FROM orchestration_v2_projection_subagents WHERE subagent_id=?1",[&original],|r|r.get(0))?;
        let mut task:Value=serde_json::from_str(&stored)?;
        task["completionDelivery"]=json!({"state":"disposed"});
        apply(tx,"subagent.updated","parent",task.clone())?;
        task["id"]=json!(tagged);
        apply(tx,"subagent.updated","parent",task)?;
        let mut second=completed_run("second-run",&child,2,"more",None);
        second["delegatedTaskId"]=json!(tagged);
        apply(tx,"run.created",&child,second)?;
        let mut next=completed_run("continued",&child,3,"resume",None);
        next["delegatedTaskId"]=json!(tagged);
        next["restartContinuationOfRunId"]=json!("second-run");
        apply(tx,"run.created",&child,next)?;
        apply(tx,"message.updated",&child,json!({
            "id":"second-answer","threadId":child,"runId":"continued","role":"assistant",
            "text":"Second result","attachments":[],"streaming":false,"createdAt":AT,"updatedAt":AT
        }))
    })?;
    drop(db);
    for _ in 0..2 {
        stop(boot(base.path(), home.path()).await?).await?;
        let db = Database::open(&data)?;
        let saved = state(&db)?;
        assert_eq!(saved.transfers, 2);
        assert!(saved.wakes.iter().all(|(id, _)| id != "parent"));
        for (task, expected) in [
            (&original, "Found three files."),
            (&tagged, "Second result"),
        ] {
            let result:String=db.read(|tx|tx.query_row(
                "SELECT json_extract(payload_json,'$.result') FROM orchestration_v2_projection_subagents
                 WHERE subagent_id=?1 AND completion_delivery_state='disposed'",[task],|row|row.get(0)))?;
            assert_eq!(result, expected);
        }
    }
    Ok(())
}

#[tokio::test]
async fn startup_reconciles_a_delegated_run_left_waiting_without_a_checkpoint() -> TestResult {
    let base = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let data = base.path().join("userdata");
    std::fs::create_dir(&data)?;
    std::fs::write(
        data.join("settings.json"),
        r#"{"enableProviderUpdateChecks":false}"#,
    )?;
    stop(boot(base.path(), home.path()).await?).await?;
    let db = Database::open(&data)?;
    seed(&db, base.path())?;
    db.write(|tx| {
        tx.execute(
            "UPDATE orchestration_v2_projection_runs SET status='waiting',
         payload_json=json_set(payload_json,'$.status','waiting','$.completedAt',NULL)
         WHERE run_id='child-run'",
            [],
        )
    })?;
    drop(db);
    stop(boot(base.path(), home.path()).await?).await?;
    let db = Database::open(&data)?;
    let status: String = db.read(|tx| {
        tx.query_row(
            "SELECT status FROM orchestration_v2_projection_runs WHERE run_id='child-run'",
            [],
            |row| row.get(0),
        )
    })?;
    assert_eq!(status, "cancelled");
    assert_eq!(state(&db)?.transfers, 1);
    Ok(())
}
