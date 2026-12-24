//! When a change of model or runtime mode waits for the background work it would end (#809),
//! Stop with an automatic message in the queue (#958), and what a settle ends or waits for (#1275).

use std::collections::HashSet;

use serde_json::json;

use super::*;
use crate::turns::intake::tests::{
    COORDINATOR, Thread as Seeded, automatic_messages, coordinator, steers,
};
use crate::turns::selection::{Plan as Selection, Transition};

const AT: &str = "2026-12-10T16:00:00.000Z";

/// The thread idle after its run, with its live session `s` bound.
fn idle() -> Seeded {
    let seeded = coordinator(steers(), "completed", "completed");
    run(
        &seeded,
        "INSERT INTO orchestration_v2_projection_provider_session_bindings \
         VALUES ('s', 'coordinator')",
    );
    seeded
}

fn run(seeded: &Seeded, sql: &str) {
    seeded.db.write(|tx| tx.execute_batch(sql)).unwrap();
}

/// A turn item of the thread's, running on `provider_thread`.
fn running(seeded: &Seeded, kind: &str, origin: &str, provider_thread: &str) {
    let item = json!({
        "id": "work", "threadId": COORDINATOR, "type": kind, "status": "running", "origin": origin,
    });
    seeded
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, thread_id, \
                 provider_thread_id, type, status, ordinal, updated_at, payload_json) \
                 VALUES ('work', ?1, ?2, ?3, 'running', 2, ?4, ?5)",
                rusqlite::params![COORDINATOR, provider_thread, kind, AT, item.to_string()],
            )
        })
        .unwrap();
}

fn decided(seeded: &Seeded, kind: Kind) -> Decided {
    let command = Command {
        command_id: "c".into(),
        thread_id: COORDINATOR.into(),
        kind,
    };
    seeded.db.read(|tx| decide(tx, &command, 0)).unwrap()
}

fn change_mode(seeded: &Seeded) -> Decided {
    decided(
        seeded,
        Kind::RuntimeModeSet {
            runtime_mode: "approval-required".into(),
        },
    )
}

fn change_model(seeded: &Seeded, transition: Transition, release: &[&str]) -> Decided {
    decided(
        seeded,
        Kind::ModelSelectionSet {
            model_selection: json!({ "instanceId": "claude", "model": "claude-sonnet" }),
            plan: Some(Selection {
                transition,
                has_current: true,
                instance_changed: false,
                missing_adapter: None,
                release: release.iter().map(|id| (*id).to_owned()).collect(),
                applies_in_session: Vec::new(),
            }),
            expected_selection: None,
        },
    )
}

fn refused(decided: Decided) -> String {
    match decided {
        Err(Refusal::Dispatch(why)) => why,
        other => panic!("not a dispatch refusal: {other:?}"),
    }
}

#[test]
fn a_change_that_would_end_background_work_says_so() {
    let seeded = idle();
    running(&seeded, "command_execution", "", "pt");
    assert_eq!(refused(change_mode(&seeded)), BACKGROUND_WORK_REFUSAL);
    assert_eq!(
        refused(change_model(&seeded, Transition::RestartAndResume, &["s"])),
        BACKGROUND_WORK_REFUSAL
    );
    // A model the session switches to in place ends nothing.
    assert!(change_model(&seeded, Transition::SwitchModelInSession, &[]).is_ok());
}

#[test]
fn a_change_is_taken_once_the_work_ends() {
    let seeded = idle();
    run(
        &seeded,
        "UPDATE orchestration_v2_projection_provider_threads SET payload_json = \
         json_set(payload_json, '$.pendingBackgroundTasks', json('[{\"taskId\":\"build\"}]'))",
    );
    assert_eq!(refused(change_mode(&seeded)), BACKGROUND_WORK_REFUSAL);
    run(
        &seeded,
        "UPDATE orchestration_v2_projection_provider_threads SET payload_json = \
         json_set(payload_json, '$.pendingBackgroundTasks', json('[]'))",
    );
    assert!(change_mode(&seeded).is_ok());
}

