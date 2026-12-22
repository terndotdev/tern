//! Invariants for `turns::session_events` and the project settings a run follows: an event of a
//! turn is never taken for the session's own, a provider thread or command is ingested only for
//! the thread its session serves, each thread keeps only its latest suggestion, and a project's
//! own setting wins over the server's.

use serde_json::{Value, json};

use super::{CASES, Draw};
use crate::turns::continuation::continues;
use crate::turns::session_events::{
    MAX_PROMPT_SUGGESTIONS, ingested_for, keep_suggestion, scoped_thread, suggestion,
};
use crate::turns::stream::Mode;

#[test]
fn invariant_only_an_event_of_no_turn_is_taken_for_the_sessions_own() {
    let mut draw = Draw::new(0x5EED_4821);
    let mut taken = 0;
    for _ in 0..CASES {
        let id =
            |draw: &mut Draw, id: &str| *draw.pick(&[&Value::Null, &json!(id)]) == &Value::Null;
        let (no_run, no_turn, no_request) =
            (id(&mut draw, "r"), id(&mut draw, "t"), id(&mut draw, "q"));
        let or_null = |none: bool, id: &str| if none { Value::Null } else { json!(id) };
        let scoped = draw.pick(&[json!(true), json!(false), Value::Null]).clone();
        let item = *draw.pick(&[
            "command_execution",
            "approval_request",
            "user_input_request",
            "assistant_message",
        ]);
        let kind = *draw.pick(&[
            "provider_thread.updated",
            "runtime_request.updated",
            "node.updated",
            "turn_item.updated",
            "message.updated",
        ]);
        let event = json!({
            "type": kind, "sessionScoped": scoped, "threadId": "request",
            "providerThread": { "appThreadId": "thread" },
            "runtimeRequest": { "providerTurnId": or_null(no_turn, "t") },
            "node": {
                "threadId": "node", "runId": or_null(no_run, "r"),
                "runtimeRequestId": or_null(no_request, "q"),
            },
            "turnItem": { "threadId": "item", "type": item, "runId": or_null(no_run, "r") },
        });
        let expected = match kind {
            "provider_thread.updated" => (scoped == true).then_some("thread"),
            "runtime_request.updated" => no_turn.then_some("request"),
            "node.updated" => (no_run && !no_request).then_some("node"),
            "turn_item.updated" => match item {
                "command_execution" => (scoped == true).then_some("item"),
                "assistant_message" => None,
                _ => no_run.then_some("item"),
            },
            _ => None,
        };
        assert_eq!(scoped_thread(&event).as_deref(), expected, "{event}");
        taken += usize::from(expected.is_some());

        let own = kind == "provider_thread.updated"
            || kind == "turn_item.updated" && item == "command_execution";
        assert!(ingested_for(&event, "t1", "t1"), "{event}");
        assert_eq!(ingested_for(&event, "t1", "t2"), !own, "{event}");
    }
    assert!(taken > 0, "no event was the session's own");
}

#[test]
fn invariant_each_thread_keeps_its_latest_suggestion_and_the_most_recent_threads_stay() {
    let mut draw = Draw::new(0x5EED_4822);
    let mut kept = Vec::new();
    let mut latest: Vec<(String, usize)> = Vec::new();
    for text in 0..CASES * 2 {
        let thread = format!("t{}", draw.below(MAX_PROMPT_SUGGESTIONS + 40));
        let event = json!({ "threadId": thread, "runId": "r", "text": text });
        keep_suggestion(&mut kept, suggestion(&event).unwrap());
        latest.retain(|(other, _)| *other != thread);
        latest.push((thread, text));
        let recent = &latest[latest.len().saturating_sub(MAX_PROMPT_SUGGESTIONS)..];
        assert_eq!(kept.len(), recent.len());
        assert!(
            kept.iter()
                .zip(recent)
                .all(|((thread, kept), (other, text))| thread == other
                    && *kept == json!({ "runId": "r", "text": text }))
        );
    }
    assert_eq!(kept.len(), MAX_PROMPT_SUGGESTIONS);
    assert_eq!(suggestion(&json!({ "text": "of no thread" })), None);
}

#[test]
fn invariant_a_projects_own_setting_wins_over_the_servers() {
    let flags = [Value::Null, json!(true), json!(false)];
    let modes = [Value::Null, json!("turn"), json!("paragraph")];
    for project in 0..3 {
        for server in 0..3 {
            let settings = json!({
                "continueThreadsAfterServerUpdate": flags[server],
                "responseStreamingMode": modes[server],
                "projectSettingsOverrides": { "p1": {
                    "continueThreadsAfterServerUpdate": flags[project],
                    "responseStreamingMode": modes[project],
                } },
            });
            for (id, chosen) in [
                ("p1", if project == 0 { server } else { project }),
                ("p2", server),
            ] {
                assert_eq!(continues(&settings, id), chosen != 2, "{id} {settings}");
                let turn = Mode::of(&settings, id) == Mode::Turn;
                assert_eq!(turn, chosen == 1, "{id} {settings}");
            }
        }
    }
}
