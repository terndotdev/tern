//! Invariants for `turns::admit`: a thread takes a message only while it stands for one, a
//! delegated wake reports only its cohort's open delivery, a queued report never parks for or
//! restarts a turn it cannot steer as it runs, a message records its visit and wakes the thread
//! in order, a prepared handoff is taken only while it fits the run, and a switch or a fresh
//! session releases each live session once, never the one the run goes to.

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::plan::Refusal;
use crate::threads::work::BoundSession;
use crate::turns::admit::{
    COMPLETION_SENDER, FRESH_ENDS_BACKGROUND, FRESH_OVER_FORK, Join, PreparedFork, PreparedImport,
    PreparedSwitch, Sender, completion, completion_sender, detaches, explicit, fork_handoff,
    fresh_candidates, fresh_over_fork, fresh_releases, held, import_handoff, join, length,
    open_delivery, queue_position, releases, reused, selection_event, sourceless, standing,
    steering, switch_handoff, switch_releases, visit_and_wake, waits,
};
use crate::turns::begin::{Destination, destination};
use crate::turns::intake::{MAX_INPUT_CHARS, Steer};
use crate::turns::steer::Policy;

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
];
const SESSION_STATUSES: &[&str] = &["ready", "running", "stopped", "error"];
const INSTANCES: &[&str] = &["codex", "claude", "gemini"];

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

fn not_applied(what: &str) -> Refusal {
    Refusal::NotApplied(what.to_owned())
}

fn maybe<T>(draw: &mut Draw, make: impl FnOnce(&mut Draw) -> T) -> Option<T> {
    (draw.below(2) == 0).then(|| make(draw))
}

/// A thread somewhere in a family: a root, a fork of a run or of a thread, a side chat, a
/// subagent's thread or another child; deleted, archived or imported now and then.
fn family_thread(draw: &mut Draw) -> Thread {
    let mut thread = Thread::decode(STORED).unwrap();
    let relationship = *draw.pick(&[None, Some("fork"), Some("subagent"), Some("child")]);
    let mut lineage = json!({ "parentThreadId": null, "relationshipToParent": relationship });
    if draw.below(2) == 0 {
        lineage["sideChat"] = json!(draw.below(2) == 0);
    }
    thread.set("lineage", lineage);
    match draw.below(4) {
        0 => thread.set("forkedFrom", json!({ "type": "run", "runId": "r1" })),
        1 => thread.set("forkedFrom", json!({ "type": "thread", "threadId": "t0" })),
        _ => {}
    }
    if draw.below(8) == 0 {
        thread.set("deletedAt", json!(iso(BASE)));
    }
    if draw.below(8) == 0 {
        thread.set("archivedAt", json!(iso(BASE)));
    }
    match draw.below(6) {
        0 => thread.set("historyOrigin", json!("v1_import")),
        1 => thread.set("historyOrigin", json!("provider_session")),
        _ => {}
    }
    thread
}

#[test]
fn invariant_a_thread_takes_a_message_only_while_it_stands_for_one() {
    let mut draw = Draw::new(0xAD31_0001);
    for _ in 0..CASES {
        let thread = family_thread(&mut draw);
        let delegated_task_thread = draw.below(2) == 0;
        let lineage = thread.get("lineage").cloned().unwrap();
        let relationship = lineage["relationshipToParent"].as_str();
        let decided = standing(&thread, delegated_task_thread);
        if thread.deleted() || thread.archived() {
            assert_eq!(
                decided,
                Err(not_applied("a message to a deleted or archived thread")),
                "{lineage}"
            );
            continue;
        }
        if thread
            .text("historyOrigin")
            .is_some_and(|origin| origin != "v1_import")
        {
            assert!(
                matches!(&decided, Err(Refusal::NotApplied(what)) if what.contains("imported")),
                "{decided:?}"
            );
            continue;
        }
        let standing = decided.unwrap();
        assert!(!standing.side_chat || standing.run_fork, "{lineage}");
        assert!(
            !standing.run_fork || relationship == Some("fork"),
            "only a fork is a fork: {lineage}"
        );
        assert_eq!(
            standing.delegated_child,
            relationship == Some("subagent") && delegated_task_thread,
            "{lineage}"
        );
        assert_eq!(
            standing.parented,
            relationship.is_some() || thread.has("forkedFrom"),
            "{lineage}"
        );
        // An unauthorized follow-up is refused before anything else, and a thread takes a message when it is
        // a root, a fork of a run, a side chat or a delegated task's thread.
        assert!(
            matches!(standing.admits(true), Err(Refusal::Dispatch(what)) if what.contains("follow-up"))
        );
        assert_eq!(
            standing.admits(false).is_ok(),
            !standing.parented || standing.run_fork || standing.delegated_child,
            "{lineage}"
        );
    }
}

