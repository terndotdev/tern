//! Invariants for `threads::respond`: only a pending request with a live session takes an answer,
//! a question's answers reach the provider as text or a list of choices, an answer resolves its
//! request and settles only its own thread's node, and a failed delivery leaves one error item on
//! the request's node.

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::plan::{Effect, Event, Plan, Refusal};
use crate::threads::respond::{
    DELIVERY_FAILED, Live, Respond, answer_message, answers, asked_in, declined, delivery_failure,
    live, respond, takes_message, with_message,
};

const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
const ID: &str = "t1";
/// 2026-12-02T08:00:00.000Z, after the thread was created.
const BASE: i64 = 1_796_198_400_000;
const STATUSES: &[&str] = &["pending", "resolved", "expired", "cancelled"];
const CAPABILITIES: &[&str] = &["live", "not_resumable", "message", "none"];
const KINDS: &[&str] = &["approval", "user_input"];
const DECISIONS: &[Option<&str>] = &[
    None,
    Some("accept"),
    Some("acceptForSession"),
    Some("decline"),
    Some("cancel"),
];

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

fn request(draw: &mut Draw) -> Map<String, Value> {
    let mut request = map(json!({
        "id": "req1",
        "threadId": ID,
        "nodeId": "n1",
        "kind": *draw.pick(KINDS),
        "status": *draw.pick(STATUSES),
    }));
    match *draw.pick(CAPABILITIES) {
        "none" => {}
        "live" => {
            request.insert(
                "responseCapability".into(),
                json!({ "type": "live", "providerSessionId": "s1" }),
            );
        }
        "not_resumable" => {
            request.insert(
                "responseCapability".into(),
                json!({ "type": "not_resumable", "reason": "The session ended." }),
            );
        }
        other => {
            request.insert("responseCapability".into(), json!({ "type": other }));
        }
    }
    request
}

/// A question's answers: text, a list of choices, `{ answers }`, or something else.
fn given(draw: &mut Draw) -> Option<Value> {
    if draw.below(5) == 0 {
        return None;
    }
    let mut answers = Map::new();
    for question in 0..draw.below(4) {
        let answer = match draw.below(6) {
            0 | 1 => json!("yes"),
            2 => json!(["a", "b"]),
            3 => json!({ "answers": ["c"] }),
            4 => json!([1, "x"]),
            _ => json!({ "answers": "d" }),
        };
        answers.insert(format!("q{question}"), answer);
    }
    Some(Value::Object(answers))
}

fn decodable(answer: &Value) -> bool {
    match answer {
        Value::String(_) => true,
        Value::Array(items) => items.iter().all(Value::is_string),
        Value::Object(wrapped) => wrapped
            .get("answers")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().all(Value::is_string)),
        _ => false,
    }
}

#[test]
fn invariant_only_a_pending_request_with_a_live_session_takes_an_answer() {
    let mut draw = Draw::new(0x8E59_0001);
    for _ in 0..CASES {
        let stored = request(&mut draw);
        let missing = draw.below(6) == 0;
        let request = (!missing).then_some(&stored);
        let decided = live("req1", request);
        let status = text(&stored, "status").unwrap_or_default();
        let capability = stored
            .get("responseCapability")
            .and_then(|capability| capability["type"].as_str());
        match decided {
            Ok(live) => {
                assert!(!missing && status == "pending" && capability == Some("live"));
                assert_eq!(live.session_id, "s1");
                assert_eq!(live.request, &stored);
            }
            Err(Refusal::Dispatch(cause)) if missing => {
                assert_eq!(cause, "Runtime request req1 was not found.");
            }
            Err(Refusal::Dispatch(cause)) if status != "pending" => {
                assert_eq!(cause, format!("Runtime request req1 is {status}."));
            }
            Err(Refusal::Dispatch(cause)) => {
                assert_eq!(capability, Some("not_resumable"));
                assert_eq!(cause, "The session ended.");
            }
            Err(Refusal::NotApplied(_)) => {
                assert!(!missing && status == "pending");
                assert!(!matches!(capability, Some("live" | "not_resumable")));
            }
            Err(other) => panic!("{other:?}"),
        }
    }
}