#[test]
fn work_the_change_leaves_running_does_not_hold_it() {
    // A delegated task runs in its own thread.
    let seeded = idle();
    running(&seeded, "subagent", "app_owned", "pt");
    assert!(change_mode(&seeded).is_ok());
    // A subagent of the provider's own ends with its session.
    let seeded = idle();
    running(&seeded, "subagent", "provider_native", "pt");
    assert_eq!(refused(change_mode(&seeded)), BACKGROUND_WORK_REFUSAL);
    // So does work on a provider thread no record names, as far as anything can tell.
    let seeded = idle();
    running(&seeded, "command_execution", "", "unknown");
    assert_eq!(refused(change_mode(&seeded)), BACKGROUND_WORK_REFUSAL);
    // Another session keeps what it runs.
    let seeded = idle();
    run(
        &seeded,
        "INSERT INTO orchestration_v2_projection_provider_threads \
         (provider_thread_id, thread_id, provider, provider_session_id, status, updated_at, \
          payload_json) \
         VALUES ('left', 'coordinator', 'codex', 'other', 'idle', '', '{}')",
    );
    running(&seeded, "command_execution", "", "left");
    assert!(change_mode(&seeded).is_ok());
}

#[test]
fn a_model_the_provider_refuses_gives_its_reason() {
    let seeded = idle();
    let reason = "The target provider instance is unavailable.";
    assert_eq!(
        refused(change_model(
            &seeded,
            Transition::Reject(reason.into()),
            &[]
        )),
        reason
    );
}

#[test]
fn stop_holds_a_queued_automatic_message() {
    for status in ["running", "completed"] {
        for (kind, fields) in automatic_messages() {
            let seeded = coordinator(steers(), status, status);
            seeded.queued_automatic(2, "claude-opus", &fields);
            let command = Command {
                command_id: "stop".into(),
                thread_id: COORDINATOR.into(),
                kind: Kind::Stop {
                    reason: None,
                    stop_delegated: true,
                    cancels: None,
                },
            };
            let plan = seeded
                .db
                .read(|tx| {
                    crate::threads::control::stop(tx, &command, None, true, &HashSet::new(), 0)
                })
                .unwrap()
                .unwrap_or_else(|why| panic!("{kind} with a {status} run: {why:?}"));
            assert!(
                plan.events.iter().any(|event| {
                    event.kind == "run.updated"
                        && event.payload["id"] == "r2"
                        && event.payload["status"] == "queued"
                        && event.payload["queueHeld"] == true
                }),
                "{kind} with a {status} run was not held"
            );
        }
    }
}

fn settle(seeded: &Seeded) -> Decided {
    decided(
        seeded,
        Kind::Settle {
            expected_latest_run_id: None,
            settled_at: None,
        },
    )
}

/// The run's question to the user, answered as a message or by the live session.
fn asks(seeded: &Seeded, capability: &str) {
    let request = json!({
        "id": "question", "nodeId": "asking", "providerTurnId": null, "nativeRequestRef": null,
        "kind": "user_input", "status": "pending", "responseCapability": { "type": capability },
        "createdAt": AT, "resolvedAt": null,
    });
    let node = json!({
        "id": "asking", "threadId": COORDINATOR, "runId": "r1", "rootNodeId": "n1",
        "kind": "user_input_request", "status": "waiting", "startedAt": AT, "completedAt": null,
    });
    let item = json!({
        "id": "asked", "threadId": COORDINATOR, "runId": "r1", "nodeId": "asking",
        "providerThreadId": "pt", "type": "user_input_request", "status": "waiting",
        "ordinal": 3, "requestId": "question", "questions": [], "updatedAt": AT,
    });
    seeded
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO orchestration_v2_projection_runtime_requests \
                 (runtime_request_id, thread_id, node_id, kind, status, created_at, payload_json) \
                 VALUES ('question', ?1, 'asking', 'user_input', 'pending', ?2, ?3)",
                rusqlite::params![COORDINATOR, AT, request.to_string()],
            )?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_nodes (node_id, thread_id, run_id, \
                 root_node_id, kind, status, provider_thread_id, payload_json) \
                 VALUES ('asking', ?1, 'r1', 'n1', 'user_input_request', 'waiting', 'pt', ?2)",
                rusqlite::params![COORDINATOR, node.to_string()],
            )?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, thread_id, \
                 run_id, node_id, provider_thread_id, type, status, ordinal, updated_at, \
                 payload_json) \
                 VALUES ('asked', ?1, 'r1', 'asking', 'pt', 'user_input_request', 'waiting', 3, \
                         ?2, ?3)",
                rusqlite::params![COORDINATOR, AT, item.to_string()],
            )
        })
        .unwrap();
}

