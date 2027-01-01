//! Invariants for `turns::sessions`: an idle session stays for the time the server set, else for
//! as long as its driver's resume allows, a released session is recorded stopped with nothing of
//! its startup left, an unanswered request expires with only its stored node and item
//! cancelled, a released process's task list is cleared and only the open tool calls it started
//! are interrupted, and a model change reaches only the turn it was queued for.

use std::cell::Cell;
use std::time::Duration;

use jiff::Timestamp;
use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::turns::sessions::{
    IDLE_TIMEOUT, NO_NATIVE_RESUME_IDLE_TIMEOUT, cleared_tasks, expired, idle_timeout,
    interrupted_tool_call, released, started_before, supports_native_resume, targets_running_turn,
};

type Record = Map<String, Value>;

const NOW: &str = "2026-12-19T09:00:00.000Z";
const OPEN: &[&str] = &["pending", "running", "waiting"];
const STATUSES: &[&str] = &["pending", "running", "waiting", "completed", "interrupted"];

fn record(value: Value) -> Record {
    value.as_object().cloned().unwrap_or_default()
}

#[test]
fn invariant_an_idle_session_stays_as_set_else_as_long_as_its_resume_allows() {
    let mut draw = Draw::new(0x5E55_0001);
    for _ in 0..CASES {
        let set = (draw.below(2) == 0).then(|| Duration::from_micros(draw.below(5_000) as u64));
        let resumes = draw.below(2) == 0;
        // Only a report that says `true` resumes.
        let resume = if resumes {
            json!(true)
        } else {
            draw.pick(&[json!(false), Value::Null, json!("true")])
                .clone()
        };
        let reported =
            record(json!({ "capabilities": { "turns": { "supportsNativeResume": resume } } }));
        let asked = Cell::new(false);
        let timeout = idle_timeout(set, || {
            asked.set(true);
            supports_native_resume(&reported)
        });
        // The time the server set wins, and then the session's report is not read.
        assert_eq!(asked.get(), set.is_none());
        let expected = set.unwrap_or(if resumes {
            IDLE_TIMEOUT
        } else {
            NO_NATIVE_RESUME_IDLE_TIMEOUT
        });
        assert_eq!(timeout, expected.max(Duration::from_millis(1)));
        assert!(timeout >= Duration::from_millis(1));
    }
    assert!(IDLE_TIMEOUT < NO_NATIVE_RESUME_IDLE_TIMEOUT);
}

#[test]
fn invariant_a_released_session_is_stopped_with_nothing_of_its_startup_or_silence_left() {
    let mut draw = Draw::new(0x5E55_0002);
    for _ in 0..CASES {
        let mut opened = record(json!({ "id": "s", "status": "ready", "capabilities": {},
                                        "updatedAt": "2026-12-01T00:00:00.000Z" }));
        for (key, value) in [
            ("startupPhase", json!("ready")),
            ("startupPhaseThreadId", json!("t")),
            ("silentSince", json!("2026-12-01T00:00:00.000Z")),
            ("extensionStatuses", json!([{ "id": "x" }])),
            ("lastError", json!("old")),
        ] {
            if draw.below(2) == 0 {
                opened.insert(key.into(), value);
            }
        }
        let payload = released(opened.clone(), NOW);
        assert_eq!(payload["status"], "stopped");
        assert_eq!(payload["updatedAt"], NOW);
        assert_eq!(payload["lastError"], Value::Null);
        assert!(!payload.contains_key("startupPhase"));
        assert!(!payload.contains_key("startupPhaseThreadId"));
        assert!(!payload.contains_key("silentSince"));
        // Extension statuses empty only where the session reported them.
        assert_eq!(
            payload.get("extensionStatuses"),
            opened.get("extensionStatuses").map(|_| json!([])).as_ref()
        );
        assert_eq!(payload["id"], "s");
        assert_eq!(payload["capabilities"], json!({}));
    }
}

#[test]
fn invariant_an_unanswered_request_expires_with_only_its_stored_node_and_item_cancelled() {
    let mut draw = Draw::new(0x5E55_0003);
    for _ in 0..CASES {
        let request = record(json!({ "id": "q1", "nodeId": "n1", "status": "pending",
                                     "responseCapability": { "type": "live" } }));
        let node = (draw.below(2) == 0).then(|| record(json!({ "id": "n1", "runId": "r1" })));
        let item = (draw.below(2) == 0)
            .then(|| record(json!({ "id": "i1", "runId": "r1", "nodeId": "n1" })));
        let events = expired("t1", "codex", request, node.clone(), item.clone(), NOW);
        let kinds: Vec<&str> = events.iter().map(|event| event.kind).collect();
        let mut expected = vec!["runtime-request.updated"];
        expected.extend(node.iter().map(|_| "node.updated"));
        expected.extend(item.iter().map(|_| "turn-item.updated"));
        assert_eq!(kinds, expected);
        let request = &events[0].payload;
        assert_eq!(request["status"], "expired");
        assert_eq!(request["responseCapability"]["type"], "not_resumable");
        assert_eq!(request["resolvedAt"], NOW);
        assert_eq!(events[0].node_id.as_deref(), Some("n1"));
        assert_eq!(events[0].run_id, None);
        for event in &events {
            assert_eq!(event.thread_id, "t1");
            assert_eq!(event.driver.as_deref(), Some("codex"));
            assert_eq!(event.occurred_at, NOW);
        }
        for event in &events[1..] {
            assert_eq!(event.payload["status"], "cancelled");
            assert_eq!(event.payload["completedAt"], NOW);
            assert_eq!(event.run_id.as_deref(), Some("r1"));
            assert_eq!(event.node_id.as_deref(), Some("n1"));
        }
    }
}