#[test]
fn invariant_a_questions_answers_reach_the_provider_as_text_or_choices() {
    let mut draw = Draw::new(0x8E59_0002);
    let session = map(json!({ "id": "s1", "driver": "codex", "providerInstanceId": "codex" }));
    for _ in 0..CASES {
        let mut stored = request(&mut draw);
        stored.insert("status".into(), json!("pending"));
        let live = Live {
            request: &stored,
            session_id: "s1",
        };
        let given = given(&mut draw);
        let found = draw.below(5) != 0;
        let decided = answers(&live, found.then_some(&session), given.as_ref());
        if !found {
            // The missing session refuses first, whatever the answers are.
            assert_eq!(
                decided,
                Err(Refusal::Dispatch(
                    "Provider session s1 was not found.".to_owned()
                ))
            );
            continue;
        }
        let question = text(&stored, "kind") == Some("user_input");
        let objects = given.as_ref().and_then(Value::as_object);
        match decided {
            Err(refusal) => {
                assert!(matches!(refusal, Refusal::NotApplied(_)));
                assert!(question);
                assert!(objects.is_some_and(|given| !given.values().all(decodable)));
            }
            Ok((found, decoded)) => {
                assert_eq!(found, &session);
                match (question, objects) {
                    (true, Some(given)) => {
                        let decoded = decoded.as_ref().and_then(Value::as_object).unwrap();
                        assert_eq!(
                            decoded.keys().collect::<Vec<_>>(),
                            given.keys().collect::<Vec<_>>()
                        );
                        for answer in decoded.values() {
                            assert!(
                                answer.is_string()
                                    || answer
                                        .as_array()
                                        .is_some_and(|items| items.iter().all(Value::is_string)),
                                "{answer:?}"
                            );
                        }
                    }
                    // An approval's answers, or none, are kept as given.
                    _ => assert_eq!(decoded, given),
                }
            }
        }
    }
}

#[test]
fn invariant_an_answer_resolves_its_request_and_settles_only_its_threads_node() {
    let mut draw = Draw::new(0x8E59_0003);
    let session = map(json!({ "id": "s1", "driver": "codex", "providerInstanceId": "codex" }));
    for _ in 0..CASES {
        let mut thread = Thread::decode(STORED).unwrap();
        let snoozed = draw.below(2) == 0;
        if snoozed {
            thread.set("snoozedUntil", json!(iso(BASE + 60_000)));
            thread.set("snoozedAt", json!(iso(BASE - 60_000)));
        }
        let kind = *draw.pick(KINDS);
        let request = map(json!({
            "id": "req1",
            "threadId": ID,
            "nodeId": "n1",
            "kind": kind,
            "status": "pending",
            "responseCapability": { "type": "live", "providerSessionId": "s1" },
        }));
        let own_node = draw.below(3) != 0;
        let node = (draw.below(4) != 0).then(|| {
            map(json!({
                "id": "n1",
                "threadId": if own_node { ID } else { "t2" },
                "runId": "r1",
                "status": "waiting",
            }))
        });
        let item = (draw.below(4) != 0).then(|| {
            map(json!({
                "id": "i1",
                "runId": "r1",
                "nodeId": "n1",
                "type": if kind == "user_input" { "user_input_request" } else { "approval_request" },
                "status": "waiting",
                "questions": [{ "id": "q0", "question": "Which?" }],
            }))
        });
        let decision = *draw.pick(DECISIONS);
        let answers = (kind == "user_input" && draw.below(2) == 0).then(|| json!({ "q0": "yes" }));
        let plan = respond(Respond {
            thread_id: ID,
            thread: &thread,
            command_id: "c1",
            request_id: "req1",
            request: &request,
            delivery: Some(("s1", &session)),
            decision,
            answers: answers.clone(),
            node: node.clone(),
            item: item.clone(),
            now: BASE,
        })
        .unwrap();
        let cancelled = matches!(decision, Some("decline" | "cancel"));
        let settled = if cancelled { "cancelled" } else { "completed" };
        let kinds: Vec<_> = plan.events.iter().map(|event| event.kind).collect();
        assert_eq!(kinds[0], "runtime-request.updated");
        let resolved = &plan.events[0].payload;
        assert_eq!(text(resolved, "status"), Some("resolved"));
        assert_eq!(
            resolved.get("decision"),
            decision.map(|it| json!(it)).as_ref()
        );
        assert_eq!(resolved.get("answers"), answers.as_ref());
        let settles_node = node.is_some() && own_node;
        assert_eq!(kinds.contains(&"node.updated"), settles_node);
        // The request's event names the run only through a node of its own thread.
        assert_eq!(
            plan.events[0].run_id.as_deref(),
            settles_node.then_some("r1")
        );
        for event in &plan.events {
            if matches!(event.kind, "node.updated" | "turn-item.updated") {
                assert_eq!(text(&event.payload, "status"), Some(settled));
            }
            if event.kind != "thread.unsnoozed" {
                assert_eq!(event.driver.as_deref(), Some("codex"));
                assert_eq!(event.provider_instance_id.as_deref(), Some("codex"));
            }
        }
        assert_eq!(kinds.contains(&"turn-item.updated"), item.is_some());
        if let Some(updated) = plan
            .events
            .iter()
            .find(|event| event.kind == "turn-item.updated")
        {
            assert_eq!(
                updated.payload.contains_key("questionAnswer"),
                kind == "user_input" && answers.is_some()
            );
        }
        // Only an answered question wakes a snoozed thread.
        assert_eq!(
            kinds.last() == Some(&"thread.unsnoozed"),
            kind == "user_input" && !cancelled && snoozed
        );
        assert_eq!(plan.effects.len(), 1);
        let effect = &plan.effects[0];
        assert_eq!(effect.id, "effect:c1:runtime-request.respond:req1");
        assert_eq!(effect.request["type"], "runtime-request.respond");
        assert_eq!(effect.request["providerSessionId"], "s1");
        assert_eq!(effect.request.get("answers"), answers.as_ref());
    }
}

