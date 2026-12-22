//! Invariants for `threads::launch`: a launch reuses only an empty active thread of its project
//! and claims it by its time alone, takes a recorded thread only while it is still the project's,
//! records a refused internal command's reason unless own mode does not apply it, refuses an
//! agent's first message only above the launch's modes, prepares only a waiting run or a first
//! launch without a message, and releases a run only while it waits with all its records.

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::dispatch::Receipt;
use crate::threads::launch::{
    Launched, ReleaseReads, claim_empty, claim_step, claimed_thread, initial_message_command,
    launched_answer, mode_limit_failure, receipt_thread, recorded_thread, rejection, release,
    replayed, reusable, scratch_root_refusal, target, uploads_refusal,
};
use crate::threads::plan::Refusal;
use crate::turns::intake::{INTERACTION_MODES, Limit, RUNTIME_MODES};

const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
/// 2026-12-02T08:00:00.000Z, after the thread was created.
const BASE: i64 = 1_796_198_400_000;
const PROJECTS: &[&str] = &["p1", "p2"];

fn thread(draw: &mut Draw) -> Thread {
    let mut thread = Thread::decode(STORED).expect("the stored thread decodes");
    thread.set("projectId", json!(*draw.pick(PROJECTS)));
    if draw.below(3) == 0 {
        thread.set("archivedAt", json!("2026-12-02T07:58:00.000Z"));
    }
    if draw.below(3) == 0 {
        thread.set("deletedAt", json!("2026-12-02T07:59:00.000Z"));
    }
    thread.set("runtimeMode", json!(*draw.pick(RUNTIME_MODES)));
    thread.set("interactionMode", json!(*draw.pick(INTERACTION_MODES)));
    thread
}

