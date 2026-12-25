//! Invariants for `threads::stop`: Stop reaches the run under way or the work that outlived it
//! and marks a run once, an interrupt selects only a run under way, a stopped thread's recovery
//! never resumes on its own, a run settled by Stop leaves nothing of its own open but its
//! delegated tasks, and background work ends only up to the stopped run and off the sessions
//! still live.

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::control::is_active;
use crate::threads::plan::{Event, Refusal};
use crate::threads::stop::{
    Background, Open, Selected, Settling, Target, cleared_tasks, continued, current_turn,
    disarmed_recovery, has_background, interrupted_work, last_to_mark, markable, marked_in,
    newer_started, reached_run, running, select_interrupt, settle_interrupted, settles, stop_mark,
    stop_target, stopped_run, unheld,
};

const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
const ID: &str = "t1";
/// 2026-12-02T08:00:00.000Z, after the thread was created.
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
    "interrupted",
    "rolled_back",
];
const OPEN: &[&str] = &["pending", "running", "waiting"];

fn signal(run_id: &str, signal: &str) -> String {
    format!("turn-item:run:{run_id}:signal:{signal}")
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

fn kinds(events: &[Event]) -> Vec<&'static str> {
    events.iter().map(|event| event.kind).collect()
}

/// Runs in drawn statuses, by ordinal, some with a root node and provider thread, some started.
fn runs(draw: &mut Draw) -> Vec<Map<String, Value>> {
    (1..=draw.below(8) as i64)
        .map(|ordinal| {
            let status = *draw.pick(STATUSES);
            let mut run = map(json!({
                "id": format!("r{ordinal}"),
                "threadId": ID,
                "ordinal": ordinal,
                "status": status,
                "providerInstanceId": *draw.pick(&["codex", "claude"]),
                "rootNodeId": format!("n{ordinal}"),
                "providerThreadId": *draw.pick(&["pt1", "pt2"]),
                "activeAttemptId": format!("a{ordinal}"),
                "startedAt": Value::Null,
                "completedAt": Value::Null,
            }));
            if draw.below(4) == 0 {
                run.insert("rootNodeId".into(), Value::Null);
            }
            if draw.below(2) == 0 {
                run.insert("startedAt".into(), json!(iso(BASE)));
            }
            if draw.below(3) == 0 {
                run.insert("queueHeld".into(), json!(draw.below(2) == 0));
            }
            if draw.below(4) == 0 {
                run.insert("restartContinuationOfRunId".into(), json!("r0"));
            }
            run
        })
        .collect()
}

#[test]
fn invariant_stop_reaches_the_run_under_way_or_the_work_that_outlived_it() {
    let mut draw = Draw::new(0x5709_0005);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let background = draw.below(2) == 0;
        let under_way = running(&runs);
        let target = stop_target(&runs, under_way, background);
        if let Some(run) = under_way {
            assert!(matches!(
                text(run, "status"),
                Some("preparing" | "starting" | "running")
            ));
            assert!(
                runs.iter()
                    .skip_while(|other| *other != run)
                    .skip(1)
                    .all(|later| {
                        !matches!(
                            text(later, "status"),
                            Some("preparing" | "starting" | "running")
                        )
                    })
            );
            assert_eq!(target, Some(run));
        } else if background {
            // Nothing runs: background work is reached through the latest run that is not
            // queued.
            let latest = runs
                .iter()
                .rev()
                .find(|run| text(run, "status") != Some("queued"));
            assert_eq!(target, latest);
        } else {
            assert_eq!(target, None);
        }
        if let Some(marked) = last_to_mark(&runs) {
            assert!(!is_active(marked) && markable(marked), "{marked:?}");
            assert_ne!(text(marked, "status"), Some("queued"));
        }
        for run in &runs {
            assert_eq!(
                unheld(run),
                text(run, "status") == Some("queued") && run.get("queueHeld") != Some(&json!(true))
            );
            if continued(run) {
                assert!(matches!(text(run, "status"), Some("cancelled" | "failed")));
            }
        }
    }
}