#[test]
fn invariant_a_delegated_wake_reports_only_its_cohorts_open_delivery() {
    let mut draw = Draw::new(0xAD31_0002);
    for _ in 0..CASES {
        let created_by = *draw.pick(&["agent", "user", "system"]);
        let source = *draw.pick(&["server", "mcp", "web"]);
        let queue = draw.below(2) == 0;
        assert_eq!(
            completion_sender(created_by, source, queue).is_ok(),
            created_by == "agent" && source == "server" && queue
        );
        if let Err(refusal) = completion_sender(created_by, source, queue) {
            assert_eq!(refusal, Refusal::Dispatch(COMPLETION_SENDER.to_owned()));
        }

        let generation = draw.below(3) as i64;
        let requested = json!({ "parentRunId": "r1", "generation": generation });
        let disposition = *draw.pick(&["open", "closed"]);
        let delivered_generation = *draw.pick(&[generation, generation + 1]);
        let message_id = *draw.pick(&["m1", "m2"]);
        let task_ids = json!(["task-1", 7, "task-2", null, "task-3"]);
        let delivery = match draw.below(4) {
            0 => json!("not an object"),
            _ => json!({
                "generation": delivered_generation,
                "messageId": message_id,
                "taskIds": task_ids,
            }),
        };
        let parent = maybe(&mut draw, |_| {
            map(json!({
                "id": "r1",
                "delegatedCompletion": { "disposition": disposition, "delivery": delivery },
            }))
        });
        let open = open_delivery(parent.as_ref(), &requested, "m1");
        let expected = parent.is_some()
            && disposition == "open"
            && delivery.is_object()
            && delivered_generation == generation
            && message_id == "m1";
        assert_eq!(open.is_some(), expected, "{parent:?}");
        if let Some(delivery) = open {
            let (record, ids) = completion(&requested, delivery);
            // The tasks it reports are the delivery's, in order, ids only.
            assert_eq!(ids, ["task-1", "task-2", "task-3"]);
            assert_eq!(record["taskIds"], json!(ids));
            assert_eq!(record["generation"], json!(generation));
            assert_eq!(record["parentRunId"], json!("r1"));
        }
    }
}

#[test]
fn invariant_a_message_holds_at_most_its_limit_in_utf16_units() {
    let mut draw = Draw::new(0xAD31_0003);
    for _ in 0..100 {
        let mut text = "a".repeat(MAX_INPUT_CHARS - 4);
        for _ in 0..draw.below(5) {
            text.push_str(draw.pick(&["b", "한", "😀"]));
        }
        let units = text.encode_utf16().count();
        match length(&text) {
            Ok(()) => assert!(units <= MAX_INPUT_CHARS, "{units}"),
            Err(Refusal::Dispatch(message)) => {
                assert!(units > MAX_INPUT_CHARS, "{units}");
                assert!(message.contains(&units.to_string()), "{message}");
            }
            Err(other) => panic!("{other:?}"),
        }
    }
}

fn run(id: &str, status: &str) -> Map<String, Value> {
    map(json!({ "id": id, "status": status }))
}

