//! Invariants for `turns::steer`: the run a steer goes into, what a restart and an active steer
//! write, what promoting a queued message checks, parks and moves, and which parked steers a run
//! delivers once its turn runs.

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::plan::{Event, Refusal};
use crate::turns::selection::selections_equal;
use crate::turns::steer::{
    Facts, Restarted, Sent, Steered, Turn, active, active_selection_event, move_first, park,
    parked_for, plans_transition, promotable, promoted_message, promoted_run, promoted_shape,
    queued_selection, restart, steered_run, steered_session, steered_target, waits_for_turn,
};

const BASE: i64 = 1_796_198_400_000;
const STATUSES: &[&str] = &[
    "queued",
    "preparing",
    "starting",
    "running",
    "waiting",
    "completed",
    "failed",
    "cancelled",
];
const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn selection(draw: &mut Draw) -> Value {
    let instance = draw.pick(&["codex", "claude"]);
    let model = draw.pick(&["gpt-5.5", "gpt-5.4", "opus"]);
    match draw.below(3) {
        0 => json!({ "instanceId": instance, "model": model }),
        1 => {
            json!({ "instanceId": instance, "model": model, "options": [{ "id": "effort", "value": "high" }] })
        }
        _ => Value::Null,
    }
}

fn runs(draw: &mut Draw) -> Vec<Map<String, Value>> {
    (0..draw.below(6))
        .map(|index| {
            let mut run = map(json!({
                "id": format!("r{index}"),
                "status": draw.pick(STATUSES),
                "ordinal": index as i64 + 1,
                "rootNodeId": format!("n{index}"),
                "activeAttemptId": format!("a{}", draw.below(3)),
                "providerInstanceId": "codex",
            }));
            if draw.below(2) == 0 {
                run.insert("queuePosition".into(), json!(draw.below(4) as i64));
            }
            if draw.below(2) == 0 {
                run.insert(
                    "steerWhenReadyRunId".into(),
                    json!(format!("r{}", draw.below(4))),
                );
            }
            run
        })
        .collect()
}

fn shape(events: &[Event]) -> Vec<(&str, Option<&str>, &Map<String, Value>)> {
    events
        .iter()
        .map(|event| (event.kind, event.run_id.as_deref(), &event.payload))
        .collect()
}

fn text<'a>(record: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

#[test]
fn invariant_a_steer_goes_into_the_run_it_names_or_the_active_one_on_the_selection_it_follows() {
    let mut draw = Draw::new(0x57EE_0001);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let named = draw.pick(&[None, Some("r0"), Some("r2"), Some("r9")]);
        let found = steered_run(&runs, *named);
        match named {
            Some(id) => assert_eq!(
                found.and_then(|run| text(run, "id")),
                Some(*id).filter(|id| runs.iter().any(|run| text(run, "id") == Some(id)))
            ),
            None => assert_eq!(
                found,
                runs.iter().find(|run| matches!(
                    text(run, "status"),
                    Some("preparing" | "starting" | "running" | "waiting")
                ))
            ),
        }
        let (thread, queued) = (
            map(json!({ "modelSelection": selection(&mut draw) })),
            map(json!({ "modelSelection": selection(&mut draw) })),
        );
        let message = draw
            .pick(&[None, Some(json!(true)), Some(json!(false))])
            .clone()
            .map(|follows| map(json!({ "followsThreadSelection": follows })));
        let follows = message
            .as_ref()
            .is_some_and(|message| message["followsThreadSelection"] == true);
        let chosen = queued_selection(message.as_ref(), &thread, &queued);
        assert_eq!(
            chosen,
            if follows { &thread } else { &queued }["modelSelection"]
        );
        // The adapter plans a change only on a session, on its own instance, and when it changes.
        let (current, target, on_session) = (
            selection(&mut draw),
            selection(&mut draw),
            draw.below(2) == 0,
        );
        assert_eq!(
            plans_transition(&current, &target, on_session),
            on_session
                && current["instanceId"] == target["instanceId"]
                && !selections_equal(&current, &target)
        );
    }
}

