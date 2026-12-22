//! When a change of model or runtime mode waits for the background work it would end (#809), and
//! Stop with an automatic message in the queue (#958).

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