#[test]
fn invariant_an_explicit_steer_joins_only_a_run_it_can_still_reach() {
    let mut draw = Draw::new(0xAD31_0004);
    for _ in 0..CASES {
        let runs: Vec<_> = (0..1 + draw.below(4))
            .map(|ordinal| run(&format!("r{ordinal}"), draw.pick(STATUSES)))
            .collect();
        let intent = *draw.pick(&[None, Some("auto"), Some("steer"), Some("restart")]);
        let restart = draw.below(2) == 0;
        let target = format!("r{}", draw.below(5));
        let named = maybe(&mut draw, |_| (restart, target.clone()));
        let decided = explicit(&runs, intent, named.as_ref());
        let found = runs.iter().find(|run| text(run, "id") == Some(&target));
        match (intent, &named) {
            (Some(_), _) | (None, None) => assert_eq!(decided, Ok(None)),
            (None, Some(_)) => match found {
                None => assert_eq!(
                    decided,
                    Err(Refusal::Dispatch(format!(
                        "Target run {target} was not found."
                    )))
                ),
                Some(found) => {
                    let status = text(found, "status").unwrap();
                    let active = matches!(status, "preparing" | "starting" | "running" | "waiting");
                    let late = status == "completed" || (restart && !active);
                    let joined = decided.unwrap();
                    assert_eq!(joined.is_none(), late, "{status} {restart}");
                    if let Some((how, run)) = joined {
                        assert_eq!(how, if restart { "restart" } else { "steer" });
                        assert_eq!(text(run, "id"), Some(target.as_str()));
                    }
                }
            },
        }

        // A delivery intent joins the active run; without one a queued report joins it to
        // queue, and else the explicit steer decides.
        let active = maybe(&mut draw, |_| run("ra", "running"));
        let report = draw.below(2) == 0;
        let fallback = run("rx", "running");
        let explicit = maybe(&mut draw, |_| ("steer", &fallback));
        let joined = steering(intent, active.as_ref(), report, explicit);
        let id = joined.map(|(how, run)| (how, text(run, "id").unwrap()));
        let expected = match (intent, &active) {
            (Some(intent), Some(_)) => Some((intent, "ra")),
            (None, Some(_)) if report => Some(("queue", "ra")),
            _ => explicit.map(|(how, _)| (how, "rx")),
        };
        assert_eq!(id, expected);
    }
}

#[test]
fn invariant_a_queued_report_never_parks_for_or_restarts_a_turn_it_cannot_steer() {
    let mut draw = Draw::new(0xAD31_0005);
    let target = run("r1", "running");
    for _ in 0..CASES {
        let intent = *draw.pick(&["queue", "auto", "steer", "restart"]);
        let policy = *draw.pick(&[Policy::Active, Policy::Restart]);
        let changed = draw.below(2) == 0;
        let refusal = Refusal::Dispatch("The turn cannot take it.".to_owned());
        let steer = match draw.below(4) {
            0 => Ok(Steer::Queue),
            1 => Ok(Steer::Park),
            2 => Ok(Steer::Restart {
                selection_changed: changed,
                policy,
            }),
            _ => Err(refusal.clone()),
        };
        let joined = join(intent, &target, steer.clone());
        let queue = Ok(Join::default());
        match (intent, steer) {
            (_, Ok(Steer::Queue)) => assert_eq!(joined, queue),
            ("queue", Ok(Steer::Park) | Err(_)) => assert_eq!(joined, queue),
            ("queue", Ok(Steer::Restart { policy, .. })) if policy != Policy::Active => {
                assert_eq!(joined, queue);
            }
            (_, Ok(Steer::Park)) => assert_eq!(
                joined,
                Ok(Join {
                    park_on: Some("r1".to_owned()),
                    ..Join::default()
                })
            ),
            (_, Ok(Steer::Restart { policy, .. })) => assert_eq!(
                joined,
                Ok(Join {
                    restart: Some((&target, policy)),
                    selection_changed: changed,
                    ..Join::default()
                })
            ),
            (_, Err(_)) => assert_eq!(joined, Err(refusal)),
        }
        // A queued report restarts nothing but a turn it steers as it runs.
        if intent == "queue"
            && let Ok(Join {
                restart: Some((_, policy)),
                ..
            }) = joined
        {
            assert_eq!(policy, Policy::Active);
        }
    }
}

#[test]
fn invariant_a_queued_report_comes_from_another_threads_agent() {
    let mut draw = Draw::new(0xAD31_0006);
    for _ in 0..CASES {
        let sender = Sender {
            created_by: draw.pick(&["agent", "user", "system"]),
            creation_source: draw.pick(&["mcp", "web", "mobile", "server"]),
            sender_thread_id: *draw.pick(&[None, Some(ID), Some("t2")]),
            explicit_queue: draw.below(2) == 0,
            scheduled: draw.below(3) == 0,
            explicit_steer: draw.below(3) == 0,
            fresh_context: draw.below(3) == 0,
        };
        if sender.queued_report(ID) {
            assert!(sender.agent_sent() && sender.explicit_queue, "{sender:?}");
            assert_ne!(sender.sender_thread_id, Some(ID), "{sender:?}");
            assert!(!sender.scheduled && !sender.explicit_steer && !sender.fresh_context);
        }
        if sender.agent_sent() {
            assert!(sender.created_by == "agent" && sender.sender_thread_id.is_some());
        }
        assert_eq!(
            sender.person(),
            sender.created_by == "user"
                && matches!(sender.creation_source, "web" | "mobile")
                && !sender.scheduled,
            "{sender:?}"
        );
        assert!(!(sender.person() && sender.agent_sent()));
    }
}

