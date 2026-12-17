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
    SteerMessage, UsageLimitFacts, create, model_switch_since, steer_mode,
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
