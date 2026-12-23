//! Switching Google profiles keeps the app thread but never hands its history to agy.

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
    json!({"instanceId": instance, "model": "flash"})
}

fn reopen(root: &Path) -> TestResult<Arc<Own>> {
    let base = root.join("own");
    let own = Own::open_with(&base, &base, scratch_tools(&root.join("home")))?;
    fake_provider::attach_google(&own);
    Ok(own)
}

async fn dispatch(own: &Own, input: Value) {
    let answer = own.threads.dispatch_from_client(&input).await;
    assert!(matches!(answer, Answer::Exit(Ok(_))), "{input}: {answer:?}");
}

fn pick(account: &str) -> Value {
    json!({"type": "thread.model-selection.set", "threadId": THREAD,
        "commandId": format!("pick-{account}"), "modelSelection": selection(account)})
}

async fn start() -> TestResult<(tempfile::TempDir, Arc<Own>)> {
    let dir = tempfile::tempdir()?;
    let root = tern_server_files::canonicalize(dir.path())?;
    let home = root.join("home");
    let base = root.join("own");
    std::fs::create_dir_all(&home)?;
    std::fs::create_dir_all(base.join("userdata"))?;
    let instance = json!({"driver": "antigravity", "config": {"setupMode": "managed"}});
    std::fs::write(
        base.join("userdata/settings.json"),
        json!({"providerInstances": {
            "work": instance, "personal": instance
        }})
        .to_string(),
    )?;
    let own = reopen(&root)?;
    let project = json!({"type": "project.create", "commandId": "project", "projectId": "p-main",
        "title": "Project", "workspaceRoot": home});
    own.projects
        .mutate(&project)
        .await
        .map_err(|err| err.to_string())?;
    let mut create = create_thread(THREAD, "default");
    create["modelSelection"] = selection("work");
    dispatch(&own, create).await;
    send(&own, 0).await;
    Ok((dir, own))
}

async fn send(own: &Own, index: usize) {
    dispatch(own, message(THREAD, index)).await;
    settle(own.db.path(), THREAD, index + 1).await;
    effects_done(own.db.path(), THREAD).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn returning_to_a_google_profile_starts_another_native_conversation() -> TestResult {
    let (dir, own) = start().await?;
    dispatch(&own, pick("personal")).await;
    send(&own, 1).await;
    dispatch(&own, pick("work")).await;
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
    send(&own, 2).await;
    send(&own, 3).await;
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
    assert_eq!(runs.len(), 4);
    for (index, run) in runs.iter().enumerate() {
        assert_eq!(run["status"], "completed", "{run}");
        assert_eq!(run["freshContext"] == true, matches!(index, 1 | 2));
        assert_eq!(
            run["providerInstanceId"],
            if index == 1 { "personal" } else { "work" }
        );
    }
    assert_ne!(runs[0]["providerThreadId"], runs[2]["providerThreadId"]);
    assert_eq!(runs[2]["providerThreadId"], runs[3]["providerThreadId"]);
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
        4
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
async fn a_scheduled_message_and_a_different_driver_still_require_handoff_support() -> TestResult {
    let (_dir, own) = start().await?;
    dispatch(&own, pick("personal")).await;
    let mut scheduled = message(THREAD, 1);
    scheduled["scheduledTaskId"] = json!("task");
    let result = own.threads.dispatch(&scheduled).await;
    assert!(
        matches!(&result, Answer::Exit(Err(error)) if error.to_string().contains("context_handoff")),
        "{result:?}"
    );
    dispatch(&own, pick("codex")).await;
    let result = own.threads.dispatch_from_client(&message(THREAD, 2)).await;
    assert!(
        matches!(&result, Answer::Exit(Err(error)) if error.to_string().contains("context_handoff")),
        "{result:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_profile_that_disappears_after_selection_cannot_receive_the_next_message() -> TestResult {
    let (_dir, own) = start().await?;
    dispatch(&own, pick("personal")).await;
    own.settings
        .update(&json!({"patch": {}, "providerInstanceMutation": {
            "operation": "remove", "instanceId": "personal"
        }}))
        .await
        .map_err(|err| err.to_string())?;
    let result = own.threads.dispatch_from_client(&message(THREAD, 1)).await;
    assert!(
        matches!(&result, Answer::Exit(Err(error)) if error.to_string().contains("Could not verify the Google account switch")),
        "{result:?}"
    );
    Ok(())
}