#[test]
fn invariant_stop_marks_a_run_once_on_its_root_node() {
    let mut draw = Draw::new(0x5709_0006);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let Some(run) = runs.iter().find(|run| markable(run)) else {
            continue;
        };
        let run_id = text(run, "id").unwrap();
        let mut events = Vec::new();
        assert!(!marked_in(&events, run_id));
        events.push(stop_mark(
            signal,
            ID,
            Some(run_id),
            run,
            "Stopped by user",
            &iso(BASE),
        ));
        assert!(marked_in(&events, run_id));
        let mark = &events[0];
        assert_eq!(mark.node_id.as_deref(), text(run, "rootNodeId"));
        assert_eq!(
            text(&mark.payload, "id"),
            Some(signal(run_id, "interrupt-request").as_str())
        );
        assert_eq!(mark.payload["providerTurnId"], Value::Null);
        assert_eq!(text(&mark.payload, "message"), Some("Stopped by user"));
        // Another run's mark is not this one's.
        assert!(
            !runs
                .iter()
                .filter_map(|other| text(other, "id"))
                .filter(|other| *other != run_id)
                .any(|other| marked_in(&events, other))
        );
    }
}

#[test]
fn invariant_an_interrupt_selects_only_a_run_under_way() {
    let mut draw = Draw::new(0x5709_0007);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let requested = draw
            .pick(&[None, Some("r1"), Some("r3"), Some("r9")])
            .map(str::to_owned);
        let requested = requested.as_deref();
        let found = requested.and_then(|id| runs.iter().find(|run| text(run, "id") == Some(id)));
        match select_interrupt(ID, &runs, requested) {
            Selected::Run(run) => {
                assert!(is_active(run), "{run:?}");
                if requested.is_some() {
                    assert_eq!(text(run, "id"), requested);
                }
                // The latest run under way.
                assert_eq!(runs.iter().rfind(|run| is_active(run)), Some(run));
            }
            Selected::Queued => {
                assert_eq!(found.and_then(|run| text(run, "status")), Some("queued"))
            }
            Selected::Unchanged { run_id, status } => match run_id {
                Some(id) => {
                    let run = found.unwrap();
                    assert_eq!(text(run, "id"), Some(id.as_str()));
                    assert_eq!(text(run, "status"), Some(status.as_str()));
                    assert!(!is_active(run));
                }
                None => {
                    assert_eq!(status, "no_active_run");
                    assert!(requested.is_none() && !runs.iter().any(is_active));
                }
            },
            Selected::Refused(Refusal::Failed { name, .. }) => match found {
                None => assert_eq!(name, "ThreadManagementRunNotFoundError"),
                Some(run) => {
                    assert_eq!(name, "ThreadManagementThreadNotInterruptibleError");
                    assert!(is_active(run) || text(run, "status").is_none(), "{run:?}");
                }
            },
            Selected::Refused(other) => panic!("{other:?}"),
        }
    }
}

