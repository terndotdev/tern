//! Invariants for `turns::intake`'s queue branch: a message that queues behind a run under way
//! waits with its run, attempt, root node, scope and message, and shows no turn until it starts.

use serde_json::{Map, Value, json};
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::plan::{Event, Refusal};
use crate::turns::intake::{
    QueueFacts, QueueMessage, Queued, QueuedIds, queue, reserved_provider_thread,
};

const BASE: i64 = 1_796_198_400_000;

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// What a drawn message to a thread with a run under way carries.
struct Drawn {
    fresh: bool,
    explicit_queue: bool,
    held: bool,
    park_on: Option<&'static str>,
    behind_status: &'static str,
    scheduled: Option<&'static str>,
    notification: Option<Value>,
    completion: Option<Value>,
    sender: Option<&'static str>,
    instance: &'static str,
    session: Option<Option<bool>>,
}

fn drawn(draw: &mut Draw) -> Drawn {
    Drawn {
        fresh: draw.below(3) == 0,
        explicit_queue: draw.below(3) == 0,
        held: draw.below(3) == 0,
        park_on: *draw.pick(&[None, Some("r1")]),
        behind_status: draw.pick(&["preparing", "starting", "running", "waiting"]),
        scheduled: *draw.pick(&[None, Some("task-1")]),
        notification: draw
            .pick(&[
                None,
                Some(json!({ "kind": "monitor" })),
                Some(json!({ "kind": "background" })),
                Some(json!({ "kind": "background", "workflowRunId": "w1" })),
            ])
            .clone()
            .map(|source| json!({ "source": source, "summary": "done" })),
        completion: (draw.below(4) == 0).then(|| json!({ "parentRunId": "r0", "generation": 1 })),
        sender: *draw.pick(&[None, Some("t2")]),
        instance: draw.pick(&["codex", "codex", "claude"]),
        session: *draw.pick(&[None, Some(None), Some(Some(true)), Some(Some(false))]),
    }
}