/// The status the plan leaves `id` in.
fn left<'a>(plan: &'a Plan, id: &str) -> Option<&'a str> {
    plan.events
        .iter()
        .rfind(|event| event.payload.get("id") == Some(&json!(id)))
        .and_then(|event| event.payload["status"].as_str())
}

#[test]
fn a_settle_cancels_the_automatic_messages_left_in_the_queue() {
    for held in [false, true] {
        for (kind, fields) in automatic_messages() {
            let seeded = idle();
            seeded.queued_automatic(2, "claude-opus", &fields);
            if held {
                // The hold a usage limit left.
                run(
                    &seeded,
                    "UPDATE orchestration_v2_projection_runs SET payload_json = \
                     json_set(payload_json, '$.queueHeld', json('true')) WHERE run_id = 'r2'",
                );
            }
            let plan = settle(&seeded).unwrap_or_else(|why| panic!("{kind}: {why:?}"));
            for id in ["r2", "a2", "n2"] {
                assert_eq!(left(&plan, id), Some("cancelled"), "{kind}: {id}");
            }
            // The thread settles once nothing of it waits, then its session is released.
            let settled = plan
                .events
                .iter()
                .position(|event| event.kind == "thread.settled")
                .unwrap();
            assert!(
                plan.events[settled + 1..]
                    .iter()
                    .all(|event| event.kind == "provider-session.detached"),
                "{kind}: {:?}",
                plan.events
            );
            assert_eq!(plan.events[settled].payload["settledOverride"], "settled");
        }
    }
}

#[test]
fn a_settle_still_waits_for_the_users_messages_and_a_live_question() {
    let [(_, wake), ..] = automatic_messages();
    let seeded = idle();
    seeded.queued_automatic(2, "claude-opus", &wake);
    seeded.queued(3, None, false);
    assert!(refused(settle(&seeded)).contains("has a queued message"));

    let seeded = idle();
    seeded.queued_automatic(2, "claude-opus", &wake);
    asks(&seeded, "live");
    assert!(refused(settle(&seeded)).contains("is waiting on an approval or question"));

    let seeded = coordinator(steers(), "running", "running");
    seeded.queued_automatic(2, "claude-opus", &wake);
    assert!(refused(settle(&seeded)).contains("is still running"));
}

#[test]
fn a_settle_cancels_a_question_answered_as_a_message() {
    let seeded = idle();
    asks(&seeded, "message");
    let plan = settle(&seeded).unwrap();
    let kinds: Vec<&str> = plan.events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds[..4],
        [
            "runtime-request.updated",
            "node.updated",
            "turn-item.updated",
            "thread.settled"
        ]
    );
    assert_eq!(left(&plan, "question"), Some("resolved"));
    assert_eq!(plan.events[0].payload["decision"], "cancel");
    assert_eq!(left(&plan, "asking"), Some("cancelled"));
    assert_eq!(left(&plan, "asked"), Some("cancelled"));
    // No session waits for this answer.
    assert!(
        plan.effects
            .iter()
            .all(|effect| effect.request["type"] != "runtime-request.respond")
    );
}

#[test]
fn a_quiet_thread_settles_on_its_own_past_an_automatic_message() {
    let [(_, wake), ..] = automatic_messages();
    let seeded = idle();
    seeded.queued_automatic(2, "claude-opus", &wake);
    run(
        &seeded,
        "UPDATE orchestration_v2_projection_runs SET completed_at = '2026-12-10T16:00:00.000Z', \
         payload_json = json_set(payload_json, '$.completedAt', '2026-12-10T16:00:00.000Z') \
         WHERE run_id = 'r1'",
    );
    let at = |time: &str| super::super::thread::parse_millis(time).unwrap();
    let sweep = |now: &str| {
        let command = Command {
            command_id: "sweep".into(),
            thread_id: COORDINATOR.into(),
            kind: Kind::AutoSettle {
                snapshot_at: AT.into(),
                settled_at: None,
            },
        };
        seeded
            .db
            .read(|tx| {
                super::super::settlement::decide_auto_settle(tx, &command, AT, None, at(now))
            })
            .unwrap()
    };
    // Right after its run, the message may still start.
    assert!(refused(sweep("2026-12-10T16:00:01.000Z")).contains("may still start"));
    let plan = sweep("2026-12-13T16:00:00.000Z").unwrap();
    assert_eq!(left(&plan, "r2"), Some("cancelled"));
}