#[test]
fn invariant_a_stopped_threads_recovery_never_resumes_on_its_own() {
    let mut draw = Draw::new(0x5709_0008);
    for _ in 0..CASES {
        let mut thread = Thread::decode(STORED).unwrap();
        let stored = match draw.below(3) {
            0 => None,
            1 => Some(
                json!({ "runId": "r1", "resetAt": iso(BASE), "autoResume": true, "snooze": false }),
            ),
            _ => Some(
                json!({ "runId": "r1", "resetAt": iso(BASE), "autoResume": false, "snooze": false }),
            ),
        };
        if let Some(stored) = &stored {
            thread.set("limitRecovery", stored.clone());
        }
        let latest = map(json!({ "id": *draw.pick(&["r1", "r2"]), "status": "failed" }));
        let failure = map(json!({
            "class": *draw.pick(&["usage_limit", "provider_error"]),
            "resetAt": draw.pick(&[json!(iso(BASE)), json!(iso(BASE + 1_000)), json!("soon")]).clone(),
        }));
        let with_latest = draw.below(4) != 0;
        let before = thread.clone();
        let event = disarmed_recovery(
            &mut thread,
            with_latest.then_some(&latest),
            with_latest.then_some(&failure),
            "c1",
            &iso(BASE),
        )
        .unwrap();
        let Some(event) = event else {
            // Nothing changes when nothing is armed or the armed recovery is already off.
            assert_eq!(thread.get("limitRecovery"), before.get("limitRecovery"));
            continue;
        };
        assert_eq!(event.kind, "thread.metadata-updated");
        assert_eq!(event.provider_instance_id, None);
        let recovery = &event.payload["limitRecovery"];
        assert_eq!(recovery["autoResume"], json!(false), "{recovery}");
        assert_eq!(recovery["requestId"], json!("c1"), "{recovery}");
        // The recovery kept is the stored one unless the latest run stopped on a newer limit.
        let newer = with_latest
            && text(&failure, "class") == Some("usage_limit")
            && text(&failure, "resetAt") != Some("soon");
        if !newer {
            assert_eq!(recovery["runId"], stored.as_ref().unwrap()["runId"]);
        }
    }
}

/// A run under way with its root node, provider thread and one of its provider turns.
fn target_records(draw: &mut Draw) -> (Map<String, Value>, Map<String, Value>, Map<String, Value>) {
    let run = map(json!({
        "id": "r2", "threadId": ID, "ordinal": 2,
        "status": *draw.pick(&["starting", "running", "waiting", "completed"]),
        "providerInstanceId": "codex", "rootNodeId": "n2", "providerThreadId": "pt1",
        "activeAttemptId": "a2", "delegatedCompletion": { "parentRunId": "r0" },
    }));
    let mut root = map(json!({ "id": "n2", "runId": "r2", "status": "running" }));
    if draw.below(2) == 0 {
        root.insert("checkpointScopeId".into(), json!("scope1"));
    }
    let provider_thread = map(json!({
        "id": "pt1", "status": *draw.pick(&["active", "idle"]), "lastRunOrdinal": *draw.pick(&[1, 2]),
        "providerSessionId": draw.pick(&[json!("s1"), json!("s2"), Value::Null]).clone(),
        "driver": "codex",
    }));
    (run, root, provider_thread)
}

#[test]
fn invariant_an_interrupt_before_start_settles_the_run_its_attempt_and_root_node() {
    let mut draw = Draw::new(0x5709_0009);
    for _ in 0..CASES {
        let (run, root, provider_thread) = target_records(&mut draw);
        let now = iso(BASE);
        let target = Target {
            signal,
            thread_id: ID,
            run: &run,
            root: &root,
            provider_thread: &provider_thread,
            now: &now,
        };
        if target.interruptible().is_err() {
            assert!(!is_active(&run));
            continue;
        }
        let request = target.request(None, "Stopped by user");
        let attempt = map(json!({ "id": "a2", "runId": "r2", "status": "pending" }));
        let with_attempt = draw.below(4) != 0;
        let decided = target.before_start(with_attempt.then_some(&attempt), request);
        let Ok(events) = decided else {
            assert!(!with_attempt);
            continue;
        };
        assert_eq!(
            kinds(&events),
            [
                "turn-item.updated",
                "turn-item.updated",
                "run-attempt.updated",
                "node.updated",
                "run.updated"
            ]
        );
        // The result answers the request, and everything the run started ends interrupted.
        assert_eq!(events[1].payload["parentItemId"], events[0].payload["id"]);
        for event in &events[1..] {
            assert_eq!(text(&event.payload, "status"), Some("interrupted"));
            assert_eq!(event.run_id.as_deref(), Some("r2"));
            assert_eq!(event.node_id.as_deref(), Some("n2"));
        }
        let plan = target.before_start_plan(events);
        let (cancelled, _) = plan.cancel_unsettled.unwrap();
        assert_eq!(cancelled, ["provider-turn.start", "provider-turn.restart"]);
        assert!(plan.effects.is_empty());
    }
}

