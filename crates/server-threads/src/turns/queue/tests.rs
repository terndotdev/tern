//! A queued run whose thread moved on while it waited (#1275): it starts where the thread is,
//! or is cancelled when it has nothing left to deliver, so it holds up nothing behind it.

use serde_json::json;

use super::*;
use crate::turns::intake::tests::{
    COORDINATOR, Thread as Seeded, automatic_messages, coordinator, steers,
};

const LATER: &str = "2026-12-10T17:00:00.000Z";

fn run(seeded: &Seeded, sql: &str) {
    seeded.db.write(|tx| tx.execute_batch(sql)).unwrap();
}

/// The thread's model moves to Codex.
fn pick_codex(seeded: &Seeded) {
    run(
        seeded,
        "UPDATE orchestration_v2_projection_threads SET payload_json = json_set(payload_json, \
         '$.modelSelection', json('{\"instanceId\":\"codex\",\"model\":\"gpt-5.5\"}'))",
    );
}

/// Run `r9` completed on Codex, on provider thread `pt2`, which the thread follows since.
fn ran_on_codex(seeded: &Seeded) {
    pick_codex(seeded);
    let provider_thread = json!({
        "id": "pt2", "driver": "codex", "providerInstanceId": "codex",
        "providerSessionId": "s2", "appThreadId": COORDINATOR, "ownerNodeId": null,
        "nativeThreadRef": { "driver": "codex", "nativeId": "native2", "strength": "strong" },
        "nativeConversationHeadRef": null, "status": "idle", "firstRunOrdinal": 9,
        "lastRunOrdinal": 9, "handoffIds": [], "forkedFrom": null, "createdAt": LATER,
        "updatedAt": LATER,
    });
    let ran = json!({
        "id": "r9", "threadId": COORDINATOR, "ordinal": 9, "providerInstanceId": "codex",
        "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
        "providerThreadId": "pt2", "userMessageId": null, "rootNodeId": "n9",
        "activeAttemptId": "a9", "status": "completed", "queuePosition": null,
        "requestedAt": LATER, "startedAt": LATER, "completedAt": LATER, "checkpointId": null,
        "contextHandoffId": null,
    });
    let asked = json!({
        "id": "i9", "threadId": COORDINATOR, "runId": "r9", "nodeId": "n9",
        "providerThreadId": "pt2", "ordinal": 900, "status": "completed", "startedAt": LATER,
        "completedAt": LATER, "updatedAt": LATER, "type": "user_message", "messageId": "m9",
        "text": "Go on.", "attachments": [], "inputIntent": "turn_start",
    });
    seeded
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO orchestration_v2_projection_provider_threads \
                 (provider_thread_id, thread_id, provider, provider_session_id, status, \
                  updated_at, payload_json, provider_instance_id) \
                 VALUES ('pt2', ?1, 'codex', 's2', 'idle', ?2, ?3, 'codex')",
                rusqlite::params![COORDINATOR, LATER, provider_thread.to_string()],
            )?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, \
                 provider, provider_thread_id, status, requested_at, completed_at, payload_json, \
                 provider_instance_id) \
                 VALUES ('r9', ?1, 9, 'codex', 'pt2', 'completed', ?2, ?2, ?3, 'codex')",
                rusqlite::params![COORDINATOR, LATER, ran.to_string()],
            )?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, thread_id, \
                 run_id, node_id, provider_thread_id, type, status, ordinal, updated_at, \
                 payload_json) \
                 VALUES ('i9', ?1, 'r9', 'n9', 'pt2', 'user_message', 'completed', 900, ?2, ?3)",
                rusqlite::params![COORDINATOR, LATER, asked.to_string()],
            )?;
            tx.execute(
                "UPDATE orchestration_v2_projection_threads \
                 SET payload_json = json_set(payload_json, '$.activeProviderThreadId', 'pt2')",
                [],
            )
        })
        .unwrap();
}

fn starts(seeded: &Seeded) -> Started {
    seeded
        .db
        .write(|tx| start_next(tx, COORDINATOR, &Options::default()))
        .unwrap()
}

fn stored(seeded: &Seeded, table: &str, id: &str) -> Value {
    let key = match table {
        "runs" => "run_id",
        "nodes" => "node_id",
        "run_attempts" => "attempt_id",
        "checkpoint_scopes" => "scope_id",
        "provider_threads" => "provider_thread_id",
        other => panic!("no key for {other}"),
    };
    let payload: String = seeded
        .db
        .read(|tx| {
            tx.query_row(
                &format!(
                    "SELECT payload_json FROM orchestration_v2_projection_{table} WHERE {key} = ?1"
                ),
                [id],
                |row| row.get(0),
            )
        })
        .unwrap();
    serde_json::from_str(&payload).unwrap()
}

/// `run_id` starts on Codex, in `provider_thread`, with its scope, node and attempt there too.
fn assert_moved(seeded: &Seeded, run_id: &str, provider_thread: &str, kind: &str) {
    let started = stored(seeded, "runs", run_id);
    assert_eq!(started["status"], "starting", "{kind}");
    assert_eq!(started["providerInstanceId"], "codex", "{kind}");
    assert_eq!(started["modelSelection"]["model"], "gpt-5.5", "{kind}");
    assert_eq!(started["providerThreadId"], provider_thread, "{kind}");
    let attempt = stored(
        seeded,
        "run_attempts",
        started["activeAttemptId"].as_str().unwrap(),
    );
    assert_eq!(attempt["providerInstanceId"], "codex", "{kind}");
    assert_eq!(attempt["providerThreadId"], provider_thread, "{kind}");
    let node = stored(seeded, "nodes", started["rootNodeId"].as_str().unwrap());
    assert_eq!(node["providerThreadId"], provider_thread, "{kind}");
    let scope = stored(
        seeded,
        "checkpoint_scopes",
        node["checkpointScopeId"].as_str().unwrap(),
    );
    assert_eq!(scope["runId"], run_id, "{kind}");
    assert_eq!(scope["providerThreadId"], provider_thread, "{kind}");
}