#[test]
fn invariant_a_message_records_its_visit_and_wakes_the_thread_in_order() {
    let mut draw = Draw::new(0xAD31_0007);
    let now = BASE + 120_000;
    for _ in 0..CASES {
        let mut thread = Thread::decode(STORED).unwrap();
        if draw.below(2) == 0 {
            thread.set("lastVisitedAt", json!(iso(BASE)));
        }
        let settled = *draw.pick(&[None, Some("active"), Some("settled")]);
        if let Some(settled) = settled {
            thread.set("settledOverride", json!(settled));
            thread.set("settledAt", json!(iso(BASE)));
            thread.set("unsettledAt", json!(iso(BASE - 1_000)));
        }
        let snoozed = draw.below(2) == 0;
        if snoozed {
            thread.set("snoozedUntil", json!(iso(BASE + 600_000)));
            thread.set("snoozedAt", json!(iso(BASE)));
        }
        let visited_before = thread.has("lastVisitedAt");
        let visits = draw.below(2) == 0;
        let automatic = draw.below(2) == 0;
        let events = visit_and_wake(&mut thread, ID, visits, automatic, now).unwrap();
        let mut expected = Vec::new();
        if !visited_before && visits {
            expected.push("thread.metadata-updated");
        }
        if settled.is_some() {
            expected.push("thread.unsettled");
        }
        if snoozed && !automatic {
            expected.push("thread.unsnoozed");
        }
        let kinds: Vec<_> = events.iter().map(|event| event.kind).collect();
        assert_eq!(kinds, expected);
        for event in &events {
            assert_eq!(event.thread_id, ID);
            assert_eq!(event.occurred_at, iso(now));
            assert_eq!(event.thread.as_ref(), Some(&event.payload));
        }
        // The last event carries the thread as it now is.
        if let Some(last) = events.last() {
            assert_eq!(Some(&last.payload), thread.encode().ok().as_ref());
        }
        if !visited_before && visits {
            // A completion in the same millisecond is still unread.
            assert_eq!(thread.text("lastVisitedAt"), Some(iso(now - 1).as_str()));
        }
        if settled.is_some() {
            assert!(!thread.has("settledOverride") && !thread.has("settledAt"));
            let unsettled = if settled == Some("active") {
                iso(BASE - 1_000)
            } else {
                iso(now)
            };
            assert_eq!(thread.text("unsettledAt"), Some(unsettled.as_str()));
        }
        assert_eq!(thread.has("snoozedUntil"), snoozed && automatic);
    }
}

#[test]
fn invariant_a_changed_selection_moves_the_thread_to_it() {
    let mut draw = Draw::new(0xAD31_0008);
    for _ in 0..CASES {
        let mut thread = Thread::decode(STORED).unwrap();
        let instance = *draw.pick(INSTANCES);
        let selection = json!({ "instanceId": instance, "model": "m" });
        let changed = draw.below(2) == 0;
        let at = iso(BASE);
        let event = selection_event(&mut thread, ID, changed, &selection, instance, &at).unwrap();
        assert_eq!(event.is_some(), changed);
        if let Some(event) = event {
            assert_eq!(event.kind, "thread.model-selection-updated");
            assert_eq!(event.provider_instance_id.as_deref(), Some(instance));
            assert_eq!(event.payload["modelSelection"], selection);
            assert_eq!(thread.provider_instance_id(), Some(instance));
        } else {
            assert_eq!(thread.provider_instance_id(), Some("codex"));
        }
    }
}

#[test]
fn invariant_a_persons_message_releases_every_held_run_and_queues_after_them_all() {
    let mut draw = Draw::new(0xAD31_0009);
    for _ in 0..CASES {
        let queued: Vec<_> = (0..draw.below(5))
            .map(|index| {
                let mut run = run(&format!("r{index}"), "queued");
                run.insert("ordinal".into(), json!(index as i64 + 1));
                if draw.below(2) == 0 {
                    run.insert("queuePosition".into(), json!(draw.below(9) as i64));
                }
                if draw.below(2) == 0 {
                    run.insert("queueHeld".into(), json!(draw.below(3) != 0));
                }
                run
            })
            .collect();
        let person = draw.below(2) == 0;
        let released = releases(ID, &queued, person, &iso(BASE));
        let held_runs: Vec<_> = queued.iter().filter(|run| held(run)).collect();
        assert_eq!(released.len(), if person { held_runs.len() } else { 0 });
        for (event, run) in released.iter().zip(&held_runs) {
            assert_eq!(event.kind, "run.updated");
            assert_eq!(event.run_id.as_deref(), text(run, "id"));
            assert_eq!(event.payload["queueHeld"], json!(false));
        }
        let position = queue_position(&queued);
        assert!(position >= 1);
        for run in &queued {
            let at = run
                .get("queuePosition")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| run["ordinal"].as_i64().unwrap());
            assert!(position > at, "{run:?}");
        }
    }
}