#[test]
fn invariant_an_interrupt_asks_only_a_live_session_and_a_stop_needs_one() {
    let mut draw = Draw::new(0x5709_000A);
    for _ in 0..CASES {
        let (run, root, provider_thread) = target_records(&mut draw);
        let now = iso(BASE);
        let target = Target {
            signal,
            thread_id: ID,
            run: &run,
            root: &root,
            provider_thread: &provider_thread,
            now: &now,
        };
        let stop = draw.below(2) == 0;
        let live: HashSet<String> = ["s1".to_owned()].into();
        let session = text(&provider_thread, "providerSessionId");
        match target.session(stop, &live) {
            Err(Refusal::Dispatch(_)) => assert!(stop && session.is_none()),
            Ok(Some(id)) => {
                assert_eq!(id, "s1");
                let turn = map(json!({ "id": "turn2", "status": "running" }));
                let effect = target.interrupt_effect("c1", id, &turn, stop);
                assert_eq!(effect.id, "effect:c1:provider-turn.interrupt:turn2");
                // An explicit interrupt names the run it expects; a Stop takes what runs and names
                // the run it reached, for the settle after it.
                let (named, unnamed) = if stop {
                    ("stoppedRunId", "expectedRunId")
                } else {
                    ("expectedRunId", "stoppedRunId")
                };
                assert_eq!(effect.request[named].as_str(), text(&run, "id"));
                assert_eq!(effect.request.get(unnamed), None);
            }
            Ok(None) => assert!(session != Some("s1") && !(stop && session.is_none())),
            Err(other) => panic!("{other:?}"),
        }
        // The turn an interrupt reaches is the latest that runs, or the latest at all while the
        // run runs or leaves background work.
        let turns: Vec<Map<String, Value>> = (0..draw.below(4))
            .map(|index| map(json!({ "id": format!("turn{index}"), "status": *draw.pick(&["running", "completed"]) })))
            .collect();
        let background = draw.below(2) == 0;
        let reached = current_turn(turns.clone(), &run, background);
        let any = text(&run, "status") == Some("running") || background;
        let expected = turns
            .iter()
            .rev()
            .find(|turn| any || text(turn, "status") == Some("running"))
            .cloned();
        assert_eq!(reached, expected);
    }
}