#[test]
fn invariant_a_released_process_clears_only_a_task_list_it_left() {
    let mut draw = Draw::new(0x5E55_0004);
    for _ in 0..CASES {
        let tasks = draw
            .pick(&[None, Some(json!([])), Some(json!(["a"])), Some(json!(3))])
            .clone();
        let mut thread = record(json!({ "id": "p1", "driver": "claudeAgent",
                                        "providerInstanceId": "claude" }));
        if let Some(tasks) = &tasks {
            thread.insert("pendingBackgroundTasks".into(), tasks.clone());
        }
        let cleared = cleared_tasks("t1", &thread, NOW);
        let listed = tasks.as_ref().is_some_and(|tasks| tasks == &json!(["a"]));
        assert_eq!(cleared.is_some(), listed, "{tasks:?}");
        if let Some(cleared) = cleared {
            assert_eq!(cleared.payload["pendingBackgroundTasks"], json!([]));
            assert_eq!(cleared.payload["updatedAt"], NOW);
            assert_eq!(cleared.payload["id"], "p1");
            assert_eq!(cleared.driver.as_deref(), Some("claudeAgent"));
            assert_eq!(cleared.provider_instance_id.as_deref(), Some("claude"));
        }
    }
}

#[test]
fn invariant_only_the_open_tool_calls_a_released_process_started_are_interrupted() {
    let mut draw = Draw::new(0x5E55_0005);
    let release: Timestamp = "2026-12-02T00:00:00.000Z".parse().unwrap();
    for _ in 0..CASES {
        let started = draw
            .pick(&[
                Some(json!("2026-12-01T00:00:00.000Z")),
                Some(json!("2026-12-02T00:00:00.000Z")),
                Some(json!("2026-12-03T00:00:00.000Z")),
                Some(json!("not a time")),
                Some(Value::Null),
                None,
            ])
            .clone();
        let updated = *draw.pick(&["2026-12-01T00:00:00.000Z", "2026-12-03T00:00:00.000Z"]);
        let mut item = record(json!({ "id": "i1", "runId": "r1", "nodeId": "n1",
                                      "status": "running", "updatedAt": updated }));
        if let Some(started) = &started {
            item.insert("startedAt".into(), started.clone());
        }
        let released = (draw.below(4) != 0).then_some(release);
        // An item's start, or else its last update, counts; an unreadable time counts as before.
        let at = started
            .as_ref()
            .filter(|at| !at.is_null())
            .unwrap_or(&json!(updated))
            .as_str()
            .and_then(|at| at.parse::<Timestamp>().ok());
        let expected = match (at, released) {
            (Some(at), Some(released)) => at <= released,
            _ => true,
        };
        assert_eq!(started_before(&item, released), expected, "{item:?}");

        let node_status = *draw.pick(STATUSES);
        let node = (draw.below(2) == 0)
            .then(|| record(json!({ "id": "n1", "runId": "r1", "status": node_status })));
        let events = interrupted_tool_call("t1", Some("codex"), item.clone(), node.clone(), NOW);
        let node_ends = node.is_some() && OPEN.contains(&node_status);
        assert_eq!(events.len(), 1 + usize::from(node_ends));
        assert_eq!(events.last().unwrap().kind, "turn-item.updated");
        for event in &events {
            assert_eq!(event.payload["status"], "interrupted");
            assert_eq!(event.payload["completedAt"], NOW);
            assert_eq!(event.driver.as_deref(), Some("codex"));
            assert_eq!(event.run_id.as_deref(), Some("r1"));
            assert_eq!(event.node_id.as_deref(), Some("n1"));
        }
    }
}

#[test]
fn invariant_a_model_change_reaches_only_the_turn_it_was_queued_for() {
    let mut draw = Draw::new(0x5E55_0006);
    for _ in 0..CASES {
        let session = *draw.pick(&["s1", "s2"]);
        let thread = *draw.pick(&["p1", "p2"]);
        let request = json!({
            "providerSessionId": draw.pick(&[json!("s1"), json!(null)]),
            "providerThreadId": draw.pick(&[json!("p1"), json!(1)]),
        });
        assert_eq!(
            targets_running_turn(&request, session, thread),
            session == "s1"
                && thread == "p1"
                && request["providerSessionId"] == "s1"
                && request["providerThreadId"] == "p1"
        );
    }
}