/// Whether an automatic message replays what its provider session did (`stranded`).
fn replays(fields: &Value) -> bool {
    fields["creationSource"] == "provider"
}

#[test]
fn an_automatic_run_starts_on_the_provider_the_thread_moved_to() {
    for (kind, fields) in automatic_messages() {
        if replays(&fields) {
            continue;
        }
        let seeded = coordinator(steers(), "completed", "completed");
        seeded.queued_automatic(2, "claude-opus", &fields);
        ran_on_codex(&seeded);
        assert_eq!(starts(&seeded), Started::Yes, "{kind}");
        assert_moved(&seeded, "r2", "pt2", kind);
        // It started after the run that went ahead of it, once.
        assert_eq!(stored(&seeded, "runs", "r2")["ordinal"], 10, "{kind}");
        assert_eq!(starts(&seeded), Started::No, "{kind}");
    }
}

#[test]
fn a_wake_whose_provider_session_is_gone_is_cancelled_and_the_queue_goes_on() {
    let seeded = coordinator(steers(), "completed", "completed");
    let messages = automatic_messages();
    let (_, replaying) = messages.iter().find(|(_, fields)| replays(fields)).unwrap();
    let (_, prompt) = messages
        .iter()
        .find(|(_, fields)| fields["scheduledTaskId"].is_string())
        .unwrap();
    seeded.queued_automatic(2, "claude-opus", replaying);
    seeded.queued_automatic(3, "claude-opus", prompt);
    ran_on_codex(&seeded);
    assert_eq!(starts(&seeded), Started::Yes);
    let cancelled = stored(&seeded, "runs", "r2");
    assert_eq!(cancelled["status"], "cancelled");
    assert!(cancelled["completedAt"].is_string());
    assert_eq!(stored(&seeded, "run_attempts", "a2")["status"], "cancelled");
    assert_eq!(stored(&seeded, "nodes", "n2")["status"], "cancelled");
    assert_moved(&seeded, "r3", "pt2", "the prompt behind the wake");
}

#[test]
fn a_message_with_a_model_of_the_provider_the_thread_left_starts_on_the_threads() {
    let seeded = coordinator(steers(), "completed", "completed");
    // No `followsThreadSelection`: a declined steer keeps the model it was sent for.
    seeded.queued(2, None, false);
    ran_on_codex(&seeded);
    assert_eq!(starts(&seeded), Started::Yes);
    assert_moved(&seeded, "r2", "pt2", "a message on Claude");
}

#[test]
fn a_fresh_run_starts_on_a_provider_thread_of_its_own_on_the_new_provider() {
    let seeded = coordinator(steers(), "completed", "completed");
    seeded.queued_automatic(
        2,
        "claude-opus",
        &json!({ "scheduledTaskId": "task", "followsThreadSelection": true }),
    );
    let reserved = json!({
        "id": "reserved", "driver": "claudeAgent", "providerInstanceId": "claude",
        "providerSessionId": null, "appThreadId": COORDINATOR, "ownerNodeId": null,
        "nativeThreadRef": null, "nativeConversationHeadRef": null, "status": "not_loaded",
        "firstRunOrdinal": null, "lastRunOrdinal": null, "handoffIds": [], "forkedFrom": null,
        "createdAt": LATER, "updatedAt": LATER,
    });
    seeded
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO orchestration_v2_projection_provider_threads \
                 (provider_thread_id, thread_id, provider, status, updated_at, payload_json, \
                  provider_instance_id) \
                 VALUES ('reserved', ?1, 'claudeAgent', 'not_loaded', ?2, ?3, 'claude')",
                rusqlite::params![COORDINATOR, LATER, reserved.to_string()],
            )?;
            tx.execute(
                "UPDATE orchestration_v2_projection_runs SET provider_thread_id = 'reserved', \
                 payload_json = json_set(payload_json, '$.providerThreadId', 'reserved', \
                 '$.freshContext', json('true')) WHERE run_id = 'r2'",
                [],
            )
        })
        .unwrap();
    ran_on_codex(&seeded);
    assert_eq!(starts(&seeded), Started::Yes);
    let provider_thread = ids::provider_thread("codex", "pending:r2:fresh");
    assert_moved(&seeded, "r2", &provider_thread, "a fresh run");
    let opened = stored(&seeded, "provider_threads", &provider_thread);
    assert_eq!(opened["providerInstanceId"], "codex");
    assert_eq!(opened["driver"], "codex");
    assert_eq!(opened["firstRunOrdinal"], 10);
    assert!(opened["nativeThreadRef"].is_null());
}

#[test]
fn a_run_waits_for_the_message_that_takes_the_conversation_to_a_new_provider() {
    let seeded = coordinator(steers(), "completed", "completed");
    let [(_, watch), ..] = automatic_messages();
    seeded.queued_automatic(2, "claude-opus", &watch);
    // Only the pick changed: no message has reached Codex, so the conversation is still Claude's.
    pick_codex(&seeded);
    assert_eq!(starts(&seeded), Started::No);
    assert_eq!(stored(&seeded, "runs", "r2")["status"], "queued");
}
