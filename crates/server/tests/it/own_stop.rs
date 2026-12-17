//! Stop through the client RPC, with real own-mode records and an in-process provider.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{Value, json};
use tern_server::own::{self, Own};
use tern_server_threads::threads::pull_request_sync::linked_threads;
use tern_server_threads::threads::watches::{WakeDraft, WatchEntry, WatchSync, wake_message};
use tern_server_threads::threads::{Command, Kind};
use tokio::task::JoinHandle;

use crate::common::{
    self, Socket, TestResult, call, connect_address, fake_provider, open, scratch_tools,
};

const DISPATCH: &str = "orchestration.dispatchCommand";

fn database(path: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
}

fn thread_record(path: &Path, thread: &str) -> TestResult<Value> {
    let payload: String = database(path)?.query_row(
        "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        [thread],
        |row| row.get(0),
    )?;
    Ok(serde_json::from_str(&payload)?)
}

fn run_status(path: &Path, thread: &str, ordinal: i64) -> rusqlite::Result<Option<String>> {
    database(path)?.query_row(
        "SELECT status FROM orchestration_v2_projection_runs WHERE thread_id = ?1 AND ordinal = ?2",
        rusqlite::params![thread, ordinal],
        |row| row.get(0),
    ).optional()
}

async fn wait_for_run(path: &Path, thread: &str, status: &str) -> TestResult {
    tokio::time::timeout(Duration::from_secs(15), async {
        while run_status(path, thread, 1)?.as_deref() != Some(status) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        TestResult::Ok(())
    })
    .await
    .map_err(|_| {
        format!(
            "{thread} did not become {status}: {:?}",
            run_status(path, thread, 1)
        )
    })?
}

async fn dispatch(socket: &mut Socket, command: &Value) -> TestResult<Value> {
    let exit = call(socket, 1, DISPATCH, command).await?;
    assert_eq!(exit["_tag"], "Success", "{command}: {exit}");
    Ok(exit)
}

async fn create_thread(socket: &mut Socket, thread: &str) -> TestResult {
    let mut create = common::replay::create_thread(thread, "default");
    create["modelSelection"] = fake_provider::selection();
    dispatch(socket, &create).await?;
    Ok(())
}

async fn watch(own: &Own, thread: &str, number: u64, watching: bool) {
    let answer = own.threads.dispatch(&json!({
        "type": "thread.pull-request.watch",
        "commandId": format!("{thread}-watch-{number}-{watching}"),
        "threadId": thread,
        "host": "github.com",
        "repository": "example/fixture",
        "number": number,
        "watching": watching,
        "until": "merged",
        "link": {"url": format!("https://github.com/example/fixture/pull/{number}"), "source": "agent"},
    })).await;
    assert!(
        matches!(answer, tern_server_wire::Answer::Exit(Ok(_))),
        "{answer:?}"
    );
}

struct ServerTask(JoinHandle<std::io::Result<()>>);

impl ServerTask {
    async fn stop(&mut self) -> TestResult {
        self.0.abort();
        match tokio::time::timeout(Duration::from_secs(5), &mut self.0)
            .await
            .map_err(|_| "the fixture listener did not stop")?
        {
            Err(error) if error.is_cancelled() => Ok(()),
            result => Ok(result??),
        }
    }
}

impl Drop for ServerTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn serve(own: Arc<Own>) -> TestResult<(Socket, ServerTask)> {
    let token = own
        .access
        .issue_cli_session("stop-test", jiff::Timestamp::now().as_millisecond())
        .map_err(|error| format!("issue fixture Stop session: {error:?}"))?
        .token;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("ws://{}/ws", listener.local_addr()?);
    let server = ServerTask(tokio::spawn(own::serve(listener, own)));
    Ok((open(&connect_address(address, token)).await?, server))
}