#[test]
fn invariant_only_a_message_that_starts_now_switches_or_continues_a_restart() {
    for case in 0..16 {
        let [switching, behind, prepares, restart] = [1, 2, 4, 8].map(|bit| case & bit != 0);
        let decided = waits(switching, behind, prepares, restart);
        let expected = if switching && (behind || prepares) {
            Err(not_applied("a provider switch for a message that waits"))
        } else if behind && restart {
            Err(not_applied("a restart continuation behind a run under way"))
        } else {
            Ok(())
        };
        assert_eq!(decided, expected, "{case:04b}");
    }
    for (fresh, pending) in [(false, false), (false, true), (true, false), (true, true)] {
        assert_eq!(
            fresh_over_fork(fresh, pending),
            if fresh && pending {
                Err(Refusal::Dispatch(FRESH_OVER_FORK.to_owned()))
            } else {
                Ok(())
            }
        );
    }
}

#[test]
fn invariant_a_prepared_handoff_is_taken_only_while_it_fits_the_run() {
    let mut draw = Draw::new(0xAD31_000A);
    for _ in 0..CASES {
        let ordinal = 2 + draw.below(3) as i64;
        let covered: Vec<String> = (0..draw.below(3)).map(|i| format!("r{i}")).collect();
        let target = *draw.pick(&["pt1", "pt2"]);

        let switch = maybe(&mut draw, |draw| PreparedSwitch {
            ordinal: 2 + draw.below(3) as i64,
            covered: (0..draw.below(3)).map(|i| format!("r{i}")).collect(),
            target: (*draw.pick(&["pt1", "pt2"])).to_owned(),
            transfer_id: json!("x1"),
            handoff: json!({ "id": "h1" }),
        });
        let covers = !covered.is_empty();
        let fits = switch
            .as_ref()
            .is_some_and(|switch| switch.matches(ordinal, &covered, target));
        match switch_handoff(switch.as_ref(), covers, ordinal, &covered, target) {
            Ok(None) => assert!(!covers),
            Ok(Some(taken)) => {
                assert!(covers && fits);
                assert_eq!(taken.ordinal, ordinal);
                assert_eq!(taken.covered, covered);
                assert_eq!(taken.target, target);
            }
            Err(refusal) => {
                assert!(covers && !fits);
                assert!(matches!(refusal, Refusal::NotApplied(what) if what.contains("switch")));
            }
        }

        let fork = maybe(&mut draw, |draw| PreparedFork {
            ordinal: 2 + draw.below(3) as i64,
            transfer_id: (*draw.pick(&["f1", "f2"])).to_owned(),
            target: "pt1".to_owned(),
            handoff: json!({ "id": "h2" }),
            native: draw.below(2) == 0,
            native_available: draw.below(2) == 0,
        });
        let decided = fork_handoff(fork.as_ref(), ordinal, "f1");
        match &fork {
            Some(fork) if fork.native && !fork.native_available => {
                assert_eq!(decided, Err(not_applied("a native fork")));
            }
            Some(fork) if fork.ordinal == ordinal && fork.transfer_id == "f1" => {
                assert_eq!(decided, Ok(fork));
            }
            _ => assert_eq!(
                decided,
                Err(not_applied(
                    "a fork whose source changed while its handoff was prepared"
                ))
            ),
        }

        let needs = draw.below(2) == 0;
        let import = maybe(&mut draw, |draw| PreparedImport {
            ordinal: 2 + draw.below(3) as i64,
            target: (*draw.pick(&["pt1", "pt2"])).to_owned(),
            handoff: json!({ "id": "h3" }),
        });
        let decided = import_handoff(needs, import.as_ref(), ordinal, target);
        match (needs, &import) {
            (false, _) => assert_eq!(decided, Ok(None)),
            (true, Some(import)) if import.ordinal == ordinal && import.target == target => {
                assert_eq!(decided, Ok(Some(import.handoff.clone())));
            }
            (true, _) => assert!(decided.is_err()),
        }

        // A side chat's fork without a source run needs the provider it came from.
        let side_chat = draw.below(2) == 0;
        let pending = maybe(&mut draw, |draw| {
            map(json!({
                "id": "f1",
                "sourcePoint": { "runId": *draw.pick(&[Value::Null, json!("r1")]) },
                "sourceProviderInstanceId": *draw.pick(&[Value::Null, json!("codex")]),
            }))
        });
        let without_source = side_chat
            && pending
                .as_ref()
                .is_some_and(|transfer| transfer["sourcePoint"]["runId"].is_null());
        match sourceless(side_chat, pending.as_ref()) {
            Ok(sourceless) => assert_eq!(sourceless, without_source),
            Err(refusal) => {
                assert!(without_source);
                assert!(pending.unwrap()["sourceProviderInstanceId"].is_null());
                assert_eq!(
                    refusal,
                    Refusal::Dispatch("Pending fork transfer f1 has no source provider.".into())
                );
            }
        }
    }
}