/// A drawn steer, with the ids and rows both branches read.
struct Drawn {
    message_id: String,
    attachments: Vec<Value>,
    scheduled: Option<&'static str>,
    notification: Option<Value>,
    completion: Option<Value>,
    sender: Option<&'static str>,
    context: Option<Value>,
    target: Map<String, Value>,
    selection: Value,
    provider_thread_id: Value,
}

fn drawn(draw: &mut Draw) -> Drawn {
    let mut target = map(json!({
        "id": "r1",
        "threadId": "t1",
        "status": "running",
        "rootNodeId": "n1",
        "activeAttemptId": "a1",
        "providerInstanceId": draw.pick(&["codex", "claude"]),
        "providerThreadId": "pt1",
        "userMessageId": "m0",
        "modelSelection": selection(draw),
    }));
    if draw.below(2) == 0 {
        target.insert("contextHandoffId".into(), json!("h1"));
    }
    Drawn {
        message_id: format!("m{}", draw.below(9) + 1),
        attachments: (0..draw.below(3))
            .map(|index| json!({ "type": "image", "id": format!("img-{index}") }))
            .collect(),
        scheduled: *draw.pick(&[None, Some("task-1")]),
        notification: (draw.below(3) == 0).then(|| json!({ "summary": "done" })),
        completion: (draw.below(3) == 0).then(|| json!({ "generation": 1 })),
        sender: *draw.pick(&[None, Some("t2")]),
        context: (draw.below(3) == 0).then(|| json!({ "links": [] })),
        target,
        selection: selection(draw),
        provider_thread_id: json!(draw.pick(&["pt1", "pt2"])),
    }
}

impl Drawn {
    fn sent(&self) -> Sent<'_> {
        Sent {
            message_id: &self.message_id,
            text: "steer this way",
            attachments: &self.attachments,
            created_by: "user",
            creation_source: "web",
            scheduled_task_id: self.scheduled,
            delegated_completion: self.completion.as_ref(),
            notification: self.notification.as_ref(),
            sender_thread_id: self.sender,
            context: self.context.as_ref(),
            item_id: "item:m",
        }
    }

    fn steered<'a>(&'a self, now: &'a str) -> Steered<'a> {
        Steered {
            thread_id: "t1",
            command_id: "c1",
            message: self.sent(),
            target: &self.target,
            model_selection: &self.selection,
            provider_thread_id: &self.provider_thread_id,
            session_id: "s1",
            provider_turn_id: "turn-1",
            item_ordinal: 7,
            intent: "steer",
            now,
        }
    }
}

/// The steer's message and item, as both branches record them.
fn assert_records(drawn: &Drawn, stored: &Event, item: &Event, node: &str, turn: Value) {
    for record in [&stored.payload, &item.payload] {
        assert_eq!(record["runId"], "r1");
        assert_eq!(record["nodeId"], node);
        assert_eq!(record["text"], "steer this way");
        assert_eq!(record["attachments"], json!(drawn.attachments));
        assert_eq!(
            record.get("senderThreadId"),
            drawn.sender.map(|s| json!(s)).as_ref()
        );
        assert_eq!(record.get("context"), drawn.context.as_ref());
        assert_eq!(
            record.get("scheduledTaskId"),
            drawn.scheduled.map(|task| json!(task)).as_ref()
        );
        if drawn.scheduled.is_some() {
            let at = if record.contains_key("notification") {
                3
            } else {
                2
            };
            assert_eq!(
                record.keys().nth(at).map(String::as_str),
                Some("scheduledTaskId")
            );
        }
    }
    assert_eq!(stored.payload["id"], json!(drawn.message_id));
    assert_eq!(
        stored.payload.get("notification"),
        drawn.notification.as_ref()
    );
    if drawn.notification.is_some() {
        assert_eq!(
            stored.payload.keys().next().map(String::as_str),
            Some("notification")
        );
    }
    assert_eq!(
        stored.payload.get("delegatedCompletion"),
        drawn.completion.as_ref()
    );
    assert_eq!(item.payload["type"], "user_message");
    assert_eq!(item.payload["messageId"], json!(drawn.message_id));
    assert_eq!(item.payload["ordinal"], 7);
    assert_eq!(item.payload["providerTurnId"], turn);
    assert_eq!(item.payload["providerThreadId"], drawn.provider_thread_id);
}