/// The thread a store read returns: none, one Rust cannot write back, or a readable one.
fn stored(draw: &mut Draw) -> Option<Result<Thread, Unreadable>> {
    match draw.below(6) {
        0 => None,
        1 => Some(Err(Unreadable)),
        _ => Some(Ok(thread(draw))),
    }
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[test]
fn invariant_a_launch_reuses_only_an_empty_active_thread_of_its_project() {
    let mut draw = Draw::new(0x1A0C_4001);
    for _ in 0..CASES {
        let thread = stored(&mut draw).and_then(Result::ok);
        let project = *draw.pick(PROJECTS);
        let used = draw.below(2) == 0;
        let reused = reusable(thread.as_ref(), "t1", project, used);
        let empty_and_active = thread.as_ref().is_some_and(|thread| {
            thread.text("projectId") == Some(project)
                && !thread.archived()
                && !thread.deleted()
                && !used
        });
        assert_eq!(reused.is_ok(), empty_and_active, "{thread:?} {used}");
        if let Err(failure) = reused {
            assert_eq!(failure.operation, "update-thread");
        }
    }
}

#[test]
fn invariant_a_claim_takes_an_undeleted_empty_thread_and_changes_only_its_time() {
    let mut draw = Draw::new(0x1A0C_4002);
    for _ in 0..CASES {
        let thread = stored(&mut draw);
        let used = draw.below(2) == 0;
        let now = BASE + draw.below(1_000_000) as i64;
        let claimed = claim_empty(thread.clone(), "t1", used, now);
        match (&thread, claimed) {
            (None, claimed) => assert!(matches!(claimed, Err(Refusal::Missing))),
            (Some(Err(_)), claimed) => assert!(matches!(claimed, Err(Refusal::NotApplied(_)))),
            (Some(Ok(thread)), Err(refusal)) => {
                assert!(thread.deleted() || used, "{refusal:?}");
                assert!(matches!(refusal, Refusal::Dispatch(_)));
            }
            (Some(Ok(thread)), Ok(plan)) => {
                assert!(!thread.deleted() && !used);
                assert_eq!(plan.events.len(), 1);
                let event = &plan.events[0];
                assert_eq!(event.kind, "thread.metadata-updated");
                assert_eq!(event.occurred_at, iso(now));
                let mut expected = thread.clone();
                expected.set("updatedAt", json!(iso(now)));
                assert_eq!(Some(&event.payload), expected.encode().ok().as_ref());
                assert_eq!(event.thread.as_ref(), Some(&event.payload));
                assert!(plan.effects.is_empty());
            }
        }
    }
}

#[test]
fn invariant_a_launch_takes_a_thread_only_while_it_is_its_projects() {
    let mut draw = Draw::new(0x1A0C_4003);
    for _ in 0..CASES {
        let project_found = draw.below(4) != 0;
        let reuse = draw.below(2) == 0;
        let named = *draw.pick(&["", "t1"]);
        match target(project_found, reuse, named) {
            Ok(()) => assert!(project_found && !(reuse && named.is_empty())),
            Err(failure) if !project_found => assert_eq!(failure.operation, "resolve-project"),
            Err(failure) => {
                assert!(reuse && named.is_empty());
                assert_eq!(failure.operation, "update-thread");
            }
        }

        let thread = stored(&mut draw).and_then(Result::ok);
        let project = *draw.pick(PROJECTS);
        let its = thread
            .as_ref()
            .is_some_and(|thread| thread.text("projectId") == Some(project));
        assert_eq!(claimed_thread(thread.as_ref(), project).is_ok(), its);
        match receipt_thread(thread.as_ref(), project) {
            Ok(()) => assert!(its),
            Err(failure) if thread.is_none() => assert_eq!(failure.operation, "create-thread"),
            Err(failure) => assert_eq!(failure.operation, "resolve-project"),
        }

        let scratch = draw.below(2) == 0;
        let root = draw.below(2) == 0;
        assert_eq!(
            scratch_root_refusal(scratch, root).is_some(),
            scratch && root
        );
    }
}

#[test]
fn invariant_a_refused_internal_command_records_why_unless_own_mode_does_not_apply_it() {
    let refusals = [
        Refusal::Missing,
        Refusal::Dispatch("Thread t1 is deleted.".to_owned()),
        Refusal::NotApplied("a thread Rust cannot write exactly".to_owned()),
        Refusal::Failed {
            name: "OrchestratorCommandInvariantError",
            message: "failed".to_owned(),
        },
        Refusal::Caused {
            name: "OrchestratorThreadAboveModeLimitError",
            message: "caused".to_owned(),
            cause: json!({}),
        },
    ];
    for refusal in refusals {
        let recorded = rejection("t1", refusal.clone());
        match refusal {
            Refusal::NotApplied(what) => assert_eq!(recorded, Err(what)),
            Refusal::Missing => assert_eq!(
                recorded,
                Ok("No orchestration projection exists for thread t1.".to_owned())
            ),
            Refusal::Dispatch(message)
            | Refusal::Failed { message, .. }
            | Refusal::Caused { message, .. } => assert_eq!(recorded, Ok(message)),
        }
    }
}

#[test]
fn invariant_an_agents_first_message_is_refused_only_above_the_launchs_modes() {
    let rank = |mode: &str| RUNTIME_MODES.iter().position(|known| *known == mode);
    let mut draw = Draw::new(0x1A0C_4004);
    for _ in 0..CASES {
        let limit = Limit {
            runtime_mode: (*draw.pick(RUNTIME_MODES)).to_owned(),
            interaction_mode: (*draw.pick(INTERACTION_MODES)).to_owned(),
        };
        let thread = thread(&mut draw);
        let runtime = thread.text("runtimeMode").unwrap_or_default();
        let interaction = thread.text("interactionMode").unwrap_or_default();
        let within = rank(runtime) <= rank(&limit.runtime_mode)
            && (interaction == "plan" || limit.interaction_mode != "plan");
        let failure = mode_limit_failure(&limit, "t1", &thread);
        assert_eq!(
            failure.is_none(),
            within,
            "{limit:?} {runtime}/{interaction}"
        );
        if let Some(failure) = failure {
            assert_eq!(failure.operation, "dispatch-message");
            assert_eq!(
                failure.cause["name"],
                "OrchestratorThreadAboveModeLimitError"
            );
            let message = failure.cause["message"].as_str().unwrap_or_default();
            assert!(
                message.contains(&format!("{runtime}/{interaction}")),
                "{message}"
            );
        }
    }
}

#[test]
fn invariant_a_launch_prepares_only_a_waiting_run_or_a_first_launch_without_a_message() {
    let mut draw = Draw::new(0x1A0C_4005);
    for _ in 0..CASES {
        let sequence = draw.below(1_000) as i64;
        let replayed = draw.below(2) == 0;
        let launched = Launched::without_message(sequence, replayed);
        assert_eq!(
            (launched.sequence, launched.replayed, launched.prepare),
            (sequence, replayed, !replayed)
        );
        assert_eq!(launched.preparing_run, None);

        let preparing = draw.below(2) == 0;
        let launched = Launched::with_run(sequence, replayed, ("r1".to_owned(), preparing));
        assert_eq!(
            (launched.sequence, launched.replayed, launched.prepare),
            (sequence, replayed, preparing)
        );
        assert_eq!(launched.preparing_run.as_deref(), preparing.then_some("r1"));
    }
}

fn release_reads(draw: &mut Draw) -> ReleaseReads {
    let run = (draw.below(8) != 0).then(|| {
        map(json!({
            "id": "r1",
            "threadId": "t1",
            "status": *draw.pick(&["preparing", "preparing", "starting", "running"]),
            "rootNodeId": "n1",
            "providerThreadId": "pt1",
            "providerInstanceId": *draw.pick(&["codex", "claude"]),
            "activeAttemptId": "a1",
        }))
    });
    ReleaseReads {
        run,
        node: (draw.below(8) != 0).then(|| map(json!({ "id": "n1", "runId": "r1" }))),
        provider_thread: draw.below(8) != 0,
        item: (draw.below(8) != 0).then(|| {
            map(json!({ "id": "i1", "status": "inProgress", "title": "Preparing workspace" }))
        }),
        attempt: draw.below(8) != 0,
        thread: if draw.below(8) == 0 {
            stored(draw)
        } else {
            Some(Ok(thread(draw)))
        },
        cwd: (draw.below(8) != 0).then(|| "/work/t1".to_owned()),
    }
}

#[test]
fn invariant_a_run_is_released_only_while_it_waits_with_all_its_records() {
    let mut draw = Draw::new(0x1A0C_4006);
    for _ in 0..CASES {
        let reads = release_reads(&mut draw);
        let waiting = reads
            .run
            .as_ref()
            .is_some_and(|run| run["status"] == "preparing")
            && reads.node.is_some()
            && reads.provider_thread
            && reads.item.is_some()
            && reads.attempt;
        let thread = match &reads.thread {
            None => Err(Refusal::Missing),
            Some(Err(_)) => Err(Refusal::NotApplied(String::new())),
            Some(Ok(_)) => Ok(()),
        };
        let cwd = reads.cwd.clone();
        let run = reads.run.clone();
        let now = BASE + draw.below(1_000) as i64;
        let released = release("c1:release", "t1", "r1", "scope:t1", reads, now);
        let plan = match released {
            Err(Refusal::Dispatch(message)) if !waiting => {
                assert_eq!(message, "Run r1 is not awaiting workspace preparation.");
                continue;
            }
            Err(refusal) => {
                assert!(waiting, "{refusal:?}");
                match (&thread, refusal) {
                    (Err(Refusal::Missing), refusal) => {
                        assert!(matches!(refusal, Refusal::Missing));
                    }
                    (Err(_), refusal) => assert!(matches!(refusal, Refusal::NotApplied(_))),
                    (Ok(()), refusal) => {
                        assert!(cwd.is_none());
                        assert_eq!(
                            refusal,
                            Refusal::Dispatch("The thread's project is gone.".to_owned())
                        );
                    }
                }
                continue;
            }
            Ok(plan) => plan,
        };
        assert!(waiting && thread.is_ok() && cwd.is_some());
        let kinds: Vec<_> = plan.events.iter().map(|event| event.kind).collect();
        assert_eq!(
            kinds,
            [
                "checkpoint-scope.created",
                "node.updated",
                "turn-item.updated",
                "run.updated"
            ]
        );
        let instance = run
            .as_ref()
            .and_then(|run| run["providerInstanceId"].as_str());
        for event in &plan.events {
            assert_eq!(event.thread_id, "t1");
            assert_eq!(event.run_id.as_deref(), Some("r1"));
            assert_eq!(event.node_id.as_deref(), Some("n1"));
            assert_eq!(event.provider_instance_id.as_deref(), instance);
            assert_eq!(event.occurred_at, iso(now));
        }
        let [scope, node, item, started] = &plan.events[..] else {
            unreachable!("four events");
        };
        assert_eq!(scope.payload["id"], "scope:t1");
        assert_eq!(scope.payload["cwd"].as_str(), cwd.as_deref());
        assert_eq!(scope.payload["kind"], "root_run");
        assert_eq!(node.payload["checkpointScopeId"], "scope:t1");
        assert_eq!(item.payload["status"], "completed");
        assert_eq!(item.payload["exitCode"], 0);
        assert_eq!(started.payload["status"], "starting");
        let mut unchanged = started.payload.clone();
        unchanged.insert("status".into(), json!("preparing"));
        assert_eq!(Some(&unchanged), run.as_ref());
        assert_eq!(plan.effects.len(), 1);
        assert_eq!(
            plan.effects[0].request,
            json!({ "type": "provider-turn.start", "runId": "r1" })
        );
        assert_eq!(
            plan.effects[0].id,
            "effect:c1:release:provider-turn.start:r1"
        );
    }
}

#[test]
fn invariant_a_launch_replays_only_what_its_receipt_accepted() {
    let mut draw = Draw::new(0x1A0C_4901);
    for _ in 0..CASES {
        let accepted = draw.below(2) == 0;
        let kind = *draw.pick(&[
            "thread.create",
            "thread.metadata.update",
            "message.dispatch",
        ]);
        let error = (draw.below(2) == 0).then(|| "Thread t1 is archived.".to_owned());
        let receipt = Receipt {
            thread_id: "t1".into(),
            command_type: kind.into(),
            result_sequence: draw.below(1_000) as i64,
            status: if accepted { "accepted" } else { "rejected" }.into(),
            error: if accepted { None } else { error.clone() },
        };
        let sequence = receipt.result_sequence;
        // A launch that names no thread takes the one an accepted launch made, and no other.
        assert_eq!(
            recorded_thread(Some(receipt.clone())).as_deref(),
            (accepted && kind == "thread.create").then_some("t1")
        );
        let reuse = draw.below(2) == 0;
        let step = claim_step(reuse);
        assert_eq!(step == "update-thread", reuse);
        assert!(["update-thread", "create-thread"].contains(&step));
        match replayed(step, "c1", receipt) {
            Ok(replayed) => assert!(accepted && replayed == sequence),
            Err(failure) => {
                assert!(!accepted);
                assert_eq!(failure.operation, step);
                let cause = failure.cause.to_string();
                assert!(cause.contains("c1"), "{cause}");
                if let Some(error) = &error {
                    assert!(cause.contains(error.as_str()), "{cause}");
                }
            }
        }
    }
    assert_eq!(recorded_thread(None), None);
    assert_eq!(initial_message_command("c1"), "c1:initial-message");
}

#[test]
fn invariant_uploads_need_the_thread_their_launch_names() {
    for pending in [false, true] {
        for thread_id in ["", "t1"] {
            let refusal = uploads_refusal("c1", "p1", thread_id, pending);
            assert_eq!(refusal.is_some(), pending && thread_id.is_empty());
            if let Some(refusal) = refusal {
                assert_eq!(refusal["cause"]["name"], "AttachmentClaimError");
                assert_eq!(refusal["commandId"], "c1");
                assert_eq!(refusal["projectId"], "p1");
            }
        }
    }
}

#[test]
fn invariant_a_launch_answers_a_sequence_only_for_its_first_message() {
    for resumed in [false, true] {
        for sequence in [None, Some(7)] {
            let answer = launched_answer("t1", json!({ "x": 1 }), resumed, sequence);
            let mut expected =
                json!({ "threadId": "t1", "projection": { "x": 1 }, "resumed": resumed });
            if let Some(sequence) = sequence {
                expected["sequence"] = json!(sequence);
            }
            assert_eq!(answer, expected);
        }
    }
}
