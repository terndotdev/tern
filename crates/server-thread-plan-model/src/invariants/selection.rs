//! Invariants for `turns::selection`: a change to another instance hands the conversation over
//! and lets go of the other instances' sessions, one on the thread's own instance asks the
//! adapter only when there is a session to switch and something changes, and a plan releases only
//! live sessions, never the one that keeps running.

use serde_json::{Value, json};

use super::{CASES, Draw};
use crate::turns::selection::{Bound, Change, Context, Plan, Transition, classified, is_live};

const INSTANCES: &[&str] = &["codex", "work", "claude"];

fn selection(draw: &mut Draw) -> Value {
    json!({ "instanceId": draw.pick(INSTANCES), "model": draw.pick(&["a", "b"]) })
}

fn context(draw: &mut Draw) -> Context {
    Context {
        current: selection(draw),
        sessions: (0..draw.below(5))
            .map(|index| Bound {
                id: format!("s{index}"),
                instance_id: (*draw.pick(INSTANCES)).to_owned(),
                live: is_live(draw.pick(&["ready", "running", "stopped", "error"])),
                capabilities: json!({ "session": format!("s{index}") }),
            })
            .collect(),
        native_provider_thread: draw.below(2) == 0,
    }
}

/// The live sessions that `keep` picks.
fn live(context: &Context, keep: impl Fn(&Bound) -> bool) -> Vec<String> {
    context
        .sessions
        .iter()
        .filter(|session| session.live && keep(session))
        .map(|session| session.id.clone())
        .collect()
}

#[test]
fn invariant_a_change_of_instance_hands_over_only_to_one_a_turn_runs_on() {
    let mut draw = Draw::new(0x5EED_4811);
    for _ in 0..CASES {
        let context = context(&mut draw);
        let instance = *draw.pick(INSTANCES);
        assert_eq!(
            context.changes_instance(&json!({ "instanceId": instance, "model": "b" })),
            context.current["instanceId"] != instance
        );
        let runs = draw.below(2) == 0;
        let plan = context.to_another_instance(instance, true, || runs);
        assert!(plan.instance_changed && plan.has_current);
        assert_eq!(plan.missing_adapter, None);
        if runs {
            assert_eq!(plan.transition, Transition::CreateWithHandoff);
            let others = live(&context, |session| session.instance_id != instance);
            assert_eq!(plan.release, others, "{context:?}");
        } else {
            // A refused change leaves every session as it is.
            assert!(matches!(&plan.transition, Transition::Reject(why) if !why.is_empty()));
            assert!(plan.release.is_empty());
        }
        let missing = context.to_another_instance(instance, false, || panic!("not registered"));
        assert_eq!(missing.missing_adapter.as_deref(), Some(instance));
        assert!(missing.release.is_empty());
    }
}

#[test]
fn invariant_an_adapter_is_asked_only_of_a_change_to_a_session_the_thread_had() {
    let mut draw = Draw::new(0x5EED_4812);
    let mut asked = 0;
    for _ in 0..CASES {
        let context = context(&mut draw);
        let instance = context.current["instanceId"].as_str().unwrap();
        let target = json!({ "instanceId": instance, "model": draw.pick(&["a", "b"]) });
        let mine: Vec<&Bound> = context
            .sessions
            .iter()
            .filter(|session| session.instance_id == instance)
            .collect();
        let running = mine.iter().find(|session| session.live);
        let label = format!("{context:?} {target}");
        let expected = if running.is_none() && !context.native_provider_thread {
            Change::Decided(Transition::CreateWithHandoff)
        } else if context.current == target {
            Change::Decided(Transition::Reuse)
        } else if let Some(session) = running.or(mine.first()) {
            // The live session answers for the change, before a newer one that ended.
            asked += 1;
            Change::Asked(&session.capabilities)
        } else {
            Change::Decided(Transition::SwitchModelInSession)
        };
        assert_eq!(context.on_its_instance(&target), expected, "{label}");
    }
    assert!(asked > 0, "no adapter was asked");
}

#[test]
fn invariant_a_plan_releases_only_the_live_sessions_its_transition_ends() {
    let mut draw = Draw::new(0x5EED_4813);
    for _ in 0..CASES {
        let context = context(&mut draw);
        let instance = context.current["instanceId"].as_str().unwrap();
        let transition = draw
            .pick(&[
                Transition::Reuse,
                Transition::SwitchModelInSession,
                Transition::RestartAndResume,
                Transition::CreateWithHandoff,
                Transition::Reject("no".into()),
            ])
            .clone();
        let applies = vec!["s9".to_owned()];
        let plan = context.plan(&context.current, transition.clone(), applies.clone());
        assert!(["stopped", "error"].iter().all(|ended| !is_live(ended)) && is_live("ready"));
        let mine = live(&context, |session| session.instance_id == instance);
        let release = match transition {
            // Only the session it restarts: another of the thread's stays up.
            Transition::RestartAndResume => mine.first().cloned().into_iter().collect(),
            Transition::CreateWithHandoff => {
                live(&context, |session| session.instance_id != instance)
            }
            _ => Vec::new(),
        };
        let expected = Plan {
            transition,
            has_current: !mine.is_empty() || context.native_provider_thread,
            instance_changed: false,
            missing_adapter: None,
            release,
            applies_in_session: applies,
        };
        assert_eq!(plan, expected, "{context:?}");
    }
}

#[test]
fn invariant_an_answer_that_names_no_transition_is_a_refusal_with_a_reason() {
    let named = |kind: &str| classified(&json!({ "type": kind, "reason": "why" }));
    assert_eq!(
        named("apply_on_next_turn"),
        Transition::SwitchModelInSession
    );
    assert_eq!(named("restart_session"), Transition::RestartAndResume);
    assert_eq!(named("create_with_handoff"), Transition::CreateWithHandoff);
    assert_eq!(named("reject"), Transition::Reject("why".into()));
    for answer in [
        Value::Null,
        json!({}),
        json!({ "type": "later" }),
        json!("reject"),
    ] {
        assert!(
            matches!(classified(&answer), Transition::Reject(why) if !why.is_empty()),
            "{answer}"
        );
    }
}
