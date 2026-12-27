//! Invariants for `turns::control`: an effect reaches only the turn its request recorded, on the
//! session that still holds its provider thread, a steer lands only on a turn that has not
//! completed and tells its message as stored, an answer goes only to the live session that asked
//! once the request is resolved, an interrupt asks for no more than its request did, and a
//! stopped turn has settled only when neither it nor its attempt runs.

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::turns::control::{
    Asked, INVALID_TARGET, Reference, STEER_MESSAGE_MISSING, SteerFailed, Target, already_stopped,
    answer_input, answerable, interrupt_input, steer_failure, steer_input, steer_message,
    steerable,
};
use crate::turns::start::with_sender_note;

const STATUSES: &[&str] = &["running", "completed", "failed", "interrupted"];

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn target(draw: &mut Draw) -> Target {
    Target {
        provider_thread: map(json!({
            "id": "pt1",
            "providerSessionId": draw.pick(&[json!("s1"), json!("s1"), json!("s2"), Value::Null]).clone(),
        })),
        turn: map(json!({
            "id": "turn1",
            "providerThreadId": *draw.pick(&["pt1", "pt1", "pt2"]),
            "status": *draw.pick(STATUSES),
        })),
        attempt_status: (*draw.pick(&[None, Some("running"), Some("completed")]))
            .map(str::to_owned),
    }
}

fn other(message: &str) -> SteerFailed {
    SteerFailed::Other(message.to_owned())
}

#[test]
fn invariant_a_request_names_its_turn_and_leaves_what_it_lacks_empty() {
    let mut draw = Draw::new(0xC0A7_0001);
    for _ in 0..CASES {
        let mut request = Map::new();
        let mut expected = Vec::new();
        for (key, id) in [
            ("providerSessionId", "s1"),
            ("providerThreadId", "pt1"),
            ("providerTurnId", "turn1"),
        ] {
            let kept = draw.below(4) > 0;
            if kept {
                request.insert(key.into(), json!(id));
            }
            expected.push(if kept { id } else { "" });
        }
        let reference = Reference::of(&Value::Object(request));
        assert_eq!(
            [
                &*reference.session_id,
                &*reference.provider_thread_id,
                &*reference.provider_turn_id,
            ],
            *expected
        );
    }
}

#[test]
fn invariant_a_steer_reaches_only_the_recorded_turn_before_it_completes() {
    let mut draw = Draw::new(0xC0A7_0002);
    assert_eq!(steerable(None, "s1"), Err(other(INVALID_TARGET)));
    for _ in 0..CASES {
        let target = target(&mut draw);
        let held = target.provider_thread["providerSessionId"] == "s1"
            && target.turn["providerThreadId"] == "pt1";
        assert_eq!(target.held_by("s1"), held, "{target:?}");
        // A turn that moved away is refused as such, even when it completed.
        let expected = if !held {
            Err(other(INVALID_TARGET))
        } else if target.turn["status"] == "completed" {
            Err(SteerFailed::TurnCompleted)
        } else {
            Ok(target.clone())
        };
        assert_eq!(steerable(Some(target.clone()), "s1"), expected);

        // The provider's own error is told unless the turn completed meanwhile.
        let failure = steer_failure(Some(&target), "socket closed".to_owned());
        if target.turn["status"] == "completed" {
            assert_eq!(failure, SteerFailed::TurnCompleted);
        } else {
            assert_eq!(failure, other("socket closed"));
        }
    }
    assert_eq!(steer_failure(None, "gone".to_owned()), other("gone"));
}

#[test]
fn invariant_a_stopped_turn_has_settled_only_when_neither_it_nor_its_attempt_runs() {
    let mut draw = Draw::new(0xC0A7_0003);
    for _ in 0..CASES {
        let target = target(&mut draw);
        assert_eq!(target.running(), target.turn["status"] == "running");
        assert_eq!(target.completed(), target.turn["status"] == "completed");
        assert_eq!(
            target.settled(),
            target.turn["status"] != "running"
                && target.attempt_status.as_deref() != Some("running"),
            "{target:?}"
        );
    }
}