#[test]
fn invariant_a_restart_supersedes_the_attempt_and_starts_the_run_again_with_the_message() {
    let mut draw = Draw::new(0x57EE_0002);
    let now = iso(BASE);
    for _ in 0..CASES {
        let d = drawn(&mut draw);
        let current_attempt =
            (draw.below(3) > 0).then(|| map(json!({ "id": "a1", "status": "running" })));
        let current_root =
            (draw.below(3) > 0).then(|| map(json!({ "id": "n1", "status": "running" })));
        let selection_event = (draw.below(2) == 0).then(|| Event {
            kind: "thread.model-selection-updated",
            thread_id: "t1".into(),
            ..Event::default()
        });
        let model_switch = draw
            .pick(&[Value::Null, json!({ "from": "gpt-5.4" })])
            .clone();
        let visit = (draw.below(2) == 0).then(|| Event {
            kind: "thread.meta-updated",
            ..Event::default()
        });
        let plan = restart(
            d.steered(&now),
            Restarted {
                cwd: "/work",
                model_switch: model_switch.clone(),
                selection_event: selection_event.clone(),
                attempt_ordinal: 2,
                next_attempt_id: "a2",
                next_root_id: "n2",
                scope_id: "scope:t1",
                current_attempt: current_attempt.clone(),
                current_root: current_root.clone(),
            },
            visit.iter().cloned().collect(),
        );
        let kinds: Vec<&str> = plan.events.iter().map(|event| event.kind).collect();
        let mut expected = Vec::new();
        expected.extend(visit.as_ref().map(|_| "thread.meta-updated"));
        expected.extend(current_attempt.as_ref().map(|_| "run-attempt.updated"));
        expected.extend(current_root.as_ref().map(|_| "node.updated"));
        expected.extend(
            selection_event
                .as_ref()
                .map(|_| "thread.model-selection-updated"),
        );
        expected.extend([
            "run.updated",
            "run-attempt.created",
            "node.updated",
            "checkpoint-scope.created",
            "message.updated",
            "turn-item.updated",
        ]);
        assert_eq!(kinds, expected);
        let skip = usize::from(visit.is_some());
        let superseded = &plan.events[skip..];
        let mut ended = superseded.iter();
        if current_attempt.is_some() {
            let attempt = ended.next().unwrap();
            assert_eq!(attempt.payload["status"], "superseded");
            assert_eq!(attempt.node_id.as_deref(), Some("n1"));
        }
        if current_root.is_some() {
            let root = ended.next().unwrap();
            assert_eq!(root.payload["status"], "interrupted");
            assert_eq!(root.payload["completedAt"], json!(now));
        }
        let tail = &plan.events[plan.events.len() - 6..];
        let run = &tail[0].payload;
        assert_eq!(run["status"], "starting");
        assert_eq!(run["activeAttemptId"], "a2");
        assert_eq!(run["rootNodeId"], "n2");
        assert_eq!(run["userMessageId"], json!(d.message_id));
        assert_eq!(run["modelSelection"], d.selection);
        assert_eq!(run["providerThreadId"], d.provider_thread_id);
        assert_eq!(
            run["contextHandoffId"],
            d.target
                .get("contextHandoffId")
                .cloned()
                .unwrap_or(Value::Null)
        );
        assert_eq!(tail[1].payload["reason"], "steering_restart");
        assert_eq!(tail[1].payload["attemptOrdinal"], 2);
        assert_eq!(tail[2].payload["status"], "pending");
        assert_eq!(tail[2].payload["checkpointScopeId"], "scope:t1");
        assert_eq!(tail[3].payload["cwd"], "/work");
        for event in tail {
            assert_eq!(event.node_id.as_deref(), Some("n2"));
            assert_eq!(event.run_id.as_deref(), Some("r1"));
        }
        assert_records(&d, &tail[4], &tail[5], "n2", Value::Null);
        assert_eq!(
            tail[5].payload.get("modelSwitch"),
            Some(&model_switch).filter(|switch| !switch.is_null())
        );
        assert_eq!(tail[5].payload["inputIntent"], "steer");
        let [effect] = plan.effects.as_slice() else {
            panic!("{:?}", plan.effects);
        };
        assert_eq!(effect.id, "effect:c1:provider-turn.restart:turn-1");
        assert_eq!(effect.request["type"], "provider-turn.restart");
        assert_eq!(effect.request["interruptedAttemptId"], "a1");
        assert_eq!(effect.request["providerSessionId"], "s1");
    }
}