#[test]
fn invariant_a_run_settled_by_stop_leaves_nothing_of_its_own_open_but_delegated_tasks() {
    let mut draw = Draw::new(0x5709_000B);
    for _ in 0..CASES {
        let (mut run, root, provider_thread) = target_records(&mut draw);
        run.insert("status".into(), json!("running"));
        let attempt = map(json!({
            "id": *draw.pick(&["a2", "a1"]), "runId": "r2",
            "status": *draw.pick(&["running", "pending", "completed"]),
        }));
        if !settles(&run, &attempt) {
            assert!(
                text(&attempt, "id") != Some("a2") || text(&attempt, "status") == Some("pending")
            );
            continue;
        }
        let turn = map(json!({ "id": "turn2", "status": *draw.pick(&["running", "completed"]) }));
        let mut nodes = Vec::new();
        let mut subagents = Vec::new();
        let mut delegated = HashSet::new();
        for index in 0..draw.below(5) {
            let id = format!("sub{index}");
            nodes.push(map(
                json!({ "id": id, "runId": "r2", "status": *draw.pick(OPEN) }),
            ));
            match draw.below(3) {
                0 => {
                    delegated.insert(id);
                }
                1 => subagents.push(map(json!({
                    "id": id, "threadId": ID, "status": *draw.pick(&["running", "completed"]),
                    "driver": "codex",
                }))),
                _ => {}
            }
        }
        let open = Open {
            messages: (0..draw.below(3))
                .map(|index| map(json!({ "id": format!("m{index}"), "streaming": true })))
                .collect(),
            subagents,
            delegated: delegated.clone(),
            nodes,
            items: (0..draw.below(3))
                .map(|index| map(json!({ "id": format!("i{index}"), "status": "running", "streaming": true })))
                .collect(),
            requests: (0..draw.below(3))
                .map(|index| map(json!({ "id": format!("q{index}"), "status": "pending" })))
                .collect(),
        };
        let now = iso(BASE);
        let mut events = Vec::new();
        let mut effects = Vec::new();
        settle_interrupted(
            &Settling {
                signal,
                thread_id: ID,
                run: &run,
                root: &root,
                provider_turn: &turn,
                provider_thread: &provider_thread,
                reason: "Stopped by user",
                now: &now,
            },
            &attempt,
            open,
            &mut events,
            &mut effects,
        );
        for event in &events {
            match event.kind {
                "message.updated" => assert_eq!(event.payload["streaming"], json!(false)),
                "provider-thread.updated" => {
                    assert_eq!(text(&event.payload, "status"), Some("idle"));
                }
                "runtime-request.updated" => {
                    assert_eq!(text(&event.payload, "status"), Some("cancelled"));
                    assert_eq!(event.payload["responseCapability"]["type"], "not_resumable");
                }
                "node.updated" => {
                    let id = event.node_id.as_deref().unwrap_or_default();
                    assert!(!delegated.contains(id), "{id} is a delegated task's");
                    assert_eq!(text(&event.payload, "status"), Some("interrupted"));
                }
                _ => assert_eq!(
                    text(&event.payload, "status"),
                    Some("interrupted"),
                    "{event:?}"
                ),
            }
        }
        // Each node ends once.
        let nodes: Vec<_> = events
            .iter()
            .filter(|event| event.kind == "node.updated")
            .map(|event| event.node_id.clone())
            .collect();
        assert_eq!(nodes.len(), nodes.iter().collect::<HashSet<_>>().len());
        let (result, finished) = (&events[events.len() - 2], &events[events.len() - 1]);
        assert_eq!(text(&result.payload, "type"), Some("run_interrupt_result"));
        assert_eq!(result.payload["ordinal"], json!(298));
        assert_eq!(finished.kind, "run.updated");
        assert!(!finished.payload.contains_key("delegatedCompletion"));
        assert_eq!(
            effects.len(),
            usize::from(root.contains_key("checkpointScopeId"))
        );
    }
}

