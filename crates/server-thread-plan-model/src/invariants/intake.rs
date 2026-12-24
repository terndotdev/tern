//! Invariants for `turns::intake`: thread creation, dispatch mode limits, steering mode
//! resolution, model-switch detection, usage-limit continuation guards, and queueing behind an
//! active run.

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::plan::Refusal;
use crate::turns::intake::{
    Create, INTERACTION_MODES, Limit, RUNTIME_MODES, RunSelection, ShownMessage, Steer, SteerFacts,
    SteerMessage, UsageLimitFacts, WorkflowOrigin, create, model_switch_since, steer_mode,
    usage_limit_continuation,
};
use crate::turns::selection::selections_equal;
use crate::turns::steer::{Facts as SteerProviderFacts, Policy};

const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
const BASE: i64 = 1_796_198_400_000;
const HOUR: i64 = 60 * 60 * 1000;

fn map(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn run_map(id: &str, status: &str, model: &str) -> Map<String, Value> {
    map(json!({
        "id": id,
        "status": status,
        "providerThreadId": "pt1",
        "activeAttemptId": "a1",
        "rootNodeId": "n1",
        "modelSelection": { "instanceId": "claude", "model": model },
    }))
}

fn pick_str(draw: &mut Draw, items: &[&str]) -> String {
    (*draw.pick(items)).to_owned()
}

fn pick_bool(draw: &mut Draw, one_in: usize) -> bool {
    draw.below(one_in) == 0
}

#[test]
fn invariant_create_refuses_existing_and_roundtrips_new() {
    let mut draw = Draw::new(0x1a7a_0001);
    for case in 0..CASES {
        let input = Create {
            project_id: format!("p{}", draw.below(4)),
            title: format!("Thread {case}"),
            title_renamed: *draw.pick(&[None, Some(false), Some(true)]),
            model_selection: json!({
                "instanceId": *draw.pick(&["claude", "codex"]),
                "model": *draw.pick(&["claude-opus", "gpt-5.5"]),
            }),
            runtime_mode: pick_str(&mut draw, RUNTIME_MODES),
            interaction_mode: pick_str(&mut draw, INTERACTION_MODES),
            branch: if pick_bool(&mut draw, 2) {
                Value::Null
            } else {
                json!("main")
            },
            worktree_path: if pick_bool(&mut draw, 2) {
                Value::Null
            } else {
                json!("/tmp/wt")
            },
            created_by: pick_str(&mut draw, &["user", "agent", "system"]),
            creation_source: pick_str(&mut draw, &["web", "mobile", "mcp", "provider", "server"]),
            tool_overrides: pick_bool(&mut draw, 3).then(|| json!({ "disabled": ["a"] })),
            link_origin: pick_bool(&mut draw, 3).then(|| json!({ "kind": "github" })),
            workflow_run: pick_bool(&mut draw, 3).then(|| WorkflowOrigin {
                environment_id: "env".to_owned(),
                run_id: format!("run-{}", draw.below(4)),
                workflow: "second-opinion".to_owned(),
                step: "review".to_owned(),
            }),
        };
        let exists = pick_bool(&mut draw, 2);
        let result = create(
            exists,
            "t-new",
            &input,
            BASE + draw.below(100) as i64 * 1_000,
        );
        if exists {
            assert!(matches!(
                result,
                Err(Refusal::Failed {
                    name: "OrchestratorThreadAlreadyExistsError",
                    ..
                })
            ));
        } else {
            let plan = result.unwrap_or_else(|e| panic!("case {case}: {e:?}"));
            assert_eq!(
                (plan.events.len(), plan.effects.len(), plan.events[0].kind),
                (1, 0, "thread.created")
            );
            let encoded = Value::Object(plan.events[0].payload.clone()).to_string();
            let decoded = Thread::decode(&encoded).unwrap_or_else(|e| panic!("case {case}: {e:?}"));
            assert_eq!(decoded.text("id"), Some("t-new"));
            assert_eq!(
                decoded.get("titleRenamed") == Some(&json!(true)),
                input.title_renamed == Some(true)
            );
            // A thread is a workflow's step in its origin and its lineage alike, or in neither.
            assert_eq!(
                decoded.get("workflowRun").cloned(),
                input.workflow_run.as_ref().map(|origin| json!({
                    "environmentId": origin.environment_id, "runId": origin.run_id,
                    "workflow": origin.workflow, "step": origin.step,
                }))
            );
            assert_eq!(
                decoded.get("lineage").unwrap()["workflowStep"] == true,
                input.workflow_run.is_some()
            );
        }
    }
}

#[test]
fn invariant_limit_monotone_and_parked_steer_only_for_unrestricted() {
    for (cr, &caller_r) in RUNTIME_MODES.iter().enumerate() {
        for &caller_i in INTERACTION_MODES {
            let limit = Limit {
                runtime_mode: caller_r.to_owned(),
                interaction_mode: caller_i.to_owned(),
            };
            assert_eq!(
                limit.forbids_parked_steer(),
                !(caller_r == "full-access" && caller_i == "default")
            );
            for (tr, &target_r) in RUNTIME_MODES.iter().enumerate() {
                for &target_i in INTERACTION_MODES {
                    let expected = if tr > cr {
                        Some("runtime")
                    } else if target_i != "plan" && caller_i == "plan" {
                        Some("interaction")
                    } else {
                        None
                    };
                    assert_eq!(limit.exceeded(target_r, target_i), expected);
                    assert_eq!(
                        limit.refusal("t1", target_r, target_i).is_some(),
                        expected.is_some()
                    );
                }
            }
        }
    }
}

#[test]
fn invariant_steer_mode_respects_capabilities_and_limits() {
    let mut draw = Draw::new(0x1a7a_0002);
    let selection = json!({ "instanceId": "claude", "model": "claude-opus" });
    for case in 0..CASES {
        let status = *draw.pick(&["preparing", "starting", "running", "waiting"]);
        let (turn_running, stopped, has_session) = (
            pick_bool(&mut draw, 2),
            pick_bool(&mut draw, 4),
            !pick_bool(&mut draw, 4),
        );
        let (active, interrupt, restart, queued, att_ok) = (
            pick_bool(&mut draw, 2),
            pick_bool(&mut draw, 2),
            pick_bool(&mut draw, 2),
            pick_bool(&mut draw, 2),
            pick_bool(&mut draw, 2),
        );
        let session_turns = json!({
            "supportsActiveSteering": active,
            "supportsInterrupt": interrupt,
            "supportsSteeringByInterruptRestart": restart,
            "supportsQueuedMessages": queued,
            "activeSteeringAcceptsAttachments": att_ok,
        });
        let intent = *draw.pick(&["auto", "queue", "steer", "restart"]);
        let text = *draw.pick(&["hello", "/compact", "/logout", "/help", "/goal test"]);
        let attachments = if pick_bool(&mut draw, 3) {
            vec![json!({ "id": "att1" })]
        } else {
            vec![]
        };
        let created_by = *draw.pick(&["user", "agent"]);
        let own_message_queued = pick_bool(&mut draw, 3);
        let limit = pick_bool(&mut draw, 3).then(|| Limit {
            runtime_mode: pick_str(&mut draw, RUNTIME_MODES),
            interaction_mode: pick_str(&mut draw, INTERACTION_MODES),
        });
        let started = (
            pick_str(&mut draw, RUNTIME_MODES),
            pick_str(&mut draw, INTERACTION_MODES),
        );
        let provider_facts = pick_bool(&mut draw, 2).then(|| SteerProviderFacts {
            run_id: "r1".to_owned(),
            adapter_turns: Ok(session_turns.clone()),
            transition: Some(Ok(json!({ "type": "apply_on_next_turn" }))),
        });
        let facts = SteerFacts {
            turn_running,
            session_turns,
            stopped,
            own_message_queued,
            has_session,
            target_message: pick_bool(&mut draw, 5)
                .then(|| map(json!({ "text": "/compact", "attachments": [] }))),
            latest_turn_status: (*draw.pick(&[
                None,
                Some("pending"),
                Some("running"),
                Some("completed"),
            ]))
            .map(str::to_owned),
            turn_started_modes: started.clone(),
        };
        let message = SteerMessage {
            text,
            attachments: &attachments,
            created_by,
            limit: limit.as_ref(),
            steer: provider_facts.as_ref(),
        };
        let outcome = steer_mode(
            "t1",
            &message,
            intent,
            &run_map("r1", status, "claude-opus"),
            &selection,
            &facts,
        );

        if intent == "queue" {
            assert!(
                !matches!(
                    outcome,
                    Ok(Steer::Park)
                        | Ok(Steer::Restart {
                            policy: Policy::Restart,
                            ..
                        })
                ),
                "case {case}"
            );
        }
        if limit.as_ref().is_some_and(Limit::forbids_parked_steer) {
            assert!(!matches!(outcome, Ok(Steer::Park)), "case {case}");
        }
        if matches!(intent, "auto" | "queue") && created_by == "agent" && own_message_queued {
            assert_eq!(outcome, Ok(Steer::Queue), "case {case}");
        }
        if let Ok(Steer::Restart { policy, .. }) = outcome {
            assert!(
                status == "running" && !stopped && has_session && turn_running,
                "case {case}"
            );
            match policy {
                Policy::Active => {
                    assert!(active, "case {case}");
                    assert!(
                        limit
                            .as_ref()
                            .is_none_or(|l| l.exceeded(&started.0, &started.1).is_none()),
                        "case {case}"
                    );
                }
                Policy::Restart => assert!(interrupt && restart, "case {case}"),
            }
        }
    }
}

#[test]
fn invariant_model_switch_since_ignores_hidden_and_rolled_back() {
    let mut draw = Draw::new(0x1a7a_0003);
    let to = json!({ "instanceId": "claude", "model": "claude-opus", "options": [{ "id": "effort", "value": "high" }] });
    for case in 0..CASES {
        let (mut messages, mut runs) = (Vec::new(), Vec::new());
        for ordinal in 1..=6 {
            let msg_id = if pick_bool(&mut draw, 4) {
                format!("async-answer:{ordinal}")
            } else {
                format!("m{ordinal}")
            };
            messages.push(ShownMessage {
                message_id: Some(msg_id.clone()),
                input_intent: (*draw.pick(&[Some("turn_start"), Some("queued_turn")]))
                    .map(str::to_owned),
                status: pick_str(&mut draw, &["completed", "pending"]),
                text: Some(pick_str(&mut draw, &["hello", " /compact ", "work"])),
                attachment_count: draw.below(2) as i64,
            });
            let run_status = *draw.pick(&["completed", "running", "queued", "rolled_back"]);
            runs.push(RunSelection {
                ordinal,
                status: run_status.to_owned(),
                model_selection: Some(json!({
                    "instanceId": "claude",
                    "model": *draw.pick(&["claude-opus", "claude-sonnet"]),
                    "options": [{ "id": "effort", "value": "high" }],
                })),
                user_message_id: Some(msg_id),
                has_context_handoff: pick_bool(&mut draw, 4),
                completed_at: (run_status == "completed").then(|| iso(BASE + ordinal * HOUR)),
            });
        }
        let result = model_switch_since(&messages, &runs, &to);
        if !result.is_null() {
            assert_eq!(result["to"], to, "case {case}");
            assert!(!selections_equal(&result["from"], &to), "case {case}");
        }
    }
}

#[test]
fn invariant_usage_limit_continuation_guards_and_snooze_bump() {
    let mut draw = Draw::new(0x1a7a_0004);
    let now = BASE + 24 * HOUR;
    for case in 0..CASES {
        let mut thread = Thread::decode(STORED).unwrap();
        let reset_ready = pick_bool(&mut draw, 2);
        let reset_at = iso(if reset_ready { now - HOUR } else { now + HOUR });
        let (auto_resume, req_ok, run_ok, snoozed) = (
            pick_bool(&mut draw, 2),
            pick_bool(&mut draw, 2),
            pick_bool(&mut draw, 2),
            pick_bool(&mut draw, 2),
        );
        let (archived, deleted, settled) = (
            pick_bool(&mut draw, 4),
            pick_bool(&mut draw, 4),
            pick_bool(&mut draw, 4),
        );
        if archived {
            thread.set("archivedAt", json!(iso(now - HOUR)));
        }
        if deleted {
            thread.set("deletedAt", json!(iso(now - HOUR)));
        }
        if settled {
            thread.set("settledOverride", json!("settled"));
        }
        if snoozed {
            thread.set("snoozedUntil", json!(iso(now + HOUR)));
        }
        thread.set(
            "limitRecovery",
            json!({
                "runId": if run_ok { "r1" } else { "r0" },
                "resetAt": reset_at,
                "autoResume": auto_resume,
                "requestId": if req_ok { "req1" } else { "req0" },
            }),
        );
        let facts = UsageLimitFacts {
            latest_failed_run_id: Some(
                if !pick_bool(&mut draw, 3) { "r1" } else { "r2" }.to_owned(),
            ),
            latest_failed_run_provider_instance_id: Some(
                if !pick_bool(&mut draw, 4) {
                    "codex"
                } else {
                    "claude"
                }
                .to_owned(),
            ),
            failure_class: Some(
                if !pick_bool(&mut draw, 3) {
                    "usage_limit"
                } else {
                    "other"
                }
                .to_owned(),
            ),
            failure_reset_at: Some(reset_at),
            shell_last_error_class: Some(
                if !pick_bool(&mut draw, 3) {
                    "usage_limit"
                } else {
                    "other"
                }
                .to_owned(),
            ),
            has_pending_request: pick_bool(&mut draw, 4),
        };
        let all_valid = facts.latest_failed_run_id.as_deref() == Some("r1")
            && facts.failure_class.as_deref() == Some("usage_limit")
            && facts.shell_last_error_class.as_deref() == Some("usage_limit")
            && auto_resume
            && req_ok
            && run_ok
            && reset_ready
            && !archived
            && !deleted
            && !settled
            && !snoozed
            && facts.latest_failed_run_provider_instance_id.as_deref() == Some("codex")
            && !facts.has_pending_request;

        let outcome = usage_limit_continuation(
            "t1",
            "cmd-bump",
            &mut thread,
            "r1",
            Some("req1"),
            &facts,
            now,
        );
        if all_valid {
            assert!(outcome.is_none(), "case {case}");
        } else {
            let plan = outcome
                .expect("stale must stop")
                .unwrap_or_else(|e| panic!("case {case}: {e:?}"));
            assert_eq!(
                (plan.events.len(), plan.events[0].kind),
                (1, "thread.metadata-updated")
            );
            let expected = if auto_resume && req_ok && run_ok && snoozed {
                "cmd-bump"
            } else if req_ok {
                "req1"
            } else {
                "req0"
            };
            assert_eq!(
                plan.events[0].payload["limitRecovery"]["requestId"].as_str(),
                Some(expected)
            );
            Thread::decode(&Value::Object(plan.events[0].payload.clone()).to_string()).unwrap();
        }
    }
}

/// A thread that is archived, deleted, both or neither, with a title, a rename and a fork drawn.
fn drawn_thread(draw: &mut Draw) -> Thread {
    let mut thread = Thread::decode(STORED).unwrap();
    if pick_bool(&mut *draw, 3) {
        thread.set("archivedAt", json!(iso(BASE)));
    }
    if pick_bool(&mut *draw, 3) {
        thread.set("deletedAt", json!(iso(BASE)));
    }
    thread.set(
        "title",
        json!(*draw.pick(&["One", "", "New thread", "Claude thread 3", "Seed", " Seed "])),
    );
    match draw.below(3) {
        0 => {}
        1 => thread.set("titleRenamed", json!(true)),
        _ => thread.set("titleRenamed", json!(false)),
    }
    if pick_bool(&mut *draw, 4) {
        thread.set(
            "forkedFrom",
            json!({ "type": "run", "threadId": "t0", "runId": "r0" }),
        );
    }
    thread
}

#[test]
fn invariant_a_declined_retry_is_dropped_once_its_thread_or_run_ended_asking_for_stop_only_when_needed()
 {
    use crate::turns::intake::declined_retry_dropped;
    let mut draw = Draw::new(0x1a7a_0101);
    for case in 0..CASES {
        let thread = drawn_thread(&mut draw);
        let stopped = pick_bool(&mut draw, 2);
        let mut asked = false;
        let dropped = declined_retry_dropped::<()>(&thread, || {
            asked = true;
            Ok(stopped)
        })
        .unwrap();
        let ended = thread.archived() || thread.deleted();
        assert_eq!(dropped, ended || stopped, "case {case}");
        assert_eq!(
            asked, !ended,
            "case {case}: Stop is asked only of a live thread"
        );
        assert_eq!(
            declined_retry_dropped::<&str>(&thread, || Err("unreadable")),
            if ended { Ok(true) } else { Err("unreadable") },
            "case {case}"
        );
    }
}

#[test]
fn invariant_a_resume_starts_at_once_only_when_it_neither_queues_steers_nor_prepares() {
    use crate::turns::intake::resumes_at_once;
    for bits in 0..8 {
        let (queue, steer, prepares) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
        assert_eq!(resumes_at_once(queue, steer, prepares), bits == 0, "{bits}");
    }
}

#[test]
fn invariant_a_message_runs_on_a_retried_steers_model_else_the_threads() {
    use crate::turns::intake::dispatch_selection;
    let mut draw = Draw::new(0x1a7a_0102);
    for case in 0..CASES {
        let mut thread = drawn_thread(&mut draw);
        let own = json!({ "instanceId": "codex", "model": format!("m{}", draw.below(3)) });
        if pick_bool(&mut draw, 4) {
            thread.set("modelSelection", Value::Null);
        } else {
            thread.set("modelSelection", own.clone());
        }
        let retried = pick_bool(&mut draw, 2)
            .then(|| json!({ "instanceId": "claude", "model": format!("r{}", draw.below(3)) }));
        let expected = retried
            .clone()
            .or_else(|| thread.get("modelSelection").cloned())
            .unwrap_or(Value::Null);
        assert_eq!(
            dispatch_selection(retried.as_ref(), &thread),
            expected,
            "case {case}"
        );
    }
}

#[test]
fn invariant_a_message_queues_only_behind_runs_on_its_model_or_ones_that_follow_the_thread() {
    use crate::turns::intake::queue_tail_refused;
    let mut draw = Draw::new(0x1a7a_0103);
    let models = ["opus", "sonnet"];
    for case in 0..CASES {
        let selection = json!({ "instanceId": "claude", "model": *draw.pick(&models) });
        // `run_map`'s runs are on one instance, which the thread may have left.
        let instance = *draw.pick(&["claude", "codex"]);
        let thread_selection = json!({ "instanceId": instance, "model": *draw.pick(&models) });
        let queued: Vec<(Map<String, Value>, Map<String, Value>)> = (0..draw.below(4))
            .map(|n| {
                let run = run_map(&format!("r{n}"), "queued", draw.pick(&models));
                let stored = match draw.below(4) {
                    0 => map(json!({ "followsThreadSelection": true })),
                    1 => map(json!({ "delegatedCompletion": { "deliveryId": "d" } })),
                    _ => map(json!({ "id": format!("m{n}") })),
                };
                (run, stored)
            })
            .collect();
        let (behind, parked) = (pick_bool(&mut draw, 2), pick_bool(&mut draw, 3));
        let refused = queue_tail_refused(
            behind,
            parked,
            queued.iter().map(|(run, stored)| (run, stored)),
            &selection,
            &thread_selection,
        );
        let other_model = queued.iter().any(|(run, stored)| {
            !stored.contains_key("followsThreadSelection")
                && !stored.contains_key("delegatedCompletion")
                && run["modelSelection"]["instanceId"] == instance
                && run["modelSelection"]["model"] != selection["model"]
        });
        assert_eq!(refused, behind && !parked && other_model, "case {case}");
    }
}

#[test]
fn invariant_a_goal_command_is_refused_only_to_a_driver_that_tracks_goals() {
    use crate::turns::intake::goal_refused;
    let tracking = ["codex", "claudeAgent", "antigravity"];
    for driver in ["codex", "claudeAgent", "antigravity", "gemini", "opencode"] {
        for (text, attachments, goal) in [
            ("/goal ship it", vec![], true),
            ("  /goal", vec![], true),
            ("/goals", vec![], false),
            ("ship it", vec![], false),
            ("/goal ship it", vec![json!({ "id": "a" })], false),
        ] {
            assert_eq!(
                goal_refused(text, &attachments, driver),
                goal && tracking.contains(&driver),
                "{driver}: {text:?}"
            );
        }
    }
}

#[test]
fn invariant_only_an_unscheduled_fresh_session_drops_a_forks_pending_context() {
    use crate::turns::intake::supersedes_fork;
    for (fresh, scheduled) in [(false, false), (false, true), (true, false), (true, true)] {
        assert_eq!(supersedes_fork(fresh, scheduled), fresh && !scheduled);
    }
}

#[test]
fn invariant_a_message_retitles_a_seeded_or_maintenance_only_thread_reading_only_what_it_needs() {
    use crate::turns::intake::{retitles, title_set_before_first_message};
    let mut draw = Draw::new(0x1a7a_0104);
    for case in 0..CASES {
        let thread = drawn_thread(&mut draw);
        let seed = pick_bool(&mut draw, 2).then(|| *draw.pick(&["Seed", "One", "New"]));
        let maintenance = pick_bool(&mut draw, 4);
        let created_by = *draw.pick(&["user", "agent", "system"]);
        let count = draw.below(3) as i64;
        let only = pick_bool(&mut draw, 2);
        let (mut counted, mut checked) = (false, false);
        let decided = retitles::<()>(
            &thread,
            seed,
            maintenance,
            created_by,
            || {
                counted = true;
                Ok(count)
            },
            || {
                checked = true;
                Ok(only)
            },
        )
        .unwrap();
        let seeds =
            seed.is_some_and(|seed| count == 0 && !title_set_before_first_message(&thread, seed));
        let renamed = thread.get("titleRenamed") == Some(&json!(true));
        let unnamed_maintenance = created_by == "user" && !renamed && only;
        assert_eq!(
            decided,
            !maintenance && (seeds || unnamed_maintenance),
            "case {case}"
        );
        assert_eq!(
            counted,
            seed.is_some(),
            "case {case}: only a seed counts the messages"
        );
        assert_eq!(
            checked,
            !maintenance && !seeds && created_by == "user" && !renamed,
            "case {case}: the history is read only when nothing before it decided"
        );
        if renamed {
            assert!(
                !decided || seeds,
                "case {case}: a renamed thread keeps its name"
            );
        }
    }
}

#[test]
fn invariant_only_maintenance_history_needs_a_message_and_reads_no_further_than_the_first_other() {
    use crate::turns::intake::only_maintenance;
    let mut draw = Draw::new(0x1a7a_0105);
    let texts = [
        Some("/compact"),
        Some(" /LOGOUT "),
        Some("/compact now"),
        Some("hi"),
        None,
    ];
    for case in 0..CASES {
        let messages: Vec<(Option<String>, Vec<Value>)> = (0..draw.below(5))
            .map(|_| {
                let attachments = if pick_bool(&mut draw, 5) {
                    vec![json!({ "id": "a" })]
                } else {
                    vec![]
                };
                (draw.pick(&texts).map(str::to_owned), attachments)
            })
            .collect();
        let is_maintenance = |(text, attachments): &(Option<String>, Vec<Value>)| {
            attachments.is_empty()
                && matches!(
                    text.as_deref()
                        .map(|text| text.trim().to_lowercase())
                        .as_deref(),
                    Some("/compact" | "/logout")
                )
        };
        let mut read = 0;
        let only = only_maintenance::<()>(messages.iter().map(|message| {
            read += 1;
            Ok(message.clone())
        }))
        .unwrap();
        assert_eq!(
            only,
            !messages.is_empty() && messages.iter().all(is_maintenance),
            "case {case}"
        );
        let first_other = messages.iter().position(|message| !is_maintenance(message));
        assert_eq!(
            read,
            first_other.map_or(messages.len(), |at| at + 1),
            "case {case}"
        );
    }
}

#[test]
fn invariant_a_steer_takes_the_modes_its_attempt_started_in_only_when_both_were_recorded() {
    use crate::turns::intake::started_modes;
    let full = ("full-access".to_owned(), "default".to_owned());
    for runtime in [None, Some("auto")] {
        for interaction in [None, Some("plan")] {
            let recorded = (runtime.map(str::to_owned), interaction.map(str::to_owned));
            let expected = match (runtime, interaction) {
                (Some(runtime), Some(interaction)) => (runtime.to_owned(), interaction.to_owned()),
                _ => full.clone(),
            };
            assert_eq!(started_modes(Some(recorded)), expected);
        }
    }
    assert_eq!(started_modes(None), full);
}

#[test]
fn invariant_a_usage_limit_continuation_reads_only_its_own_threads_shell() {
    use crate::turns::intake::shell_last_error_class;
    let mut draw = Draw::new(0x1a7a_0106);
    for case in 0..CASES {
        let shells: Vec<Value> = (0..draw.below(5))
            .map(|_| {
                json!({
                    "id": format!("t{}", draw.below(3)),
                    "lastErrorClass": draw.pick(&[Value::Null, json!("usage_limit"), json!("auth")]).clone(),
                })
            })
            .collect();
        let thread_id = format!("t{}", draw.below(3));
        let expected = shells
            .iter()
            .find(|shell| shell["id"] == thread_id.as_str())
            .and_then(|shell| shell["lastErrorClass"].as_str())
            .map(str::to_owned);
        assert_eq!(
            shell_last_error_class(&shells, &thread_id),
            expected,
            "case {case}"
        );
    }
}

#[test]
fn invariant_a_retried_steer_changes_only_its_own_stored_message() {
    use crate::threads::plan::Event;
    use crate::turns::intake::restore_retried;
    let mut draw = Draw::new(0x1a7a_0107);
    for case in 0..CASES {
        let events: Vec<Event> = (0..draw.below(4))
            .map(|n| Event {
                kind: draw.pick(&["message.updated", "run.updated"]),
                payload: map(json!({
                    "id": format!("m{}", draw.below(2)),
                    "followsThreadSelection": true,
                    "n": n,
                })),
                ..Event::default()
            })
            .collect();
        let selected = pick_bool(&mut draw, 2);
        let notification = pick_bool(&mut draw, 2).then(|| json!({ "summary": "Wake" }));
        let mut restored = events.clone();
        restore_retried(&mut restored, "m0", selected, notification.as_ref());
        let target = events
            .iter()
            .position(|event| event.kind == "message.updated" && event.payload["id"] == "m0");
        for (at, (before, after)) in events.iter().zip(&restored).enumerate() {
            if Some(at) != target {
                assert_eq!(before.payload, after.payload, "case {case}: event {at}");
                continue;
            }
            assert_eq!(
                after.payload.contains_key("followsThreadSelection"),
                !selected,
                "case {case}"
            );
            assert_eq!(
                after.payload.get("notification"),
                notification.as_ref(),
                "case {case}"
            );
        }
    }
}