#[test]
fn invariant_a_failed_delivery_leaves_one_error_item_on_the_requests_node() {
    let mut draw = Draw::new(0x8E59_0004);
    let thread = Thread::decode(STORED).unwrap();
    for _ in 0..CASES {
        let mut node = map(json!({ "id": format!("n{}", draw.below(9)), "threadId": ID }));
        for key in ["runId", "providerThreadId", "providerTurnId"] {
            if draw.below(2) == 0 {
                node.insert(key.into(), json!(format!("{key}-{}", draw.below(9))));
            }
        }
        let plan = delivery_failure(ID, &thread, "req1", &node, BASE);
        assert!(plan.effects.is_empty());
        assert_eq!(plan.events.len(), 1);
        let event = &plan.events[0];
        assert_eq!(event.kind, "turn-item.updated");
        assert_eq!(event.node_id.as_deref(), text(&node, "id"));
        assert_eq!(event.run_id.as_deref(), text(&node, "runId"));
        assert_eq!(event.provider_instance_id.as_deref(), Some("codex"));
        let item = &event.payload;
        assert_eq!(
            text(item, "id"),
            Some("turn-item:runtime-request-delivery-failure:req1")
        );
        assert_eq!(text(item, "status"), Some("failed"));
        assert_eq!(item["failure"]["message"], DELIVERY_FAILED);
        for key in ["runId", "providerThreadId", "providerTurnId"] {
            assert_eq!(item[key], node.get(key).cloned().unwrap_or(Value::Null));
        }
    }
}

#[test]
fn invariant_only_a_pending_question_takes_its_answer_as_a_message() {
    let mut draw = Draw::new(0x8E59_4901);
    for _ in 0..CASES {
        let request = request(&mut draw);
        let expected = text(&request, "kind") == Some("user_input")
            && text(&request, "status") == Some("pending")
            && request
                .get("responseCapability")
                .is_some_and(|capability| capability["type"] == "message");
        assert_eq!(takes_message(&request), expected, "{request:?}");
    }
    for decision in DECISIONS {
        assert_eq!(
            declined(*decision),
            matches!(decision, Some("decline" | "cancel"))
        );
    }
}

