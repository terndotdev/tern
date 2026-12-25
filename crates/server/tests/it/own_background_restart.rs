//! Background commands a thread waits on, when the process that ran them is gone: a restart or a
//! Stop clears them from the thread, which can then settle.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server::own::Own;
use tern_server::own::turns::write::{self, Domain};
use tern_server_threads::turns::recovery::Trigger;
use tern_server_wire::Answer;

use crate::common::{TestResult, fake_provider, replay, scratch_tools};

const THREAD: &str = "waiting";
const WATCH: &str = "pull-request-watch:github.com/example/fixture#7";

async fn dispatch(own: &Own, command: Value) -> Result<Value, Value> {
    match own.threads.dispatch(&command).await {
        Answer::Exit(answer) => answer,
        Answer::Defect(defect) => Err(json!(defect)),
    }
}

fn open(dir: &Path) -> TestResult<Arc<Own>> {
    let base = dir.join("own");
    let own = Own::open_with(&base, &base, scratch_tools(&dir.join("home")))?;
    fake_provider::attach_with_background_wait(&own);
    Ok(own)
}

async fn eventually(what: &str, mut holds: impl FnMut() -> bool) {
    let waited = tokio::time::timeout(Duration::from_secs(10), async {
        while !holds() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(waited.is_ok(), "{what}");
}

/// The background work the thread shows.
fn work(own: &Own, thread: &str) -> Vec<String> {
    let shell = own.shell.thread_shell(thread).unwrap_or_default();
    shell["pendingBackgroundTasks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|task| task["taskId"].as_str().map(str::to_owned))
        .collect()
}

/// The tasks the thread's provider thread lists.
fn listed(own: &Own, thread: &str) -> TestResult<Value> {
    let stored: String = own.db.read(|transaction| {
        transaction.query_row(
            "SELECT json_extract(payload_json, '$.pendingBackgroundTasks') \
             FROM orchestration_v2_projection_provider_threads WHERE thread_id = ?1",
            [thread],
            |row| row.get(0),
        )
    })?;
    Ok(serde_json::from_str(&stored)?)
}

/// How many of the thread's runs completed.
fn completed(own: &Own, thread: &str) -> i64 {
    own.db
        .read(|transaction| {
            transaction.query_row(
                "SELECT COUNT(*) FROM orchestration_v2_projection_runs \
                 WHERE thread_id = ?1 AND status = 'completed'",
                [thread],
                |row| row.get(0),
            )
        })
        .unwrap_or_default()
}

/// The commands the thread's first run notes as cut by a restart.
fn noted(own: &Own, thread: &str) -> TestResult<Option<String>> {
    Ok(own.db.read(|transaction| {
        transaction.query_row(
            "SELECT json_extract(payload_json, '$.restartCancelledBackgroundWork') \
             FROM orchestration_v2_projection_runs WHERE thread_id = ?1 AND ordinal = 1",
            [thread],
            |row| row.get(0),
        )
    })?)
}

async fn project(dir: &Path) -> TestResult<Arc<Own>> {
    std::fs::create_dir(dir.join("home"))?;
    std::fs::create_dir(dir.join("workspace"))?;
    let own = open(dir)?;
    let created = own
        .projects
        .mutate(&json!({
            "type": "project.create", "commandId": "project", "projectId": "p-main",
            "title": "Background", "workspaceRoot": dir.join("workspace"),
        }))
        .await;
    assert!(created.is_ok(), "{created:?}");
    Ok(own)
}

/// A thread whose turn completed and left a command the agent waits on.
async fn waits(own: &Own, thread: &str) -> TestResult {
    let mut create = replay::create_thread(thread, "default");
    create["modelSelection"] = fake_provider::selection();
    dispatch(own, create).await.map_err(|e| e.to_string())?;
    dispatch(own, replay::message(thread, 0))
        .await
        .map_err(|error| error.to_string())?;
    eventually("the turn completes", || completed(own, thread) == 1).await;
    replay::effects_done(own.db.path(), thread).await;
    own.db.write(|transaction| {
        transaction.execute(
            "UPDATE orchestration_v2_projection_provider_threads \
             SET payload_json = json_set(payload_json, '$.pendingBackgroundTasks', json(?2)) \
             WHERE thread_id = ?1",
            [
                thread,
                r#"[{"taskId":"checks","kind":"command","description":"Run checks","awaited":true}]"#,
            ],
        )
    })?;
    let refused = settle(own, thread, "too-early").await;
    assert!(refused.is_err(), "{refused:?}");
    Ok(())
}

async fn settle(own: &Own, thread: &str, command: &str) -> Result<Value, Value> {
    let settle = json!({ "type": "thread.settle", "commandId": command, "threadId": thread });
    dispatch(own, settle).await
}

/// The server's next start on the same data, not yet recovered.
async fn reopened(dir: &Path, own: Arc<Own>) -> TestResult<Arc<Own>> {
    let old = Arc::downgrade(&own);
    drop(own);
    eventually("the first server lets go of its data", || {
        old.strong_count() == 0
    })
    .await;
    open(dir)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_ends_the_commands_a_thread_waits_on_and_keeps_its_watch() -> TestResult {
    let dir = tempfile::tempdir()?;
    let own = project(dir.path()).await?;
    waits(&own, THREAD).await?;
    let watched = dispatch(
        &own,
        json!({
            "type": "thread.pull-request.watch", "commandId": "watch", "threadId": THREAD,
            "host": "github.com", "repository": "example/fixture", "number": 7,
            "watching": true, "until": "merged",
            "link": { "url": "https://github.com/example/fixture/pull/7", "source": "agent" },
        }),
    )
    .await;
    assert!(watched.is_ok(), "{watched:?}");

    let own = reopened(dir.path(), own).await?;
    assert_eq!(work(&own, THREAD), ["checks", WATCH]);
    own.recover(Trigger::Startup).await;
    assert_eq!(listed(&own, THREAD)?, json!([]));

    // The restart continues what waited on the command. A thread shows no background work while
    // a run is under way, so what is left is read after it.
    eventually("the continuation completes", || {
        completed(&own, THREAD) == 2
    })
    .await;
    replay::effects_done(own.db.path(), THREAD).await;
    assert_eq!(listed(&own, THREAD)?, json!([]));
    assert_eq!(work(&own, THREAD), [WATCH]);
    let settled = settle(&own, THREAD, "settle").await;
    assert!(settled.is_ok(), "{settled:?}");
    Ok(())
}

/// Recovery leaves such a thread's runs and delegated tasks as they are.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_ends_the_commands_of_a_thread_it_does_not_recover() -> TestResult {
    let dir = tempfile::tempdir()?;
    let own = project(dir.path()).await?;
    waits(&own, THREAD).await?;
    own.db.write(|transaction| {
        transaction.execute(
            "INSERT INTO orchestration_v2_projection_subagents \
               (subagent_id, thread_id, run_id, parent_node_id, provider, origin, status, \
                updated_at, payload_json) \
             SELECT 'remote', thread_id, run_id, 'n', 'codex', 'app_owned', 'running', \
               requested_at, json_object('id', 'remote', 'threadId', thread_id, 'runId', run_id, \
                 'origin', 'app_owned', 'status', 'running', 'childThreadId', NULL, \
                 'remoteChild', json_object('environmentId', 'e', 'threadId', 't')) \
             FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
            [THREAD],
        )
    })?;

    let own = reopened(dir.path(), own).await?;
    own.recover(Trigger::Startup).await;
    assert_eq!(listed(&own, THREAD)?, json!([]));
    assert!(noted(&own, THREAD)?.is_some_and(|cut| cut.contains("Run checks")));
    let delegated: String = own.db.read(|transaction| {
        transaction.query_row(
            "SELECT status FROM orchestration_v2_projection_subagents WHERE thread_id = ?1",
            [THREAD],
            |row| row.get(0),
        )
    })?;
    assert_eq!(delegated, "running");
    let settled = settle(&own, THREAD, "settle").await;
    assert!(settled.is_ok(), "{settled:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_that_fails_to_recover_does_not_keep_the_others_waiting() -> TestResult {
    let dir = tempfile::tempdir()?;
    let own = project(dir.path()).await?;
    // Threads recover in the order they last changed.
    waits(&own, "broken").await?;
    waits(&own, THREAD).await?;

    let own = reopened(dir.path(), own).await?;
    own.db.write(|transaction| {
        transaction.execute_batch(
            "CREATE TEMP TRIGGER broken BEFORE UPDATE \
             ON main.orchestration_v2_projection_provider_threads \
             WHEN NEW.thread_id = 'broken' BEGIN SELECT RAISE(ABORT, 'broken'); END",
        )
    })?;
    own.recover(Trigger::Startup).await;
    assert_eq!(listed(&own, "broken")?[0]["taskId"], "checks");
    assert_eq!(listed(&own, THREAD)?, json!([]));
    Ok(())
}

/// Stop reaches a command an earlier turn left running through the thread's latest run, which
/// can have ended before its own turn started.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_the_command_of_a_turn_before_a_run_that_never_started_one() -> TestResult {
    let dir = tempfile::tempdir()?;
    let own = project(dir.path()).await?;
    waits(&own, THREAD).await?;
    own.db.write(|transaction| {
        let stored: String = transaction.query_row(
            "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
            [THREAD],
            |row| row.get(0),
        )?;
        let mut payload = serde_json::from_str::<Value>(&stored)
            .ok()
            .and_then(|run| run.as_object().cloned())
            .unwrap_or_default();
        for (key, value) in [
            ("id", json!("later")),
            ("ordinal", json!(2)),
            ("status", json!("failed")),
            ("activeAttemptId", json!("no-turn")),
        ] {
            payload.insert(key.into(), value);
        }
        write::apply(
            transaction,
            &Domain {
                kind: "run.created",
                thread_id: THREAD.into(),
                occurred_at: "2026-12-12T00:00:00.000Z".into(),
                payload,
                ..Domain::default()
            },
            None,
        )
    })?;

    let stop = json!({ "type": "thread.stop", "commandId": "stop", "threadId": THREAD });
    let stopped = dispatch(&own, stop).await;
    assert!(stopped.is_ok(), "{stopped:?}");
    eventually("the command is no longer listed", || {
        listed(&own, THREAD).is_ok_and(|tasks| tasks == json!([]))
    })
    .await;
    let settled = settle(&own, THREAD, "settle").await;
    assert!(settled.is_ok(), "{settled:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_the_commands_of_a_process_that_is_gone() -> TestResult {
    let dir = tempfile::tempdir()?;
    let own = project(dir.path()).await?;
    waits(&own, THREAD).await?;
    let own = reopened(dir.path(), own).await?;
    let stop = json!({ "type": "thread.stop", "commandId": "stop", "threadId": THREAD });
    let stopped = dispatch(&own, stop).await;
    assert!(stopped.is_ok(), "{stopped:?}");
    assert_eq!(listed(&own, THREAD)?, json!([]));
    let settled = settle(&own, THREAD, "settle").await;
    assert!(settled.is_ok(), "{settled:?}");
    Ok(())
}