#[test]
fn invariant_a_run_reuses_a_provider_thread_only_on_the_selected_instance() {
    let mut draw = Draw::new(0xAD31_000B);
    for _ in 0..CASES {
        let on = *draw.pick(INSTANCES);
        let (_, stored) = destination(
            None,
            &Destination {
                instance: on,
                driver: "codex",
                thread_id: ID,
                ordinal: 1,
                now: &iso(BASE),
                switching: false,
                session: "s1",
                pending: "pt1",
            },
        );
        let mut stored = Some(stored);
        if draw.below(6) == 0
            && let Some(stored) = stored.as_mut()
        {
            stored.insert("unknownKey".into(), json!(true));
        }
        if draw.below(4) == 0 {
            stored = None;
        }
        let instance = *draw.pick(INSTANCES);
        let fresh = draw.below(2) == 0;
        let decided = reused(stored.as_ref(), instance, fresh);
        match &stored {
            None => assert_eq!(decided, Ok((None, false))),
            Some(stored) if stored.contains_key("unknownKey") => assert_eq!(
                decided,
                Err(not_applied(
                    "a provider thread Rust cannot write back exactly"
                ))
            ),
            Some(_) => {
                let (reused, changed) = decided.unwrap();
                assert_eq!(changed, on != instance);
                assert_eq!(reused.is_some(), on == instance && !fresh);
                if let Some(reused) = reused {
                    assert_eq!(text(&reused, "providerInstanceId"), Some(instance));
                }
            }
        }
    }
}

/// The sessions bound to a thread, each with its own id.
fn sessions(draw: &mut Draw) -> Vec<BoundSession> {
    (0..draw.below(6))
        .map(|index| BoundSession {
            id: format!("s{index}"),
            driver: "codex".to_owned(),
            provider_instance_id: (*draw.pick(INSTANCES)).to_owned(),
            status: (*draw.pick(SESSION_STATUSES)).to_owned(),
            switches_runtime_mode: false,
            hosts_many_threads: draw.below(2) == 0,
        })
        .collect()
}

fn live(session: &BoundSession) -> bool {
    session.status != "stopped" && session.status != "error"
}

