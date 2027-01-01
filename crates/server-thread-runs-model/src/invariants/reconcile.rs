//! Invariants for `turns::recovery::reconcile`: every event names the thread and the reconcile's
//! time, each pending request ends one way, a question becomes answerable by message and every
//! other request ends unresumable, an unsent user prompt goes back to the held queue with its
//! run's attempt and node, the held queue is renumbered only when prompts go back to it, a run
//! that ends is cancelled once with a notice unless it was queued or an unsent resume and leaves
//! what a message answers open, background work no ending run holds ends once per node and
//! spares app-owned delegations, provider threads go idle and drop their roster, live sessions
//! stop and errored ones keep their error, an unsent resume's prompt becomes a queued turn and
//! asks the usage limit recovery again, and what own mode does not port of the queue leaves the
//! thread as it is.

use std::collections::HashSet;

use serde_json::{Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::recovery::projection;
use super::{CASES, Draw};
use crate::threads::plan::Event;
use crate::turns::recovery::reconcile::{
    self, Prompts, Reconcile, left_queued, under_way, unsent_resume_runs,
};
use crate::turns::recovery::{
    LostWork, Projection, Record, Trigger, app_owned_delegation, is_native_subagent,
};

const THREAD: &str = "t1";
/// 2026-12-02T08:00:00.000Z.
const NOW: i64 = 1_796_198_400_000;
const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;

fn map(value: Value) -> Record {
    value.as_object().cloned().unwrap_or_default()
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn status(record: &Record) -> &str {
    text(record, "status").unwrap_or_default()
}

fn signal(run_id: &str, signal: &str) -> String {
    format!("turn-item:run:{run_id}:signal:{signal}")
}

fn trigger(draw: &mut Draw) -> Trigger {
    *draw.pick(&[Trigger::Startup, Trigger::Shutdown])
}

fn decide(trigger: Trigger) -> Reconcile<'static> {
    Reconcile {
        thread_id: THREAD,
        trigger,
        now: iso(NOW),
        signal,
    }
}

/// The runs under way, as recovery keeps them when no checkpoint capture is replayed.
fn under_way_runs(projection: &Projection) -> Vec<Record> {
    projection
        .runs
        .iter()
        .filter(|run| under_way(run))
        .cloned()
        .collect()
}

/// The user messages of some of the runs: a user's, an agent's or a provider's, at times
/// scheduled, a notification or a delegated completion.
fn messages(draw: &mut Draw, runs: &[Record]) -> Vec<Record> {
    let mut messages = Vec::new();
    for run in runs {
        if draw.below(5) == 0 {
            continue;
        }
        let created_by = *draw.pick(&["user", "user", "agent"]);
        let source = if created_by == "agent" {
            *draw.pick(&["provider", "mcp"])
        } else {
            *draw.pick(&["web", "mcp"])
        };
        let mut message = map(json!({
            "id": run["userMessageId"],
            "createdBy": created_by,
            "creationSource": source,
        }));
        if draw.below(3) == 0 {
            message.insert("notification".into(), json!({ "kind": "task" }));
        }
        if draw.below(4) == 0 {
            message.insert("scheduledTaskId".into(), json!("s1"));
        }
        if draw.below(10) == 0 {
            message.insert("delegatedCompletion".into(), json!({ "taskId": "d1" }));
        }
        messages.push(message);
    }
    messages
}

/// The user message items of some of the runs, as their prompts were recorded.
fn prompt_items(draw: &mut Draw, runs: &[Record]) -> Vec<Record> {
    let mut items = Vec::new();
    for run in runs {
        if draw.below(4) == 0 {
            continue;
        }
        items.push(map(json!({
            "id": format!("prompt-{}", text(run, "id").unwrap_or_default()),
            "type": "user_message",
            "runId": run["id"],
            "messageId": run["userMessageId"],
            "status": draw.pick(&["pending", "running", "completed", "cancelled"]),
            "inputIntent": "turn",
        })));
    }
    items
}

/// The events the reconcile builds for a thread, but the native subagents' ends, which read the
/// store, or `None` when own mode leaves the thread as it is.
fn reconciled(draw: &mut Draw, trigger: Trigger, projection: &Projection) -> Option<Vec<Event>> {
    let decide = decide(trigger);
    let mut runs = under_way_runs(projection);
    let requests = reconcile::requests(projection);
    let unstarted = reconcile::unstarted(&runs, projection);
    let queued = reconcile::queued(projection);
    let read: Vec<Record> = unstarted.iter().chain(&queued).cloned().collect();
    let messages = messages(draw, &read);
    let prompts = Prompts::new(&messages);
    let continues = draw.below(2) == 0;
    if left_queued(trigger, continues, &queued, &unstarted, prompts).is_some() {
        return None;
    }
    let mut events = Vec::new();
    let retryable = reconcile::retryable_runs(&unstarted, prompts);
    events.extend(decide.retried(&retryable, projection));
    let items = prompt_items(draw, &retryable);
    events.extend(decide.retried_prompts(&items, &retryable, prompts));
    events.extend(decide.requeue(&mut runs, &retryable, &queued, prompts));
    let unsent = unsent_resume_runs(&runs);
    events.extend(decide.limit_recovery(&projection.thread, &unsent, &decide.command_id()));
    let resumed: Vec<Record> = runs
        .iter()
        .filter(|run| unsent.iter().any(|id| Some(id.as_str()) == text(run, "id")))
        .cloned()
        .collect();
    let (resume, resumed) = decide.resume_prompts(&prompt_items(draw, &resumed));
    events.extend(resume);
    events.extend(decide.request_events(&requests));
    let mut lost = LostWork::default();
    events.extend(decide.ended_runs(
        &runs,
        projection,
        &requests.message_nodes,
        &unsent,
        &resumed,
        &mut lost,
    ));
    events.extend(decide.stale_items(&runs, projection, &mut lost));
    events.extend(decide.provider_threads(projection, &mut lost));
    events.extend(decide.sessions(projection));
    events.extend(decide.notes(&lost, &projection.runs));
    Some(events)
}

/// Many runs queued, or still starting and never sent to the provider, so the held queue and
/// the prompts that go back to it decide.
fn with_queue(draw: &mut Draw, mut projection: Projection) -> Projection {
    for run in &mut projection.runs {
        match draw.below(3) {
            0 => {
                run.insert("status".into(), json!("starting"));
                run.insert("startedAt".into(), Value::Null);
                run.shift_remove("restartContinuationOfRunId");
                let attempt = run.get("activeAttemptId").cloned();
                projection
                    .provider_turns
                    .retain(|turn| turn.get("runAttemptId") != attempt.as_ref());
            }
            1 => {
                run.insert("status".into(), json!("queued"));
            }
            _ => {}
        }
    }
    projection
}

/// Half the time, some of the runs continue past a usage limit.
fn with_resumes(draw: &mut Draw, mut projection: Projection) -> Projection {
    for run in &mut projection.runs {
        if draw.below(2) == 0 {
            run.shift_remove("usageLimitContinuationOfRunId");
        }
    }
    projection
}

#[test]
fn invariant_every_event_names_the_thread_and_the_reconcile_time() {
    let mut draw = Draw::new(0x2ec0_0001);
    for _ in 0..CASES {
        let trigger = trigger(&mut draw);
        let drawn = projection(&mut draw);
        let projection = with_queue(&mut draw, drawn);
        let Some(events) = reconciled(&mut draw, trigger, &projection) else {
            continue;
        };
        let decide = decide(trigger);
        assert_eq!(
            decide.command_id(),
            format!(
                "command:runtime-reconcile:{}:{THREAD}:{}",
                trigger.name(),
                iso(NOW)
            )
        );
        for event in &events {
            assert_eq!(event.thread_id, THREAD, "{event:?}");
            assert_eq!(event.occurred_at, iso(NOW), "{event:?}");
        }
    }
}

#[test]
fn invariant_each_pending_request_ends_one_way() {
    let mut draw = Draw::new(0x2ec0_0002);
    for _ in 0..CASES {
        let trigger = trigger(&mut draw);
        let projection = projection(&mut draw);
        let requests = reconcile::requests(&projection);
        let native = is_native_subagent(&projection.thread);
        for request in projection
            .requests
            .iter()
            .filter(|request| status(request) == "pending")
        {
            let question = requests
                .questions
                .iter()
                .any(|kept| kept.get("id") == request.get("id"));
            let ended = requests
                .ended
                .iter()
                .any(|kept| kept.get("id") == request.get("id"));
            let by_message = request["responseCapability"]["type"] == "message";
            // Exactly one of: it becomes a question, a message already answers it, or it ends.
            assert_eq!(
                [question, by_message, ended]
                    .iter()
                    .filter(|way| **way)
                    .count(),
                1,
                "{request:?}"
            );
            if question {
                assert_eq!(text(request, "kind"), Some("user_input"));
                assert_eq!(request["responseCapability"]["type"], "live");
                assert!(!native, "a native subagent's thread asks no question");
            }
            if question || by_message {
                assert!(requests.message_nodes.contains(&&request["nodeId"]));
            }
        }
        let events = decide(trigger).request_events(&requests);
        assert_eq!(
            events.len(),
            requests.questions.len() + requests.ended.len()
        );
        for event in &events {
            assert_eq!(event.kind, "runtime-request.updated");
            assert_eq!(event.node_id.as_deref(), text(&event.payload, "nodeId"));
            let capability = &event.payload["responseCapability"];
            if capability["type"] == "message" {
                assert_eq!(status(&event.payload), "pending");
                continue;
            }
            assert_eq!(capability["type"], "not_resumable");
            assert_eq!(
                status(&event.payload),
                match trigger {
                    Trigger::Startup => "expired",
                    Trigger::Shutdown => "cancelled",
                }
            );
            assert_eq!(event.payload["resolvedAt"], json!(iso(NOW)));
            assert!(
                capability["reason"]
                    .as_str()
                    .unwrap()
                    .contains(trigger.past())
            );
        }
    }
}

#[test]
fn invariant_an_unsent_user_prompt_goes_back_to_pending_with_its_attempt_and_node() {
    let mut draw = Draw::new(0x2ec0_0003);
    for _ in 0..CASES {
        let trigger = trigger(&mut draw);
        let drawn = projection(&mut draw);
        let projection = with_queue(&mut draw, drawn);
        let runs = under_way_runs(&projection);
        let unstarted = reconcile::unstarted(&runs, &projection);
        for run in &unstarted {
            assert_eq!(status(run), "starting");
            assert!(run.get("startedAt").is_none_or(Value::is_null), "{run:?}");
        }
        let messages = messages(&mut draw, &unstarted);
        let prompts = Prompts::new(&messages);
        let retryable = reconcile::retryable_runs(&unstarted, prompts);
        for run in &retryable {
            let message = messages
                .iter()
                .find(|message| message.get("id") == run.get("userMessageId"))
                .unwrap();
            assert_eq!(text(message, "createdBy"), Some("user"));
            assert!(!message.contains_key("scheduledTaskId"));
            assert!(!message.contains_key("notification"));
        }
        let decide = decide(trigger);
        for event in decide.retried(&retryable, &projection) {
            assert!(matches!(event.kind, "run-attempt.updated" | "node.updated"));
            assert_eq!(status(&event.payload), "pending");
            assert_eq!(event.payload["startedAt"], Value::Null);
            assert!(
                retryable
                    .iter()
                    .any(|run| text(run, "id") == event.run_id.as_deref())
            );
        }
        let items = prompt_items(&mut draw, &unstarted);
        let events = decide.retried_prompts(&items, &retryable, prompts);
        let expected = items
            .iter()
            .filter(|item| {
                retryable
                    .iter()
                    .any(|run| run.get("userMessageId") == item.get("messageId"))
            })
            .count();
        assert_eq!(events.len(), expected);
        for event in &events {
            assert_eq!(event.payload["inputIntent"], "queued_turn");
            assert_eq!(status(&event.payload), "pending");
            assert_eq!(event.payload["completedAt"], Value::Null);
        }
    }
}

#[test]
fn invariant_the_held_queue_is_renumbered_only_when_prompts_go_back_to_it() {
    let mut draw = Draw::new(0x2ec0_0004);
    for _ in 0..CASES {
        let trigger = trigger(&mut draw);
        let drawn = projection(&mut draw);
        let projection = with_queue(&mut draw, drawn);
        let mut runs = under_way_runs(&projection);
        let unstarted = reconcile::unstarted(&runs, &projection);
        let queued = reconcile::queued(&projection);
        let read: Vec<Record> = unstarted.iter().chain(&queued).cloned().collect();
        let messages = messages(&mut draw, &read);
        let prompts = Prompts::new(&messages);
        let retryable = reconcile::retryable_runs(&unstarted, prompts);
        let before = runs.clone();
        let events = decide(trigger).requeue(&mut runs, &retryable, &queued, prompts);
        // A retried run leaves the runs that end; a buffered notification's run joins them.
        for run in &retryable {
            assert!(!runs.iter().any(|kept| kept.get("id") == run.get("id")));
        }
        let buffered: Vec<&Record> = runs
            .iter()
            .filter(|run| !before.iter().any(|kept| kept.get("id") == run.get("id")))
            .collect();
        for run in &buffered {
            assert!(prompts.buffered(run), "{run:?}");
        }
        let held: Vec<Record> = retryable
            .iter()
            .cloned()
            .chain(crate::turns::recovery::delivery_order(&queued))
            .collect();
        for event in &events {
            assert_eq!(event.kind, "run.updated");
            assert_eq!(status(&event.payload), "queued");
            assert_eq!(event.payload["queueHeld"], json!(true));
            assert!(!prompts.buffered(&event.payload));
        }
        if retryable.is_empty() {
            // Nothing is renumbered, and a run already held is left as it is.
            for event in &events {
                let stored = held
                    .iter()
                    .find(|run| text(run, "id") == event.run_id.as_deref())
                    .unwrap();
                assert_ne!(stored.get("queueHeld"), Some(&json!(true)));
                assert_eq!(
                    event.payload.get("queuePosition"),
                    stored.get("queuePosition")
                );
            }
        } else {
            // Every run held but the buffered ones, numbered from 1 in delivery order.
            let expected: Vec<(Option<String>, Value)> = held
                .iter()
                .enumerate()
                .filter(|(_, run)| !prompts.buffered(run))
                .map(|(index, run)| (text(run, "id").map(str::to_owned), json!(index + 1)))
                .collect();
            let numbered: Vec<(Option<String>, Value)> = events
                .iter()
                .map(|event| (event.run_id.clone(), event.payload["queuePosition"].clone()))
                .collect();
            assert_eq!(numbered, expected);
        }
    }
}

#[test]
fn invariant_a_run_that_ends_is_cancelled_once_and_leaves_what_a_message_answers_open() {
    let mut draw = Draw::new(0x2ec0_0005);
    for _ in 0..CASES {
        let trigger = trigger(&mut draw);
        let drawn = projection(&mut draw);
        let drawn = with_queue(&mut draw, drawn);
        let projection = with_resumes(&mut draw, drawn);
        let mut runs = under_way_runs(&projection);
        // Queued runs end too when a buffered notification's run joins them.
        if draw.below(3) == 0 {
            runs.extend(reconcile::queued(&projection));
        }
        let requests = reconcile::requests(&projection);
        let unsent = unsent_resume_runs(&runs);
        let resumed: HashSet<String> = projection
            .items
            .iter()
            .filter(|_| draw.below(4) == 0)
            .filter_map(|item| text(item, "id").map(str::to_owned))
            .collect();
        let mut lost = LostWork::default();
        let events = decide(trigger).ended_runs(
            &runs,
            &projection,
            &requests.message_nodes,
            &unsent,
            &resumed,
            &mut lost,
        );
        for run in &runs {
            let run_id = text(run, "id");
            let own: Vec<&Event> = events
                .iter()
                .filter(|event| event.run_id.as_deref() == run_id)
                .collect();
            let cancelled: Vec<&&Event> = own
                .iter()
                .filter(|event| event.kind == "run.updated")
                .collect();
            assert_eq!(cancelled.len(), 1, "{run:?}");
            assert_eq!(status(&cancelled[0].payload), "cancelled");
            assert_eq!(cancelled[0].payload["queuePosition"], Value::Null);
            assert_eq!(cancelled[0].payload["completedAt"], json!(iso(NOW)));
            let notices: Vec<&&Event> = own
                .iter()
                .filter(|event| text(&event.payload, "type") == Some("system_notice"))
                .collect();
            let noticed = status(run) != "queued"
                && !run_id.is_some_and(|id| unsent.iter().any(|unsent| unsent == id));
            assert_eq!(notices.len(), usize::from(noticed), "{run:?}");
            if let Some(notice) = notices.first() {
                assert_eq!(
                    text(&notice.payload, "id"),
                    Some(signal(run_id.unwrap_or_default(), "server-recovery").as_str())
                );
                assert_eq!(
                    text(&notice.payload, "title"),
                    Some(match trigger {
                        Trigger::Startup => "Server restarted",
                        Trigger::Shutdown => "Server shut down",
                    })
                );
                assert_eq!(
                    text(&notice.payload, "message"),
                    Some(decide(trigger).detail().as_str())
                );
            }
        }
        for event in &events {
            match event.kind {
                "node.updated" | "turn-item.updated"
                    if text(&event.payload, "type") != Some("system_notice") =>
                {
                    assert_eq!(status(&event.payload), "cancelled", "{event:?}");
                    let node = if event.kind == "node.updated" {
                        &event.payload["id"]
                    } else {
                        &event.payload["nodeId"]
                    };
                    assert!(!requests.message_nodes.contains(&node), "{event:?}");
                    if event.kind == "turn-item.updated" {
                        let id = text(&event.payload, "id").unwrap_or_default();
                        assert!(!resumed.contains(id), "{event:?}");
                    }
                }
                "message.updated" => assert_eq!(event.payload["streaming"], json!(false)),
                "run-attempt.updated" | "provider-turn.updated" => {
                    assert_eq!(status(&event.payload), "cancelled")
                }
                _ => {}
            }
        }
    }
}

#[test]
fn invariant_background_work_no_ending_run_holds_ends_once_per_node() {
    let mut draw = Draw::new(0x2ec0_0006);
    for _ in 0..CASES {
        let trigger = trigger(&mut draw);
        let projection = projection(&mut draw);
        let runs = under_way_runs(&projection);
        let live: Vec<&Value> = runs.iter().map(|run| &run["id"]).collect();
        let mut lost = LostWork::default();
        let events = decide(trigger).stale_items(&runs, &projection, &mut lost);
        let mut nodes = HashSet::new();
        for event in &events {
            assert_eq!(status(&event.payload), "cancelled", "{event:?}");
            if event.kind == "node.updated" {
                assert!(
                    nodes.insert(text(&event.payload, "id").unwrap_or_default().to_owned()),
                    "a node ends once: {event:?}"
                );
                continue;
            }
            assert_eq!(event.kind, "turn-item.updated");
            let item = projection
                .items
                .iter()
                .find(|item| item.get("id") == event.payload.get("id"))
                .unwrap();
            assert!(
                item.get("runId")
                    .is_none_or(|id| id.is_null() || !live.contains(&id)),
                "{item:?}"
            );
            assert!(matches!(
                text(item, "type"),
                Some("command_execution" | "dynamic_tool" | "subagent")
            ));
            assert!(matches!(status(item), "pending" | "running" | "waiting"));
            assert!(!app_owned_delegation(item), "{item:?}");
        }
    }
}

#[test]
fn invariant_provider_threads_go_idle_and_drop_their_roster() {
    let mut draw = Draw::new(0x2ec0_0007);
    for _ in 0..CASES {
        let trigger = trigger(&mut draw);
        let projection = projection(&mut draw);
        let mut lost = LostWork::default();
        let events = decide(trigger).provider_threads(&projection, &mut lost);
        let changed: Vec<&Record> = projection
            .provider_threads
            .iter()
            .filter(|thread| {
                status(thread) == "active"
                    || thread["pendingBackgroundTasks"]
                        .as_array()
                        .is_some_and(|tasks| !tasks.is_empty())
            })
            .collect();
        assert_eq!(events.len(), changed.len());
        for (event, before) in events.iter().zip(changed) {
            assert_eq!(event.kind, "provider-thread.updated");
            assert_eq!(event.payload.get("id"), before.get("id"));
            assert_eq!(event.payload["pendingBackgroundTasks"], json!([]));
            assert_eq!(event.driver.as_deref(), text(before, "driver"));
            let expected = if status(before) == "active" {
                "idle"
            } else {
                status(before)
            };
            assert_eq!(status(&event.payload), expected);
        }
        // A thread left as it is drops the rosters alone, and notes the same cut work.
        let mut left = LostWork::default();
        let dropped = decide(trigger).ended_tasks(&projection, &mut left);
        let rosters: Vec<&Record> = projection
            .provider_threads
            .iter()
            .filter(|thread| {
                thread["pendingBackgroundTasks"]
                    .as_array()
                    .is_some_and(|tasks| !tasks.is_empty())
            })
            .collect();
        assert_eq!(dropped.len(), rosters.len());
        for (event, before) in dropped.iter().zip(rosters) {
            assert_eq!(event.payload.get("id"), before.get("id"));
            assert_eq!(event.payload["pendingBackgroundTasks"], json!([]));
            assert_eq!(status(&event.payload), status(before));
        }
        assert_eq!(left.notes(&projection.runs), lost.notes(&projection.runs));
    }
}

#[test]
fn invariant_live_sessions_stop_and_errored_ones_keep_their_error() {
    let mut draw = Draw::new(0x2ec0_0008);
    for _ in 0..CASES {
        let trigger = trigger(&mut draw);
        let projection = projection(&mut draw);
        let events = decide(trigger).sessions(&projection);
        let mut events = events.iter();
        for session in &projection.sessions {
            let extensions = session["extensionStatuses"]
                .as_array()
                .is_some_and(|list| !list.is_empty());
            let ends = match status(session) {
                "stopped" => false,
                "error" => extensions,
                _ => true,
            };
            if !ends {
                continue;
            }
            let event = events.next().unwrap();
            assert_eq!(event.kind, "provider-session.updated");
            assert_eq!(event.payload["extensionStatuses"], json!([]));
            assert!(!event.payload.contains_key("silentSince"));
            if status(session) == "error" {
                assert_eq!(status(&event.payload), "error");
                assert_eq!(event.payload["lastError"], session["lastError"]);
            } else {
                assert_eq!(status(&event.payload), "stopped");
                assert_eq!(event.payload["lastError"], Value::Null);
            }
        }
        assert!(events.next().is_none());
    }
}

#[test]
fn invariant_an_unsent_resume_becomes_a_queued_turn_and_asks_the_recovery_again() {
    let mut draw = Draw::new(0x2ec0_0009);
    for _ in 0..CASES {
        let trigger = trigger(&mut draw);
        let drawn = projection(&mut draw);
        let projection = with_resumes(&mut draw, drawn);
        let runs = under_way_runs(&projection);
        let unsent = unsent_resume_runs(&runs);
        for id in &unsent {
            let run = runs.iter().find(|run| text(run, "id") == Some(id)).unwrap();
            assert!(run.get("startedAt").is_none_or(Value::is_null));
            assert!(run.contains_key("usageLimitContinuationOfRunId"));
        }
        let decide = decide(trigger);
        let items = prompt_items(&mut draw, &runs);
        let (events, ids) = decide.resume_prompts(&items);
        assert_eq!(events.len(), items.len());
        assert_eq!(ids.len(), items.len());
        for (event, item) in events.iter().zip(&items) {
            assert_eq!(event.payload["inputIntent"], "queued_turn");
            if matches!(status(item), "pending" | "running" | "waiting") {
                assert_eq!(status(&event.payload), "cancelled");
                assert_eq!(event.payload["completedAt"], json!(iso(NOW)));
            } else {
                assert_eq!(status(&event.payload), status(item));
            }
        }
        // The thread's recovery asks for the resume again only when one went unsent and it
        // resumes on its own.
        let mut thread = Thread::decode(STORED).unwrap();
        let auto_resume = draw.below(2) == 0;
        if draw.below(4) != 0 {
            thread.set(
                "limitRecovery",
                json!({ "runId": "r0", "resetAt": iso(NOW), "autoResume": auto_resume, "snooze": false }),
            );
        }
        let armed = thread.get("limitRecovery").is_some() && auto_resume;
        let command_id = decide.command_id();
        let event = decide.limit_recovery(&thread.0, &unsent, &command_id);
        assert_eq!(event.is_some(), armed && !unsent.is_empty());
        if let Some(event) = event {
            assert_eq!(event.kind, "thread.metadata-updated");
            assert_eq!(event.thread.as_ref(), Some(&event.payload));
            assert_eq!(
                event.payload["limitRecovery"]["requestId"],
                json!(command_id)
            );
            assert_eq!(event.payload["updatedAt"], json!(iso(NOW)));
        }
    }
}

#[test]
fn invariant_what_own_mode_does_not_port_of_the_queue_leaves_the_thread_as_it_is() {
    let mut draw = Draw::new(0x2ec0_000a);
    for _ in 0..CASES {
        let trigger = trigger(&mut draw);
        let continues = draw.below(2) == 0;
        let drawn = projection(&mut draw);
        let projection = with_queue(&mut draw, drawn);
        let runs = under_way_runs(&projection);
        let unstarted = reconcile::unstarted(&runs, &projection);
        let queued = reconcile::queued(&projection);
        let read: Vec<Record> = unstarted.iter().chain(&queued).cloned().collect();
        let messages = messages(&mut draw, &read);
        let prompts = Prompts::new(&messages);
        let message_of = |run: &Record| {
            messages
                .iter()
                .find(|message| message.get("id") == run.get("userMessageId"))
        };
        let delegated = queued.iter().any(|run| {
            message_of(run).is_some_and(|message| message.contains_key("delegatedCompletion"))
        });
        let left = left_queued(trigger, continues, &queued, &unstarted, prompts);
        if delegated {
            assert_eq!(left, Some("a queued delegated completion"));
            continue;
        }
        if trigger == Trigger::Shutdown || !continues {
            assert_eq!(
                left, None,
                "only a restart that continues sends prompts again"
            );
            continue;
        }
        if let Some(what) = left {
            assert_eq!(what, "an unsent scheduled or agent prompt");
            assert!(unstarted.iter().any(|run| {
                !prompts.retryable(run)
                    && message_of(run).is_some_and(|message| {
                        message.contains_key("scheduledTaskId")
                            || text(message, "creationSource") == Some("mcp")
                    })
            }));
        } else {
            // Every prompt that goes back is a user's own.
            for run in reconcile::retryable_runs(&unstarted, prompts) {
                assert_eq!(text(message_of(&run).unwrap(), "createdBy"), Some("user"));
            }
        }
    }
}