#[test]
fn invariant_an_active_steer_joins_the_running_turn_and_carries_only_a_users_selection() {
    let mut draw = Draw::new(0x57EE_0003);
    let now = iso(BASE);
    for _ in 0..CASES {
        let d = drawn(&mut draw);
        let last_ordinal = draw.below(5) as i64 - 1;
        let plan = active(d.steered(&now), Vec::new(), last_ordinal);
        let [stored, item] = plan.events.as_slice() else {
            panic!("{:?}", plan.events);
        };
        assert_eq!(
            (stored.kind, item.kind),
            ("message.updated", "turn-item.updated")
        );
        assert_records(&d, stored, item, "n1", json!("turn-1"));
        assert!(!item.payload.contains_key("modelSwitch"));
        let [effect] = plan.effects.as_slice() else {
            panic!("{:?}", plan.effects);
        };
        assert_eq!(effect.id, "effect:c1:provider-turn.steer:turn-1");
        assert_eq!(
            effect.request["steerFollowUpAfterRunOrdinal"],
            last_ordinal.max(0)
        );
        assert_eq!(
            effect.request.get("modelSelection"),
            d.notification.is_none().then_some(&d.selection)
        );
        // The thread takes the picker's selection only when it differs.
        let mut thread = Thread::decode(STORED).unwrap();
        thread.set("providerInstanceId", json!(draw.pick(&["codex", "claude"])));
        let current = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
        let instance_changed = thread.provider_instance_id() != d.selection["instanceId"].as_str();
        let event = active_selection_event(thread, "t1", &d.selection, &now).unwrap();
        match event {
            None => assert!(!instance_changed && selections_equal(&current, &d.selection)),
            Some(event) => {
                assert_eq!(
                    event.kind,
                    if instance_changed {
                        "thread.provider-switched"
                    } else {
                        "thread.model-selection-updated"
                    }
                );
                assert_eq!(event.payload["modelSelection"], d.selection);
                assert_eq!(
                    event.payload["providerInstanceId"],
                    d.selection["instanceId"]
                );
            }
        }
    }
    let missing = steered_session(None).unwrap_err();
    assert!(matches!(missing, Refusal::NotApplied(_)));
    let sessionless = steered_session(Some(map(json!({ "id": "pt1" })))).unwrap_err();
    assert!(matches!(sessionless, Refusal::NotApplied(_)));
    let (_, session) =
        steered_session(Some(map(json!({ "id": "pt1", "providerSessionId": "s1" })))).unwrap();
    assert_eq!(session, "s1");
}

#[test]
fn invariant_a_promotion_steers_only_a_queued_message_someone_sent_into_a_running_turn() {
    let mut draw = Draw::new(0x57EE_0004);
    let now = iso(BASE);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let mut thread = map(json!({ "id": "t1" }));
        let inactive = draw.below(4) == 0;
        if inactive {
            thread.insert(
                (*draw.pick(&["archivedAt", "deletedAt"])).into(),
                json!(now),
            );
        }
        let queued_id = *draw.pick(&["r0", "r1", "r2"]);
        let taken = promotable(&thread, "t1").and_then(|()| promoted_run(&runs, queued_id));
        let queued = runs
            .iter()
            .find(|run| text(run, "id") == Some(queued_id))
            .filter(|run| text(run, "status") == Some("queued"));
        match (&taken, inactive, queued) {
            (Err(Refusal::Dispatch(_)), true, _) | (Err(Refusal::Dispatch(_)), false, None) => {}
            (Ok(run), false, Some(queued)) => assert_eq!(run, &queued),
            other => panic!("{other:?}"),
        }
        let Ok(queued) = taken else {
            continue;
        };
        let mut message = map(json!({ "id": "m1", "text": "go on", "attachments": [] }));
        let automatic = draw.below(5) == 0;
        if automatic {
            message.insert(
                (*draw.pick(&["notification", "delegatedCompletion"])).into(),
                json!({}),
            );
        }
        let scheduled = draw.below(5) == 0;
        if scheduled {
            message.insert("scheduledTaskId".into(), json!("task-1"));
        }
        let present = draw.below(6) > 0;
        let kept = promoted_message(queued_id, queued, present.then(|| message.clone()));
        match kept {
            Err(Refusal::Dispatch(_)) => assert!(!present || automatic),
            Err(Refusal::NotApplied(_)) => assert!(present && !automatic && scheduled),
            Ok(kept) => {
                assert!(present && !automatic && !scheduled);
                assert_eq!(kept, message);
            }
            Err(other) => panic!("{other:?}"),
        }
    }
}