#[test]
fn invariant_a_switch_or_fresh_session_releases_each_live_session_once_never_the_runs_own() {
    let mut draw = Draw::new(0xAD31_000C);
    for _ in 0..CASES {
        let bound = sessions(&mut draw);
        let instance = *draw.pick(INSTANCES);

        let background = draw.below(3) == 0;
        let switched = switch_releases(&bound, instance, background);
        assert!(!background || switched.is_empty());
        for session in &switched {
            assert!(live(session) && session.provider_instance_id != instance);
        }
        if !background {
            let expected = bound
                .iter()
                .filter(|session| live(session) && session.provider_instance_id != instance)
                .count();
            assert_eq!(switched.len(), expected);
        }

        let instance_changed = draw.below(2) == 0;
        let active_session = maybe(&mut draw, |draw| format!("s{}", draw.below(4)));
        let candidates = fresh_candidates(
            &bound,
            instance_changed,
            instance,
            active_session.as_deref(),
        );
        let mut ids: Vec<_> = candidates.iter().map(|session| &session.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), candidates.len(), "each session once");
        // A live session of another instance after a switch, or the active one when it hosts
        // one native thread: all of them, and nothing else.
        let releasable = |session: &BoundSession| {
            live(session)
                && ((instance_changed && session.provider_instance_id != instance)
                    || (active_session.as_deref() == Some(session.id.as_str())
                        && !session.hosts_many_threads))
        };
        assert!(candidates.iter().all(|session| releasable(session)));
        assert_eq!(
            candidates.len(),
            bound.iter().filter(|session| releasable(session)).count()
        );

        let ends_background = draw.below(3) == 0;
        let scheduled = draw.below(2) == 0;
        let new_session = maybe(&mut draw, |draw| format!("s{}", draw.below(4)));
        let released = fresh_releases(
            candidates.clone(),
            ends_background,
            scheduled,
            new_session.as_deref(),
        );
        match (ends_background, scheduled) {
            (true, false) => assert_eq!(
                released.map(|released| released.len()),
                Err(Refusal::Dispatch(FRESH_ENDS_BACKGROUND.to_owned()))
            ),
            (true, true) => assert!(released.unwrap().is_empty()),
            (false, _) => {
                let released = released.unwrap();
                let expected = candidates
                    .iter()
                    .filter(|session| new_session.as_deref() != Some(session.id.as_str()))
                    .count();
                assert_eq!(released.len(), expected);
                for session in &released {
                    assert_ne!(new_session.as_deref(), Some(session.id.as_str()));
                }
                let (events, effects) = detaches(ID, "c1", &released, &iso(BASE), "Fresh.");
                assert_eq!(events.len(), released.len());
                assert_eq!(effects.len(), released.len());
                for ((event, effect), session) in events.iter().zip(&effects).zip(&released) {
                    assert_eq!(event.kind, "provider-session.detached");
                    assert_eq!(event.payload["providerSessionId"], json!(session.id));
                    assert_eq!(effect.request["providerSessionId"], json!(session.id));
                    assert_eq!(effect.request["detail"], json!("Fresh."));
                }
            }
        }
    }
}

fn drawn_sender<'a>(draw: &mut Draw) -> Sender<'a> {
    Sender {
        created_by: draw.pick(&["agent", "user", "system"]),
        creation_source: draw.pick(&["mcp", "web", "mobile", "server"]),
        sender_thread_id: *draw.pick(&[None, Some(ID), Some("t2")]),
        explicit_queue: draw.below(2) == 0,
        scheduled: draw.below(3) == 0,
        explicit_steer: draw.below(3) == 0,
        fresh_context: draw.below(3) == 0,
    }
}

fn drawn_runs(draw: &mut Draw) -> Vec<Map<String, Value>> {
    (0..draw.below(5))
        .map(|n| {
            let mut run = map(json!({
                "id": format!("r{n}"),
                "ordinal": n + 1,
                "status": *draw.pick(STATUSES),
                "userMessageId": format!("m{n}"),
            }));
            if draw.below(2) == 0 {
                run.insert("queuePosition".into(), json!(draw.below(6)));
            }
            if draw.below(3) == 0 {
                run.insert("queueHeld".into(), json!(true));
            }
            run
        })
        .collect()
}

#[test]
fn invariant_a_message_continues_a_restarted_run_or_its_agents_own_turn_and_nothing_else() {
    use crate::turns::admit::continued_run;
    let mut draw = Draw::new(0xAD31_0101);
    for case in 0..CASES {
        let mut sender = drawn_sender(&mut draw);
        // Half the time an agent's explicit queue to its own thread, whose other parts decide.
        if draw.below(2) == 0 {
            (sender.created_by, sender.creation_source) = ("agent", "mcp");
            (sender.sender_thread_id, sender.explicit_queue) = (Some(ID), true);
        }
        let (queue, limited) = (draw.below(2) == 0, draw.below(2) == 0);
        let itself = sender.queues_for_itself(ID, queue, limited);
        assert_eq!(
            itself,
            sender.agent_sent()
                && sender.sender_thread_id == Some(ID)
                && sender.explicit_queue
                && queue
                && limited
                && !sender.scheduled
                && !sender.explicit_steer,
            "case {case}: {sender:?}"
        );
        let runs = drawn_runs(&mut draw);
        let active = runs.iter().find(|run| run["status"] == "running");
        let restart = maybe(&mut draw, |draw| format!("r{}", draw.below(6)));
        let continued = continued_run(&runs, restart.as_deref(), itself, active);
        match &restart {
            Some(source) => assert_eq!(
                continued.map(|run| &run["id"]),
                runs.iter()
                    .find(|run| run["id"] == source.as_str())
                    .map(|run| &run["id"]),
                "case {case}: a restart continues only the run it names"
            ),
            None if itself => assert_eq!(continued, active, "case {case}"),
            None => assert_eq!(continued, None, "case {case}"),
        }
    }
}