#[test]
fn invariant_background_work_ends_only_up_to_the_stopped_run_and_off_live_sessions() {
    let mut draw = Draw::new(0x5709_000C);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let provider_threads: Vec<Map<String, Value>> = ["pt1", "pt2"]
            .iter()
            .map(|id| {
                map(json!({
                    "id": id, "status": *draw.pick(&["active", "idle"]),
                    "lastRunOrdinal": draw.below(8),
                    "providerSessionId": *draw.pick(&["s1", "s2"]),
                    "pendingBackgroundTasks": if draw.below(2) == 0 { json!([]) } else { json!(["task"]) },
                }))
            })
            .collect();
        let live: HashSet<String> = if draw.below(2) == 0 {
            ["s1".to_owned()].into()
        } else {
            HashSet::new()
        };
        let stopped = *draw.pick(&[None, Some("pt1"), Some("pt2")]);
        let through = draw.below(8) as i64;
        let items: Vec<Map<String, Value>> = (0..draw.below(6))
            .map(|index| {
                map(json!({
                    "id": format!("i{index}"),
                    "runId": format!("r{}", 1 + draw.below(8)),
                    "providerThreadId": draw.pick(&[json!("pt1"), json!("pt2"), Value::Null]).clone(),
                    "type": *draw.pick(&["command_execution", "dynamic_tool", "subagent"]),
                    "status": *draw.pick(OPEN),
                }))
            })
            .collect();
        let now = iso(BASE);
        let background = Background {
            thread_id: ID,
            runs: &runs,
            provider_threads: &provider_threads,
            stopped_provider_thread: stopped,
            through_ordinal: through,
            live_sessions: &live,
            now: &now,
        };
        let live_thread = |id: Option<&str>| {
            provider_threads
                .iter()
                .find(|thread| text(thread, "id") == id)
                .and_then(|thread| text(thread, "providerSessionId"))
                .is_some_and(|session| live.contains(session))
        };
        let ended = interrupted_work(&background, items.clone());
        for event in &ended {
            assert_eq!(text(&event.payload, "status"), Some("interrupted"));
            let run = runs
                .iter()
                .find(|run| text(run, "id") == event.run_id.as_deref());
            assert!(
                run.is_none_or(|run| text(run, "status") != Some("rolled_back")
                    && run["ordinal"].as_i64() <= Some(through))
            );
            let thread = text(&event.payload, "providerThreadId");
            assert!(thread.is_none() || thread == stopped || !live_thread(thread));
        }
        // What is left open is another run's, or a live session's.
        let ended_ids: HashSet<_> = ended
            .iter()
            .filter_map(|event| text(&event.payload, "id"))
            .collect();
        for item in items
            .iter()
            .filter(|item| !ended_ids.contains(text(item, "id").unwrap()))
        {
            let run = runs
                .iter()
                .find(|run| text(run, "id") == text(item, "runId"));
            let thread = text(item, "providerThreadId");
            assert!(
                run.is_some_and(|run| text(run, "status") == Some("rolled_back")
                    || run["ordinal"].as_i64() > Some(through))
                    || (thread.is_some() && thread != stopped && live_thread(thread)),
                "{item:?}"
            );
        }
        for event in cleared_tasks(&background) {
            assert_eq!(event.payload["pendingBackgroundTasks"], json!([]));
            let id = text(&event.payload, "id");
            assert!(id == stopped || !live_thread(id), "{event:?}");
        }
    }
}

#[test]
fn invariant_a_background_settle_leaves_a_run_restarted_on_another_attempt_and_newer_work() {
    let mut draw = Draw::new(0x5709_000D);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let run_id = *draw.pick(&[None, Some("r1"), Some("r2"), Some("r9")]);
        let attempt = *draw.pick(&["a1", "a2", "a7"]);
        match stopped_run(&runs, run_id, attempt) {
            Some(stopped) => {
                assert_eq!(text(stopped, "id"), run_id);
                assert!(!is_active(stopped) || text(stopped, "activeAttemptId") == Some(attempt));
                let newer = newer_started(&runs, stopped);
                assert_eq!(
                    newer,
                    runs.iter()
                        .any(|run| run["ordinal"].as_i64() > stopped["ordinal"].as_i64()
                            && text(run, "status") != Some("queued")
                            && (is_active(run) || text(run, "startedAt").is_some()))
                );
                // The settle goes up to a later run only when Stop reached that one and it ended.
                let named = *draw.pick(&[None, Some("r1"), Some("r3"), Some("r9")]);
                let reached = reached_run(&runs, named, stopped);
                if text(reached, "id") == text(stopped, "id") {
                    assert!(runs.iter().all(|run| text(run, "id") != named
                        || is_active(run)
                        || run["ordinal"].as_i64() <= stopped["ordinal"].as_i64()));
                } else {
                    assert_eq!(text(reached, "id"), named);
                    assert!(!is_active(reached));
                    assert!(reached["ordinal"].as_i64() > stopped["ordinal"].as_i64());
                }
            }
            None => assert!(
                runs.iter()
                    .find(|run| run_id.is_some() && text(run, "id") == run_id)
                    .is_none_or(
                        |run| is_active(run) && text(run, "activeAttemptId") != Some(attempt)
                    )
            ),
        }
        // Background work is the stopped run's only while it is the latest that is not queued.
        if let Some(run) = runs.first() {
            let latest = runs
                .iter()
                .rev()
                .find(|run| text(run, "status") != Some("queued"));
            assert_eq!(
                has_background(&runs, run, true),
                latest.is_some_and(|latest| text(latest, "id") == text(run, "id"))
            );
            assert!(!has_background(&runs, run, false));
        }
    }
}