#[test]
fn invariant_an_answer_reaches_only_the_conversation_and_account_that_asked() {
    let mut draw = Draw::new(0x8E59_4902);
    for _ in 0..CASES {
        let mut thread = Thread::decode(STORED).expect("the stored thread decodes");
        thread.set(
            "activeProviderThreadId",
            draw.pick(&[Value::Null, json!("pt1"), json!("pt2")])
                .clone(),
        );
        let count = draw.below(4);
        let questions: Vec<Value> = (0..count)
            .map(
                |index| json!({ "id": format!("q{index}"), "question": format!("Which {index}?") }),
            )
            .collect();
        let mut item = map(json!({ "questions": questions }));
        if draw.below(4) > 0 {
            item.insert("providerThreadId".into(), json!("pt1"));
        }
        let item = (draw.below(6) > 0).then_some(item);
        let asked = asked_in(&thread, item.as_ref());
        let asker = item
            .as_ref()
            .and_then(|item| text(item, "providerThreadId"));
        match &asked {
            Ok(id) => {
                assert_eq!(Some(*id), asker);
                assert_eq!(Some(*id), thread.text("activeProviderThreadId"));
            }
            Err(Refusal::Dispatch(why)) if item.is_none() => {
                assert_eq!(why, "The original question could not be found.");
            }
            Err(Refusal::Dispatch(why)) => {
                assert!(asker.is_none() || asker != thread.text("activeProviderThreadId"));
                assert_eq!(
                    why,
                    "The question belongs to a different provider conversation."
                );
            }
            Err(other) => panic!("{other:?}"),
        }

        let source = match draw.below(4) {
            0 => None,
            1 => Some(map(json!({}))),
            2 => Some(map(json!({ "providerInstanceId": "claude" }))),
            _ => Some(map(json!({ "providerInstanceId": "codex" }))),
        };
        let mut answers = Map::new();
        let mut complete = count > 0;
        for index in 0..count {
            let (answer, said) = match draw.below(6) {
                0 => (json!("  "), false),
                1 => (json!(["a", 1]), false),
                2 => (json!(["a", "b"]), true),
                _ => (json!("yes"), true),
            };
            complete &= said;
            answers.insert(format!("q{index}"), answer);
        }
        if draw.below(5) == 0 {
            answers.insert("other".into(), json!("yes"));
            complete = false;
        }
        let answers = (draw.below(6) > 0).then(|| Value::Object(answers));
        let message = answer_message(
            &thread,
            "req1",
            item.as_ref(),
            source.as_ref(),
            answers.as_ref(),
        );
        let same_account = source
            .as_ref()
            .is_some_and(|source| text(source, "providerInstanceId") == Some("codex"));
        let answered = item.is_some() && answers.is_some() && complete;
        match message {
            Ok(message) => {
                assert!(same_account && answered, "{item:?} {answers:?}");
                let sent = text(&message, "text").unwrap_or_default();
                let mut expected = "Answers to your questions:".to_owned();
                for index in 0..count {
                    let answer = match &answers.as_ref().unwrap()[format!("q{index}")] {
                        Value::String(answer) => answer.clone(),
                        _ => "a, b".to_owned(),
                    };
                    expected.push_str(&format!("\n\nWhich {index}?\n{answer}"));
                }
                assert_eq!(sent, expected);
                let mut rest = message.clone();
                rest.remove("text");
                assert_eq!(
                    Value::Object(rest),
                    json!({
                        "messageId": "async-answer:req1",
                        "attachments": [],
                        "createdBy": "user",
                        "creationSource": "web",
                        "dispatchMode": { "type": "queue_after_active" },
                        "deliveryIntent": "auto",
                    })
                );
            }
            Err(Refusal::Dispatch(why)) if !same_account => {
                assert_eq!(why, "The question belongs to a different provider account.");
            }
            Err(Refusal::Dispatch(why)) => {
                assert!(!answered, "{item:?} {answers:?}");
                assert_eq!(why, "Provide an answer to each Codex question.");
            }
            Err(other) => panic!("{other:?}"),
        }
    }
}

#[test]
fn invariant_an_answer_settles_its_question_before_its_message_is_written() {
    let plan = |kinds: &[&'static str], effect: &str| Plan {
        events: kinds
            .iter()
            .map(|kind| Event {
                kind,
                thread_id: ID.into(),
                provider_instance_id: None,
                occurred_at: iso(BASE),
                payload: Map::new(),
                run_id: None,
                node_id: None,
                driver: None,
                thread: None,
                undefined: Vec::new(),
            })
            .collect(),
        effects: vec![Effect {
            id: effect.into(),
            request: Value::Null,
        }],
        ..Plan::default()
    };
    let read = |plan: &Plan| {
        (
            plan.events
                .iter()
                .map(|event| event.kind)
                .collect::<Vec<_>>(),
            plan.effects
                .iter()
                .map(|effect| effect.id.clone())
                .collect::<Vec<_>>(),
        )
    };
    let settled = || plan(&["runtime-request.updated", "node.updated"], "settled");
    let alone = with_message(settled(), None);
    assert_eq!(read(&alone), read(&settled()));
    let sent = with_message(
        settled(),
        Some(plan(&["message.updated", "run.created"], "message")),
    );
    assert_eq!(
        read(&sent),
        (
            vec![
                "runtime-request.updated",
                "node.updated",
                "message.updated",
                "run.created",
            ],
            vec!["message".to_owned()],
        )
    );
}