#[test]
fn invariant_a_steer_sends_its_stored_message_to_the_run_it_was_sent_to() {
    let mut draw = Draw::new(0xC0A7_0004);
    assert_eq!(steer_message(None), Err(other(STEER_MESSAGE_MISSING)));
    for _ in 0..CASES {
        let mut stored = map(json!({ "id": "m1", "text": "stored" }));
        for (key, values) in [
            ("runId", vec![json!("r1"), json!("r1"), Value::Null]),
            ("attachments", vec![json!([]), json!([{ "id": "a1" }])]),
            ("createdBy", vec![json!("user"), json!("agent")]),
            ("creationSource", vec![json!("web"), json!("mcp")]),
            ("scheduledTaskId", vec![json!("task1"), Value::Null]),
            ("senderThreadId", vec![json!("t9"), Value::Null]),
        ] {
            if draw.below(4) > 0 {
                stored.insert(key.into(), draw.pick(&values).clone());
            }
        }
        let has_run = stored.get("runId") == Some(&json!("r1"));
        let message = match steer_message(Some(stored.clone())) {
            Ok(message) => {
                assert!(has_run);
                assert_eq!(message, stored);
                message
            }
            Err(error) => {
                assert!(!has_run);
                assert_eq!(error, other(STEER_MESSAGE_MISSING));
                continue;
            }
        };
        let mut request = json!({ "messageId": "m1", "providerTurnId": "turn1" });
        let selection = (draw.below(2) == 0).then(|| json!({ "model": "gpt-5.5" }));
        if let Some(selection) = &selection {
            request["modelSelection"] = selection.clone();
        }
        let target = target(&mut draw);
        let input = steer_input("t1", &request, &target, &message, "for the provider");
        assert_eq!(input["threadId"], "t1");
        assert_eq!(input["runId"], "r1");
        assert_eq!(
            input["providerThread"],
            json!(target.provider_thread),
            "the provider thread as it was read"
        );
        assert_eq!(input["providerTurnId"], "turn1");
        assert_eq!(input.get("modelSelection"), selection.as_ref());
        let sent = &input["message"];
        assert_eq!(sent["messageId"], "m1");
        assert_eq!(sent["text"], with_sender_note(&stored, "for the provider"));
        assert_eq!(
            sent["attachments"],
            stored.get("attachments").cloned().unwrap_or(json!([]))
        );
        for key in ["createdBy", "creationSource"] {
            assert_eq!(
                sent.get(key),
                Some(stored.get(key).unwrap_or(&Value::Null)),
                "{key} is always sent"
            );
        }
        for key in ["scheduledTaskId", "senderThreadId"] {
            assert_eq!(
                sent.get(key),
                stored.get(key).filter(|id| id.is_string()),
                "{key} is sent only when the message has one"
            );
        }
    }
}

#[test]
fn invariant_an_answer_goes_only_to_the_live_session_that_asked_once_resolved() {
    let mut draw = Draw::new(0xC0A7_0005);
    let refused = "Runtime request q1 on thread t1 is not ready for response execution.".to_owned();
    assert_eq!(
        answerable(None, "s1", "q1", "t1"),
        Err(refused.clone()),
        "a request nothing stored"
    );
    for _ in 0..CASES {
        let asked = Asked {
            status: (*draw.pick(&["resolved", "resolved", "pending", "expired"])).to_owned(),
            capability: (*draw.pick(&[Some("live"), Some("live"), Some("message"), None]))
                .map(str::to_owned),
            session_id: (*draw.pick(&[Some("s1"), Some("s1"), Some("s2"), None]))
                .map(str::to_owned),
        };
        let expected = if asked.status == "resolved"
            && asked.capability.as_deref() == Some("live")
            && asked.session_id.as_deref() == Some("s1")
        {
            Ok(())
        } else {
            Err(refused.clone())
        };
        assert_eq!(answerable(Some(&asked), "s1", "q1", "t1"), expected);

        // The answer is what the request carries, and nothing else of it.
        let mut request = json!({ "providerSessionId": "s1" });
        let mut sent = json!({ "requestId": "q1" });
        for (key, value) in [
            ("decision", json!("accept")),
            ("answers", json!({ "color": "blue" })),
        ] {
            if draw.below(2) == 0 {
                request[key] = value.clone();
                sent[key] = value;
            }
        }
        assert_eq!(answer_input("q1", &request), sent);
    }
}

#[test]
fn invariant_an_interrupt_asks_for_a_restart_or_an_active_turn_only_when_told_to() {
    let mut draw = Draw::new(0xC0A7_0006);
    for _ in 0..CASES {
        let target = target(&mut draw);
        let (restart, scoped) = (draw.below(2) == 0, draw.below(2) == 0);
        let input = interrupt_input(&target.provider_thread, "turn1", restart, scoped);
        assert_eq!(input["providerThread"], json!(target.provider_thread));
        assert_eq!(input["providerTurnId"], "turn1");
        assert_eq!(
            input.get("requestRuntimeRestart"),
            restart.then_some(&json!(true))
        );
        assert_eq!(
            input.get("requireActiveTurn"),
            scoped.then_some(&json!(true))
        );
    }
}

#[test]
fn invariant_only_an_interrupt_of_a_turn_that_already_stopped_counts_as_done() {
    let mut draw = Draw::new(0xC0A7_0007);
    let stopped = [
        "is not active",
        "Hard teardown is already in progress",
        "treating as already interrupted",
        "Treating as already stopped",
    ];
    for _ in 0..CASES {
        let phrase = *draw.pick(&stopped);
        let phrase = match draw.below(3) {
            0 => phrase.to_uppercase(),
            1 => phrase.to_lowercase(),
            _ => phrase.to_owned(),
        };
        let (before, after) = (
            *draw.pick(&["", "Turn turn1 ", "Codex: "]),
            *draw.pick(&["", ".", " (code -32000)"]),
        );
        assert!(already_stopped(&format!("{before}{phrase}{after}")));
        // Losing any part of the phrase makes it another failure, which is retried.
        let cut: String = phrase.chars().skip(1 + draw.below(5)).collect();
        assert!(!already_stopped(&format!("{before}{cut}{after}")), "{cut}");
    }
    for error in ["", "socket closed", "The turn is active", "teardown failed"] {
        assert!(!already_stopped(error), "{error}");
    }
}