#[test]
fn invariant_only_an_ordinary_message_to_a_delegated_child_that_ran_needs_its_owner() {
    let mut draw = Draw::new(0xAD31_0102);
    for case in 0..CASES {
        let thread = family_thread(&mut draw);
        let Ok(lineage) = standing(&thread, draw.below(2) == 0) else {
            continue;
        };
        let (has_runs, completion) = (draw.below(2) == 0, draw.below(2) == 0);
        assert_eq!(
            lineage.needs_owner(has_runs, completion),
            lineage.delegated_child && has_runs && !completion,
            "case {case}: {lineage:?}"
        );
    }
}

#[test]
fn invariant_a_run_wakes_its_thread_asking_about_the_sender_only_for_an_agents_message() {
    use crate::turns::admit::{automatic_wake, wakes};
    let mut draw = Draw::new(0xAD31_0103);
    for case in 0..CASES {
        let sender = drawn_sender(&mut draw);
        let (restart, notification, completion, scheduled) = (
            draw.below(4) == 0,
            draw.below(4) == 0,
            draw.below(4) == 0,
            draw.below(4) == 0,
        );
        assert_eq!(
            automatic_wake(notification, completion, scheduled),
            notification || completion || scheduled,
            "case {case}"
        );
        let delegated = draw.below(2) == 0;
        let mut asked = false;
        let woken = wakes::<()>(restart, notification, completion, &sender, || {
            asked = true;
            Ok(delegated)
        })
        .unwrap();
        let decided_before = restart || notification || completion;
        assert_eq!(
            woken,
            decided_before || (sender.agent_sent() && delegated),
            "case {case}"
        );
        assert_eq!(
            asked,
            !decided_before && sender.agent_sent(),
            "case {case}: the delegation is read only when it decides"
        );
    }
}

#[test]
fn invariant_a_message_queues_behind_the_active_run_or_a_declined_retrys_source_unless_it_steers() {
    use crate::turns::admit::queue_behind;
    let mut draw = Draw::new(0xAD31_0104);
    for case in 0..CASES {
        let runs = drawn_runs(&mut draw);
        let active = runs.iter().find(|run| run["status"] == "running");
        let steers = draw.below(3) == 0;
        let declined = maybe(&mut draw, |draw| format!("r{}", draw.below(6)));
        let behind = queue_behind(steers, &runs, active, declined.as_deref());
        let expected = if steers {
            None
        } else {
            active.or_else(|| {
                declined
                    .as_deref()
                    .and_then(|source| runs.iter().find(|run| run["id"] == source))
            })
        };
        assert_eq!(behind, expected, "case {case}");
    }
}

#[test]
fn invariant_a_retried_steer_queues_after_earlier_runs_and_moves_later_ones_back_one_place() {
    use crate::turns::admit::{retry_position, shifted_behind};
    let mut draw = Draw::new(0xAD31_0105);
    for case in 0..CASES {
        let queued = drawn_runs(&mut draw);
        let after = draw.below(6) as i64;
        let earlier: std::collections::HashSet<String> = (0..draw.below(3))
            .map(|_| format!("m{}", draw.below(5)))
            .collect();
        let position = retry_position(&queued, after, &earlier);
        let place = |run: &Map<String, Value>| {
            run.get("queuePosition")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| run["ordinal"].as_i64().unwrap_or(0))
        };
        let before: Vec<&Map<String, Value>> = queued
            .iter()
            .filter(|run| {
                run["ordinal"]
                    .as_i64()
                    .is_some_and(|ordinal| ordinal <= after)
                    || earlier.contains(run["userMessageId"].as_str().unwrap_or_default())
            })
            .collect();
        assert_eq!(
            position,
            before.iter().map(|run| place(run)).max().unwrap_or(0) + 1,
            "case {case}"
        );
        assert!(
            before.iter().all(|run| place(run) < position),
            "case {case}"
        );

        let released = draw.below(2) == 0;
        let events = shifted_behind(ID, &queued, position, released, &iso(BASE));
        let moved: Vec<&Map<String, Value>> =
            queued.iter().filter(|run| place(run) >= position).collect();
        assert_eq!(events.len(), moved.len(), "case {case}");
        for (event, run) in events.iter().zip(moved) {
            assert_eq!(event.kind, "run.updated", "case {case}");
            assert_eq!(event.payload["id"], run["id"], "case {case}");
            assert_eq!(
                event.payload["queuePosition"],
                json!(place(run) + 1),
                "case {case}"
            );
            let held_after = event.payload.get("queueHeld") == Some(&json!(true));
            assert_eq!(held_after, held(run) && !released, "case {case}");
        }
    }
}