#[test]
fn invariant_a_promoted_command_only_moves_first_and_keeps_the_queue_in_order() {
    let mut draw = Draw::new(0x57EE_0005);
    let now = iso(BASE);
    for _ in 0..CASES {
        let mut runs = runs(&mut draw);
        runs.push(map(json!({ "id": "q", "status": "queued", "ordinal": 9, "queuePosition": draw.below(5) as i64 })));
        let queued = runs.last().cloned().unwrap();
        let mut queued_run = queued.clone();
        let fresh = draw.below(5) == 0;
        if fresh {
            queued_run.insert("freshContext".into(), json!(true));
        }
        let schema = draw.below(5) == 0;
        if schema {
            queued_run.insert("outputSchema".into(), json!({}));
        }
        let command = draw.below(2) == 0;
        let message = map(
            json!({ "text": if command { "/review" } else { "look here" }, "attachments": [] }),
        );
        let compacting = draw.below(5) == 0;
        let target_message = map(json!({ "text": if compacting { "/compact" } else { "hi" } }));
        let decided = promoted_shape(
            "t1",
            &runs,
            &queued_run,
            &message,
            Some(&target_message),
            &now,
        );
        match decided {
            Err(Refusal::NotApplied(_)) => assert!(compacting),
            Err(Refusal::Dispatch(_)) => assert!(!compacting && (fresh || schema)),
            Ok(None) => assert!(!compacting && !fresh && !schema && !command),
            Ok(Some(plan)) => {
                assert!(!compacting && !fresh && !schema && command);
                assert_eq!(
                    shape(&plan.events),
                    shape(&move_first("t1", &runs, &queued_run, &now))
                );
            }
            Err(other) => panic!("{other:?}"),
        }
        // Moving first puts the run at 1 and numbers the other queued runs from 2 in their order,
        // writing only those whose place changes.
        let events = move_first("t1", &runs, &queued, &now);
        assert_eq!(events[0].payload["queuePosition"], 1);
        assert_eq!(events[0].run_id.as_deref(), Some("q"));
        let mut others: Vec<&Map<String, Value>> = runs
            .iter()
            .filter(|run| text(run, "status") == Some("queued") && text(run, "id") != Some("q"))
            .collect();
        others.sort_by_key(|run| {
            let ordinal = run["ordinal"].as_i64().unwrap_or(0);
            (
                run.get("queuePosition")
                    .and_then(Value::as_i64)
                    .unwrap_or(ordinal),
                ordinal,
            )
        });
        let moved: Vec<&Map<String, Value>> = others
            .iter()
            .enumerate()
            .filter(|(index, run)| {
                run.get("queuePosition").and_then(Value::as_i64) != Some(*index as i64 + 2)
            })
            .map(|(_, run)| *run)
            .collect();
        assert_eq!(events.len(), moved.len() + 1);
        for (event, run) in events[1..].iter().zip(moved) {
            assert_eq!(event.run_id.as_deref(), text(run, "id"));
            let place = others.iter().position(|other| *other == run).unwrap() as i64 + 2;
            assert_eq!(event.payload["queuePosition"], place);
        }
    }
}

