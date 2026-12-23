//! Own mode's provider sessions and launches, with turns on a provider that runs in the test
//! process (`common::fake_provider`), so no Node or model runs.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use tern_server::own::Own;

use crate::common::replay::*;
use crate::common::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const LAUNCH: &str = "orchestration.launchThread";

/// Own mode on a scratch folder with turns on the fake provider, and a project at `root/main`.
async fn start() -> TestResult<(tempfile::TempDir, PathBuf, Arc<Own>, String)> {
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
    Ok((dir, root, own, address))
}

/// A thread on the fake provider.
fn thread(thread: &str) -> Value {
    let mut create = create_thread(thread, "default");
    create["modelSelection"] = fake_provider::selection();
    create
}

fn launch(command: &str, thread: &str, project: &str, first: bool) -> Value {
    let mut input = json!({
        "commandId": command,
        "threadId": thread,
        "projectId": project,
        "title": format!("Launch {thread}"),
        "generateTitle": false,
        "modelSelection": fake_provider::selection(),
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "workspaceStrategy": { "type": "root" },
    });
    if first {
        input["initialMessage"] = json!({
            "messageId": format!("m-{thread}"),
            "text": format!("First message to {thread}"),
            "attachments": [],
        });
    }
    input
}

/// Waits until the thread's runs settled and its effects ran.
async fn quiet(db: &Path, thread: &str, runs: usize) {
    settle(db, thread, runs).await;
    effects_done(db, thread).await;
}

