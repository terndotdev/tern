//! Threads and messages as the tests dispatch them, and waits until a thread's runs and effects
//! settled. A thread names the `devReplay` instance unless a test picks another, such as
//! `fake_provider`'s.

use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};

pub fn create_thread(thread: &str, scenario: &str) -> Value {
    json!({
        "type": "thread.create",
        "commandId": format!("s-{thread}"),
        "threadId": thread,
        "projectId": "p-main",
        "title": format!("Thread {thread}"),
        "createdBy": "user",
        "creationSource": "web",
        "modelSelection": { "instanceId": "devReplay", "model": scenario },
        // The approval scenario asks only when approvals are required.
        "runtimeMode": if scenario == "approval" { "approval-required" } else { "full-access" },
        "interactionMode": "default",
        "branch": null,
        "worktreePath": null,
    })
}

pub fn message(thread: &str, index: usize) -> Value {
    json!({
        "type": "message.dispatch",
        "commandId": format!("s-{thread}-m{index}"),
        "threadId": thread,
        "messageId": format!("m-{thread}-{index}"),
        "text": format!("Message {index} to {thread}"),
        "attachments": [],
        "createdBy": "user",
        "creationSource": "web",
        "dispatchMode": { "type": "start_immediately" },
        "deliveryIntent": "auto",
    })
}

/// Waits until none of the thread's runs is under way, or one waits on the user.
pub async fn settle(db: &Path, thread: &str, runs: usize) {
    let started = Instant::now();
    loop {
        let (count, busy): (i64, i64) = Connection::open_with_flags(
            db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .and_then(|connection| {
            connection.query_row(
                "SELECT COUNT(*), COALESCE(SUM(status IN ('preparing', 'queued', 'starting', 'running')), 0) \
                 * NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_runtime_requests \
                   WHERE thread_id = ?1 AND resolved_at IS NULL) \
                 FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
                [thread],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .unwrap_or((0, 1));
        if count as usize >= runs && busy == 0 {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "{thread} did not settle: {count} runs, {busy} busy"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Waits until none of `thread`'s effects is pending or running, such as the checkpoint capture
/// a turn's end dispatches after its run settled, so the next command's sequence does not
/// depend on which of the two came first.
pub async fn effects_done(db: &Path, thread: &str) {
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
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "{thread}'s effects did not finish"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