#[test]
fn invariant_a_promotion_waits_for_a_turn_that_has_not_started_and_steers_only_a_running_one() {
    let mut draw = Draw::new(0x57EE_0006);
    let now = iso(BASE);
    for _ in 0..CASES {
        let status = *draw.pick(STATUSES);
        let target = map(json!({ "id": "r1", "status": status }));
        let turn = Turn {
            target: (draw.below(6) > 0).then_some(&target),
            target_run_id: "r1",
            turn_running: draw.below(2) == 0,
            stopped: draw.below(4) == 0,
        };
        let waits = waits_for_turn(&turn);
        assert_eq!(
            waits,
            turn.target.is_some()
                && !turn.stopped
                && (matches!(status, "preparing" | "starting")
                    || (status == "running" && !turn.turn_running))
        );
        let steered = steered_target(&turn);
        assert_eq!(
            steered.is_ok(),
            turn.target.is_some() && status == "running" && !turn.stopped && turn.turn_running
        );
        assert!(!(waits && steered.is_ok()));
        if let Err(refusal) = &steered {
            assert!(matches!(refusal, Refusal::Dispatch(_)), "{refusal:?}");
        }
        // A parked steer waits on the run it was decided for, on an adapter that steers.
        let queued = map(json!({ "id": "q", "status": "queued", "rootNodeId": "nq" }));
        let facts_run = *draw.pick(&["r1", "r1", "r2"]);
        let choices = [
            Ok(json!({ "supportsActiveSteering": true })),
            Ok(json!({ "supportsInterrupt": true, "supportsSteeringByInterruptRestart": true })),
            Ok(json!({})),
            Err("adapter gone".to_owned()),
        ];
        let turns = draw.pick(&choices);
        let facts = Facts {
            run_id: facts_run.to_owned(),
            adapter_turns: turns.clone(),
            transition: None,
        };
        let given = (draw.below(5) > 0).then_some(&facts);
        let parked = park("t1", &queued, "r1", given, &now);
        let steers = turns.as_ref().is_ok_and(|turns| {
            turns["supportsActiveSteering"] == true || turns["supportsInterrupt"] == true
        });
        match parked {
            Ok(plan) => {
                assert!(given.is_some() && facts_run == "r1" && steers);
                let [event] = plan.events.as_slice() else {
                    panic!("{:?}", plan.events);
                };
                assert_eq!(event.payload["steerWhenReadyRunId"], "r1");
                assert_eq!(event.run_id.as_deref(), Some("q"));
                assert_eq!(event.payload["status"], "queued");
            }
            Err(Refusal::NotApplied(_)) => assert!(given.is_none() || facts_run != "r1"),
            Err(Refusal::Dispatch(_)) => {
                assert!(given.is_some() && facts_run == "r1" && !steers);
            }
            Err(other) => panic!("{other:?}"),
        }
    }
}

#[test]
fn invariant_a_running_turn_delivers_only_the_steers_parked_for_it_in_queue_order() {
    let mut draw = Draw::new(0x57EE_0007);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let attempt = *draw.pick(&["a0", "a1", "a2"]);
        let running = runs.iter().find(|run| {
            text(run, "activeAttemptId") == Some(attempt) && text(run, "status") == Some("running")
        });
        let delivered = parked_for(&runs, attempt);
        let Some(running) = running else {
            assert_eq!(delivered, None);
            continue;
        };
        let (run_id, parked) = delivered.unwrap();
        assert_eq!(Some(run_id.as_str()), text(running, "id"));
        let expected: Vec<&Map<String, Value>> = runs
            .iter()
            .filter(|run| {
                text(run, "status") == Some("queued")
                    && text(run, "steerWhenReadyRunId") == Some(&run_id)
            })
            .collect();
        assert_eq!(parked.len(), expected.len());
        let place = |id: &String| {
            let run = runs.iter().find(|run| text(run, "id") == Some(id)).unwrap();
            run.get("queuePosition")
                .or_else(|| run.get("ordinal"))
                .and_then(Value::as_i64)
                .unwrap_or(0)
        };
        assert!(
            parked
                .windows(2)
                .all(|pair| place(&pair[0]) <= place(&pair[1]))
        );
    }
}
