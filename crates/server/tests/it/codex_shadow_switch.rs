//! Switching isolated Codex homes keeps the visible thread without transmitting history.

use crate::common::replay::*;
use crate::common::{TestResult, fake_provider, scratch_tools};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use tern_server::own::Own;
use tern_server_threads::threads::Answer;

const THREAD: &str = "accounts";

fn selection(instance: &str) -> Value {
    json!({"instanceId": instance, "model": "gpt-5.4"})
}

fn reopen(root: &Path) -> TestResult<Arc<Own>> {
    let base = root.join("own");
    let own = Own::open_with(&base, &base, scratch_tools(&root.join("home")))?;
    fake_provider::attach(&own);
    Ok(own)
}

async fn dispatch(own: &Own, input: Value) {
    let answer = own.threads.dispatch_from_client(&input).await;
    assert!(matches!(answer, Answer::Exit(Ok(_))), "{input}: {answer:?}");
}

fn pick(account: &str) -> Value {
    json!({"type": "thread.model-selection.set", "threadId": THREAD,
        "commandId": uuid::Uuid::new_v4().to_string(), "modelSelection": selection(account)})
}

async fn setup() -> TestResult<(tempfile::TempDir, Arc<Own>)> {
    let dir = tempfile::tempdir()?;
    let root = tern_server_files::canonicalize(dir.path())?;
    let home = root.join("home");
    let base = root.join("own");
    std::fs::create_dir_all(&home)?;
    std::fs::create_dir_all(base.join("userdata"))?;
    let own = Own::open_with(&base, &base, scratch_tools(&home))?;
    let project = json!({"type": "project.create", "commandId": "project", "projectId": "p-main",
        "title": "Project", "workspaceRoot": home});
    own.projects
        .mutate(&project)
        .await
        .map_err(|err| err.to_string())?;
    Ok((dir, own))
}

async fn thread(own: &Own) {
    let mut create = create_thread(THREAD, "default");
    create["modelSelection"] = selection("codex");
    dispatch(own, create).await;
}

async fn start() -> TestResult<(tempfile::TempDir, Arc<Own>)> {
    let (dir, own) = setup().await?;
    fake_provider::attach(&own);
    thread(&own).await;
    send(&own, 0).await;
    Ok((dir, own))
}

async fn send(own: &Own, index: usize) {
    dispatch(own, message(THREAD, index)).await;
    settle(own.db.path(), THREAD, index + 1).await;
    effects_done(own.db.path(), THREAD).await;
}

async fn issue(own: &Own) -> TestResult<String> {
    own.settings
        .create_codex_shadow("Work", &uuid::Uuid::new_v4().to_string())
        .await
        .map_err(|e| e.to_string().into())
}