async fn start(dir: &Path) -> TestResult<(Arc<Own>, Socket, ServerTask)> {
    let home = dir.join("home");
    let workspace = dir.join("workspace");
    let base = dir.join("own");
    std::fs::create_dir(&home)?;
    std::fs::create_dir(&workspace)?;
    let own = Own::open_with(&base, &base, scratch_tools(&home))?;
    fake_provider::attach_paused(&own);
    let (mut socket, server) = serve(own.clone()).await?;
    let project = call(
        &mut socket,
        1,
        "projects.mutate",
        &json!({
            "type": "project.create", "commandId": "stop-project", "projectId": "p-main",
            "title": "Stop fixture", "workspaceRoot": workspace,
        }),
    )
    .await?;
    assert_eq!(project["_tag"], "Success", "{project}");
    Ok((own, socket, server))
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_interrupts_only_the_target_and_ends_its_pull_request_watches() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (own, mut socket, _server) = start(dir.path()).await?;
    let db = own.db.path();
    for thread in ["target", "other"] {
        create_thread(&mut socket, thread).await?;
        dispatch(&mut socket, &common::replay::message(thread, 0)).await?;
        wait_for_run(db, thread, "running").await?;
        watch(&own, thread, 12, true).await;
    }
    watch(&own, "target", 13, true).await;
    watch(&own, "target", 14, true).await;
    watch(&own, "target", 14, false).await;
    let before = thread_record(db, "target")?["pullRequests"].clone();
    let other = thread_record(db, "other")?["pullRequests"].clone();
    assert!(before[0]["watch"].is_object());
    assert!(before[1]["watch"].is_object());
    assert!(before[2]["endedWatch"].is_object());

    let unsupported = call(
        &mut socket,
        1,
        DISPATCH,
        &json!({
            "type": "run.interrupt", "commandId": "interrupt-target", "threadId": "target",
            "runId": "run:thread:target:ordinal:1", "holdQueue": false,
        }),
    )
    .await?;
    assert_eq!(unsupported["_tag"], "Failure");
    assert!(
        unsupported["cause"][0]["error"]["detail"]
            .as_str()
            .ok_or("unsupported stop command had no detail")?
            .contains("`run.interrupt`")
    );
    assert_eq!(run_status(db, "target", 1)?.as_deref(), Some("running"));
    assert_eq!(thread_record(db, "target")?["pullRequests"], before);

    let mut stop = json!({
        "type": "thread.stop", "commandId": "stop-target", "threadId": "target",
    });
    let accepted = dispatch(&mut socket, &stop).await?;
    wait_for_run(db, "target", "interrupted").await?;
    let ended = thread_record(db, "target")?["pullRequests"].clone();
    for index in [0, 1] {
        let mut expected = before[index].clone();
        let watch = expected
            .as_object_mut()
            .and_then(|link| link.remove("watch"))
            .ok_or("fixture link had no watch")?;
        expected["endedWatch"] = watch;
        assert_eq!(ended[index], expected);
    }
    assert_eq!(ended[2], before[2]);
    assert_eq!(run_status(db, "other", 1)?.as_deref(), Some("running"));
    assert_eq!(thread_record(db, "other")?["pullRequests"], other);

    assert_eq!(dispatch(&mut socket, &stop).await?, accepted);
    stop["commandId"] = json!("stop-target-again");
    dispatch(&mut socket, &stop).await?;
    assert_eq!(thread_record(db, "target")?["pullRequests"], ended);
    let stop_writes: i64 = database(db)?.query_row(
        "SELECT COUNT(*) FROM orchestration_events
         WHERE stream_id = 'target' AND event_type = 'thread.pull-request-synced'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(
        stop_writes, 5,
        "four watch commands and one Stop synced the links"
    );
    dispatch(
        &mut socket,
        &json!({"type":"thread.stop", "commandId":"stop-other", "threadId":"other"}),
    )
    .await?;
    wait_for_run(db, "other", "interrupted").await?;
    for thread in ["target", "other"] {
        common::replay::effects_done(db, thread).await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_holds_a_queued_watch_wake_and_the_watch_stays_ended_after_restart() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (own, mut socket, mut server) = start(dir.path()).await?;
    let thread = "target";
    let db = own.db.path().to_owned();
    create_thread(&mut socket, thread).await?;
    dispatch(&mut socket, &common::replay::message(thread, 0)).await?;
    wait_for_run(&db, thread, "running").await?;
    watch(&own, thread, 12, true).await;

    let watch = thread_record(&db, thread)?["pullRequests"][0]["watch"].clone();
    let entries = vec![WatchEntry {
        key: tern_server_vcs::pull_requests::normalize_key("github.com", "example/fixture", 12),
        started_at: watch["startedAt"]
            .as_str()
            .ok_or("fixture watch has no start time")?
            .to_owned(),
        watch: Some(watch.clone()),
        checks_pending_before: None,
        ended_watch: None,
        includes_remarks: false,
    }];
    let wake = wake_message(
        &entries,
        WakeDraft {
            message_id: "monitor-wake".into(),
            text: "Checks failed".into(),
            notification: json!({"outcome":"failed", "summary":"#12: checks failed"}),
            sections: None,
        },
    );
    let mut sync = Command {
        command_id: "monitor-sync".into(),
        thread_id: thread.into(),
        kind: Kind::PullRequestWatchSync(Box::new(WatchSync {
            entries,
            wake: Some(Box::new(wake)),
        })),
    };
    own.threads.dispatch_internal(&sync);
    assert_eq!(run_status(&db, thread, 2)?.as_deref(), Some("queued"));

    let stop = json!({"type":"thread.stop", "commandId":"stop-with-wake", "threadId":thread});
    let accepted = dispatch(&mut socket, &stop).await?;
    wait_for_run(&db, thread, "interrupted").await?;
    assert_eq!(run_status(&db, thread, 2)?.as_deref(), Some("queued"));
    let held: bool = database(&db)?.query_row(
        "SELECT json_extract(payload_json, '$.queueHeld') FROM orchestration_v2_projection_runs
         WHERE thread_id = ?1 AND ordinal = 2",
        [thread],
        |row| row.get(0),
    )?;
    assert!(held);
    let ended = thread_record(&db, thread)?["pullRequests"][0].clone();
    assert!(ended.get("watch").is_none());
    assert_eq!(ended["endedWatch"], watch);

    // A host read that began before Stop can no longer revive the watch.
    sync.command_id = "in-flight-monitor-sync".into();
    own.threads.dispatch_internal(&sync);
    assert_eq!(thread_record(&db, thread)?["pullRequests"][0], ended);
    assert!(run_status(&db, thread, 3)?.is_none());

    let stored_wake: String = database(&db)?.query_row(
        "SELECT payload_json FROM orchestration_v2_projection_messages WHERE message_id = 'monitor-wake'",
        [], |row| row.get(0),
    )?;
    assert_eq!(
        serde_json::from_str::<Value>(&stored_wake)?["notification"]["source"]["pullRequest"]["watchStartedAt"],
        watch["startedAt"],
        "{stored_wake}"
    );

    common::replay::effects_done(&db, thread).await;
    socket.close(None).await?;
    server.stop().await?;
    let old = Arc::downgrade(&own);
    drop(own);
    tokio::time::timeout(Duration::from_secs(5), async {
        while old.strong_count() != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .map_err(|_| "the first server still owns the database")?;

    let base = dir.path().join("own");
    let reopened = Own::open_with(&base, &base, scratch_tools(&dir.path().join("home")))?;
    reopened
        .recover(tern_server_threads::turns::recovery::Trigger::Startup)
        .await;
    let (mut socket, _server) = serve(reopened).await?;
    assert_eq!(dispatch(&mut socket, &stop).await?, accepted);
    assert_eq!(thread_record(&db, thread)?["pullRequests"][0], ended);
    assert_eq!(run_status(&db, thread, 2)?.as_deref(), Some("queued"));
    dispatch(
        &mut socket,
        &json!({"type":"queue.resume", "commandId":"resume", "threadId":thread}),
    )
    .await?;
    assert_eq!(run_status(&db, thread, 2)?.as_deref(), Some("cancelled"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn archive_and_delete_keep_their_watch_lifecycle() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (own, mut socket, _server) = start(dir.path()).await?;
    let db = own.db.path();
    for thread in ["archive", "delete"] {
        create_thread(&mut socket, thread).await?;
        watch(&own, thread, 12, true).await;
        assert_eq!(linked_threads(&own.threads, Some(thread))?.len(), 1);
    }
    let watch = thread_record(db, "archive")?["pullRequests"][0]["watch"].clone();
    dispatch(
        &mut socket,
        &json!({"type":"thread.archive", "commandId":"archive", "threadId":"archive"}),
    )
    .await?;
    assert!(linked_threads(&own.threads, Some("archive"))?.is_empty());
    dispatch(
        &mut socket,
        &json!({"type":"thread.unarchive", "commandId":"unarchive", "threadId":"archive"}),
    )
    .await?;
    let unarchived = thread_record(db, "archive")?["pullRequests"][0].clone();
    assert!(unarchived.get("watch").is_none());
    assert_eq!(unarchived["endedWatch"], watch);

    dispatch(
        &mut socket,
        &json!({"type":"thread.delete", "commandId":"delete", "threadId":"delete"}),
    )
    .await?;
    assert!(linked_threads(&own.threads, Some("delete"))?.is_empty());
    Ok(())
}