/// A session whose turn ended is released once it stayed idle, its record
/// `stopped`, and the thread's next message opens it again.
#[tokio::test(flavor = "multi_thread")]
async fn idle_release() -> TestResult {
    let (_dir, root, own, address) = start().await?;
    own.turns.set_session_idle_timeout(Duration::from_secs(1));
    let db = own.db.path().to_owned();
    let mut socket = open(&address).await?;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await?["_tag"],
        "Success"
    );
    let exit = call(&mut socket, 2, DISPATCH, &thread("t-idle")).await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let session = |db: &Path| -> rusqlite::Result<Option<(String, i64)>> {
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?
            .query_row(
                "SELECT status, (SELECT COUNT(*) FROM orchestration_events \
                   WHERE stream_id = 't-idle' AND event_type = 'provider-session.attached') \
                 FROM orchestration_v2_projection_provider_sessions WHERE thread_id = 't-idle'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
    };
    let wait_for = |status: &'static str, db: PathBuf| async move {
        let started = Instant::now();
        while !session(&db)?.is_some_and(|(current, _)| current == status) {
            if started.elapsed() >= Duration::from_secs(30) {
                return Err(format!("the session never became {status}").into());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        TestResult::Ok(())
    };

    let exit = call(&mut socket, 3, DISPATCH, &message("t-idle", 0)).await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    quiet(&db, "t-idle", 1).await;
    wait_for("stopped", db.clone()).await?;
    assert_eq!(
        session(&db)?.ok_or("idle provider session is missing")?.1,
        1
    );

    let exit = call(&mut socket, 4, DISPATCH, &message("t-idle", 1)).await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    quiet(&db, "t-idle", 2).await;
    let completed: i64 =
        Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?.query_row(
            "SELECT COUNT(*) FROM orchestration_v2_projection_runs \
             WHERE thread_id = 't-idle' AND status = 'completed'",
            [],
            |row| row.get(0),
        )?;
    assert_eq!(
        completed, 2,
        "the second turn ran on the session opened again"
    );
    assert_eq!(
        session(&db)?.ok_or("idle provider session is missing")?.1,
        2
    );
    wait_for("stopped", db.clone()).await?;
    Ok(())
}

/// A launch that asks for a generated title keeps the one it was launched with when the
/// generation fails, as it does here where no provider can generate one, and its run still runs.
/// A launch into a worktree of a project outside Git is refused before anything is written.
#[tokio::test(flavor = "multi_thread")]
async fn launch_titles() -> TestResult {
    let (_dir, root, own, address) = start().await?;
    let db = own.db.path().to_owned();
    let mut socket = open(&address).await?;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await?["_tag"],
        "Success"
    );

    let mut input = launch("l-title", "t-title", "p-main", true);
    input["generateTitle"] = json!(true);
    let exit = call(&mut socket, 2, LAUNCH, &input).await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    assert!(
        exit.to_string()
            .contains(r#""titleRegeneration":{"requestId":"l-title""#),
        "{exit}"
    );
    quiet(&db, "t-title", 1).await;
    let (title, regeneration, run, effect): (String, Option<String>, String, String) =
        Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?
            .query_row(
                "SELECT json_extract(thread.payload_json, '$.title'), \
                 json_extract(thread.payload_json, '$.titleRegeneration'), \
                 (SELECT status FROM orchestration_v2_projection_runs WHERE thread_id = 't-title'), \
                 (SELECT status FROM orchestration_v2_effect_outbox \
                   WHERE effect_id = 'effect:l-title:thread-title.generate') \
                 FROM orchestration_v2_projection_threads AS thread WHERE thread_id = 't-title'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
    assert_eq!(
        (title.as_str(), regeneration, run.as_str(), effect.as_str()),
        ("Launch t-title", None, "completed", "succeeded")
    );

    let mut input = launch("l-worktree", "t-worktree", "p-main", true);
    input["workspaceStrategy"] = json!({ "type": "worktree", "baseRef": "main" });
    let exit = call(&mut socket, 3, LAUNCH, &input).await?;
    assert_ne!(exit["_tag"], "Success");
    assert!(
        exit.to_string().contains(r#"is not a Git repository."#),
        "{exit}"
    );
    let threads: i64 = Connection::open_with_flags(
        &db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?
    .query_row(
        "SELECT COUNT(*) FROM orchestration_v2_projection_threads WHERE thread_id = 't-worktree'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(threads, 0);
    Ok(())
}

#[tokio::test]
async fn fake_provider_retries_after_invalid_input_and_cleans_up_on_close() -> TestResult {
    use tern_server_provider::{AdapterError, Operation, ProviderAdapter, SessionEvent};
    use tokio::sync::mpsc;

    let (send, mut events) = mpsc::channel(4);
    let (control, mut turns) = mpsc::unbounded_channel();
    let provider = fake_provider::FakeProvider::new(send, true, false, Some(control));
    let missing_session = provider
        .open_session(fake_provider::INSTANCE, json!({}))
        .await;
    assert!(matches!(missing_session, Err(AdapterError::Failed(_))));
    let session = provider
        .open_session(
            fake_provider::INSTANCE,
            json!({"providerSessionId": "fixture"}),
        )
        .await?;
    let invalid = session
        .run(Operation::StartTurn, json!({"providerTurnOrdinal": 1}))
        .await;
    assert!(matches!(invalid, Err(AdapterError::Failed(_))));
    assert!(events.try_recv().is_err());
    assert!(turns.try_recv().is_err());

    let turn = json!({"threadId":"thread", "providerTurnOrdinal":1});
    session.run(Operation::StartTurn, turn.clone()).await?;
    let SessionEvent::Event { event, .. } = events.try_recv()? else {
        return Err("fake provider did not publish the start event".into());
    };
    assert_eq!(event["providerTurn"]["status"], "running");
    assert_eq!(turns.try_recv()?.thread, "thread");

    let wrong = session
        .run(Operation::InterruptTurn, json!({"providerTurnId":"wrong"}))
        .await;
    assert_eq!(wrong, Err(AdapterError::Closed));
    let request = json!({"providerTurnId":"fake-turn-thread-1"});
    session
        .run(Operation::InterruptTurn, request.clone())
        .await?;
    let SessionEvent::Event { event, .. } = events.try_recv()? else {
        return Err("fake provider did not publish a terminal event".into());
    };
    assert_eq!(event["status"], "interrupted");
    assert_eq!(
        session.run(Operation::InterruptTurn, request.clone()).await,
        Err(AdapterError::Closed)
    );

    session.run(Operation::StartTurn, turn).await?;
    let _ = events.try_recv()?;
    let _ = turns.try_recv()?;
    session.close().await?;
    assert_eq!(
        session.run(Operation::InterruptTurn, request).await,
        Err(AdapterError::Closed)
    );
    assert!(events.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn fake_provider_drops_no_start_or_terminal_event_when_the_controller_is_gone() -> TestResult
{
    use tern_server_provider::{AdapterError, Operation, ProviderAdapter};
    use tokio::sync::mpsc;

    let (send, mut events) = mpsc::channel(4);
    let (control, turns) = mpsc::unbounded_channel();
    drop(turns);
    let provider = fake_provider::FakeProvider::new(send, true, false, Some(control));
    let session = provider
        .open_session(
            fake_provider::INSTANCE,
            json!({"providerSessionId": "fixture"}),
        )
        .await?;
    let start = json!({"threadId":"thread", "providerTurnOrdinal":1});
    let end = json!({"providerTurnId":"fake-turn-thread-1"});
    assert_eq!(
        session.run(Operation::StartTurn, start).await,
        Err(AdapterError::Closed)
    );
    assert_eq!(
        session.run(Operation::InterruptTurn, end).await,
        Err(AdapterError::Closed)
    );
    assert!(events.try_recv().is_err());
    session.close().await?;
    Ok(())
}