#[tokio::test(flavor = "multi_thread")]
async fn shadow_switches_drop_native_context_and_keep_history_across_restart() -> TestResult {
    let (dir, own) = start().await?;
    let shadow = issue(&own).await?;
    dispatch(&own, pick(&shadow)).await;
    // Changing one's mind before sending leaves the conversation alone.
    dispatch(&own, pick("codex")).await;
    send(&own, 1).await;
    dispatch(&own, pick(&shadow)).await;
    send(&own, 2).await;
    dispatch(&own, pick("codex")).await;
    effects_done(own.db.path(), THREAD).await;
    // No in-memory indication of a switch survives reopening the database.
    let old = Arc::downgrade(&own);
    drop(own);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while old.strong_count() > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await?;
    let own = reopen(&tern_server_files::canonicalize(dir.path())?)?;
    send(&own, 3).await;
    send(&own, 4).await;
    let db = own.db.path();
    let conn = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut rows = conn.prepare(
        "SELECT payload_json FROM orchestration_v2_projection_runs
        WHERE thread_id = ?1 ORDER BY ordinal",
    )?;
    let runs = rows
        .query_map([THREAD], |row| row.get::<_, String>(0))?
        .map(|row| Ok(serde_json::from_str::<Value>(&row?)?))
        .collect::<TestResult<Vec<_>>>()?;
    assert_eq!(runs.len(), 5);
    for (index, run) in runs.iter().enumerate() {
        assert_eq!(run["status"], "completed", "{run}");
        assert_eq!(run["freshContext"] == true, matches!(index, 2 | 3));
        assert_eq!(
            run["providerInstanceId"],
            if index == 2 { shadow.as_str() } else { "codex" }
        );
    }
    assert_eq!(runs[0]["providerThreadId"], runs[1]["providerThreadId"]);
    assert_ne!(runs[0]["providerThreadId"], runs[3]["providerThreadId"]);
    assert_eq!(runs[3]["providerThreadId"], runs[4]["providerThreadId"]);
    let count = |query| conn.query_row(query, [THREAD], |row| row.get::<_, i64>(0));
    assert_eq!(
        count(
            "SELECT count(DISTINCT json_extract(payload_json, '$.nativeThreadRef.nativeId'))
        FROM orchestration_v2_projection_provider_threads WHERE thread_id = ?1"
        )?,
        3
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM orchestration_v2_projection_turn_items
        WHERE thread_id = ?1 AND type = 'user_message'"
        )?,
        5
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM orchestration_v2_projection_context_transfers
        WHERE target_thread_id = ?1"
        )?,
        0
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn shadow_rejects_a_continuation_or_removed_target() -> TestResult {
    let (_dir, own) = start().await?;
    let shadow = issue(&own).await?;
    dispatch(&own, pick(&shadow)).await;
    let mut resume = message(THREAD, 1);
    resume["manualContinuationOfRunId"] = json!("previous");
    let refused = own.threads.dispatch_from_client(&resume).await;
    assert!(
        matches!(&refused,Answer::Exit(Err(e)) if e.to_string().contains("different Codex home")),
        "{refused:?}"
    );
    own.settings
        .update(&json!({"providerInstanceMutation":{"operation":"remove","instanceId":shadow}}))
        .await
        .map_err(|e| e.to_string())?;
    let result = own.threads.dispatch_from_client(&message(THREAD, 2)).await;
    assert!(
        matches!(&result,Answer::Exit(Err(e)) if e.to_string().contains("verify the Codex account")),
        "{result:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn shadow_scheduled_message_never_transfers_the_conversation() -> TestResult {
    let (_dir, own) = start().await?;
    let shadow = issue(&own).await?;
    dispatch(&own, pick(&shadow)).await;
    let mut scheduled = message(THREAD, 1);
    scheduled["scheduledTaskId"] = json!("task");
    let result = own.threads.dispatch(&scheduled).await;
    assert!(matches!(result, Answer::Exit(Ok(_))), "{result:?}");
    settle(own.db.path(), THREAD, 2).await;
    let conn =
        Connection::open_with_flags(own.db.path(), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let fresh:bool=conn.query_row("SELECT json_extract(payload_json,'$.freshContext') FROM orchestration_v2_projection_runs WHERE thread_id=?1 ORDER BY ordinal DESC LIMIT 1",[THREAD],|r|r.get(0))?;
    assert!(fresh);
    let transfers:i64=conn.query_row("SELECT count(*) FROM orchestration_v2_projection_context_transfers WHERE target_thread_id=?1",[THREAD],|r|r.get(0))?;
    assert_eq!(transfers, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_switch_cannot_redirect_a_queued_message() -> TestResult {
    let (_dir, own) = setup().await?;
    let mut turns = fake_provider::controlled(&own);
    thread(&own).await;
    let timeout = std::time::Duration::from_secs(5);
    dispatch(&own, message(THREAD, 0)).await;
    let running = tokio::time::timeout(timeout, turns.recv()).await?.unwrap();
    let shadow = issue(&own).await?;
    let busy = own.threads.dispatch_from_client(&pick(&shadow)).await;
    assert!(
        matches!(busy, Answer::Exit(Err(e)) if e.to_string().contains("OrchestratorProviderSelectionBusyError"))
    );
    let mut queued = message(THREAD, 1);
    queued["dispatchMode"] = json!({"type":"queue_after_active"});
    queued.as_object_mut().unwrap().remove("deliveryIntent");
    dispatch(&own, queued).await;
    assert!(turns.try_recv().is_err());
    running.finish("completed").await?;
    tokio::time::timeout(timeout, turns.recv())
        .await?
        .unwrap()
        .finish("completed")
        .await?;
    settle(own.db.path(), THREAD, 2).await;
    let db =
        Connection::open_with_flags(own.db.path(), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let run:String=db.query_row("SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id=?1 ORDER BY ordinal DESC LIMIT 1",[THREAD],|r|r.get(0))?;
    let run: Value = serde_json::from_str(&run)?;
    assert_ne!(run["freshContext"], true);
    assert_eq!(run["providerInstanceId"], "codex");
    Ok(())
}