#[test]
fn invariant_a_queued_message_waits_with_its_run_and_shows_no_turn_until_it_starts() {
    let mut draw = Draw::new(0x0E0E_0001);
    let now = iso(BASE);
    let attachments = vec![json!({ "type": "image", "id": "img-1" })];
    for _ in 0..CASES {
        let d = drawn(&mut draw);
        let behind =
            map(json!({ "id": "r1", "status": d.behind_status, "providerThreadId": "pt1" }));
        let message = QueueMessage {
            message_id: "m2",
            created_by: "user",
            creation_source: "web",
            scheduled_task_id: d.scheduled,
            attachments: &attachments,
            sender_thread_id: d.sender,
            context: None,
            notification: d.notification.as_ref(),
            fresh_context: d.fresh,
            explicit_queue: d.explicit_queue,
        };
        let selection = json!({ "instanceId": "codex", "model": "gpt-5.5" });
        let queued = Queued {
            driver: "codex",
            thread_id: "t1",
            message,
            behind: &behind,
            instance: "codex",
            model_selection: &selection,
            cwd: "/work",
            run_id: "r2",
            ordinal: 2,
            held: d.held,
            park_on: d.park_on,
            position: 1,
            now: &now,
            text: "next",
            completion: d.completion.as_ref(),
            ids: QueuedIds {
                attempt: "r2:a1",
                root_node: "r2:root",
                scope: "t1:scope",
                pending_provider_thread: "codex:pending:r2",
            },
        };
        let reserved = reserved_provider_thread(&queued);
        assert_eq!(
            reserved.is_some(),
            d.fresh,
            "only a fresh run reserves a thread"
        );
        // The thread's active provider thread, on the drawn instance, in a session or not.
        let provider_thread = reserved.clone().unwrap_or_else(|| {
            map(json!({
                "id": "pt1",
                "providerInstanceId": d.instance,
                "providerSessionId": d.session.map(|_| "s1"),
            }))
        });
        let in_session = provider_thread["providerSessionId"].is_string();
        let facts = QueueFacts {
            provider_thread: Some(provider_thread),
            session_queues: if in_session { d.session } else { None },
        };
        let earlier = vec![Event {
            kind: "thread.metadata-updated",
            ..Event::default()
        }];
        let decided = queue(&queued, reserved, facts, earlier, Vec::new());
        if !d.fresh && d.instance != "codex" {
            assert_eq!(
                decided.unwrap_err(),
                Refusal::NotApplied("a message queued for another provider".into())
            );
            continue;
        }
        if !d.fresh && d.session == Some(Some(false)) {
            assert_eq!(
                decided.unwrap_err(),
                Refusal::NotApplied("a queued message to a provider that takes none".into())
            );
            continue;
        }
        let plan = decided.unwrap();
        let kinds: Vec<&str> = plan.events.iter().map(|event| event.kind).collect();
        let scoped = d.behind_status != "preparing";
        let mut expected = vec!["thread.metadata-updated"];
        if d.fresh {
            expected.push("provider-thread.updated");
        }
        expected.extend(["run.created", "run-attempt.created", "node.updated"]);
        if scoped {
            expected.push("checkpoint-scope.created");
        }
        expected.push("message.updated");
        assert_eq!(kinds, expected, "no turn item until it starts");
        assert!(plan.effects.is_empty(), "nothing starts while it waits");

        let run = &plan
            .events
            .iter()
            .find(|e| e.kind == "run.created")
            .unwrap()
            .payload;
        assert_eq!(run["status"], "queued");
        assert_eq!(run["queuePosition"], 1);
        assert_eq!(run.contains_key("queueHeld"), d.held);
        assert_eq!(run.contains_key("explicitQueue"), d.explicit_queue);
        assert_eq!(
            run.get("steerWhenReadyRunId").and_then(Value::as_str),
            d.park_on
        );
        assert_eq!(run.contains_key("freshContext"), d.fresh);
        let provider_thread_id = if d.fresh { "codex:pending:r2" } else { "pt1" };
        assert_eq!(run["providerThreadId"], provider_thread_id);
        let node = &plan
            .events
            .iter()
            .find(|e| e.kind == "node.updated")
            .unwrap()
            .payload;
        assert_eq!(node["checkpointScopeId"].is_null(), !scoped);

        let stored = &plan.events.last().unwrap().payload;
        assert_eq!(stored["text"], "next");
        assert_eq!(
            stored.contains_key("scheduledTaskId"),
            d.scheduled.is_some()
        );
        // A queued message runs on the thread's pick, and a delegated wake does anyway.
        assert_eq!(
            stored.contains_key("followsThreadSelection"),
            d.completion.is_none()
        );
        assert_eq!(
            stored.contains_key("delegatedCompletion"),
            d.completion.is_some()
        );
        let kept = d.notification.as_ref().is_some_and(|n| {
            n["source"]["kind"] == "monitor" || n["source"]["workflowRunId"] == "w1"
        });
        assert_eq!(stored.contains_key("notification"), kept);
        if kept {
            assert_eq!(
                stored.keys().next().map(String::as_str),
                Some("notification")
            );
        }
        assert_eq!(stored.contains_key("senderThreadId"), d.sender.is_some());
        for event in plan.events.iter().skip(1) {
            assert_eq!(event.provider_instance_id.as_deref(), Some("codex"));
            assert_eq!(event.occurred_at, now);
        }
    }
}

#[test]
fn invariant_a_message_never_queues_without_a_provider_thread() {
    let behind = map(json!({ "id": "r1", "status": "running" }));
    let selection = json!({ "instanceId": "codex" });
    let now = iso(BASE);
    let queued = Queued {
        driver: "codex",
        thread_id: "t1",
        message: QueueMessage {
            message_id: "m2",
            created_by: "user",
            creation_source: "web",
            scheduled_task_id: None,
            attachments: &[],
            sender_thread_id: None,
            context: None,
            notification: None,
            fresh_context: false,
            explicit_queue: false,
        },
        behind: &behind,
        instance: "codex",
        model_selection: &selection,
        cwd: "/work",
        run_id: "r2",
        ordinal: 2,
        held: false,
        park_on: None,
        position: 1,
        now: &now,
        text: "next",
        completion: None,
        ids: QueuedIds {
            attempt: "a",
            root_node: "n",
            scope: "s",
            pending_provider_thread: "p",
        },
    };
    assert_eq!(
        queue(&queued, None, QueueFacts::default(), Vec::new(), Vec::new()).unwrap_err(),
        Refusal::NotApplied("a message queued behind a run without a provider thread".into())
    );
}
