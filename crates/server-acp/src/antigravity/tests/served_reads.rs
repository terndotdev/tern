//! "Antigravity served reads", `ask_question` forms and `update_steps` plans.

use serde_json::{Map, Value, json};

use super::assert_matches;
use crate::antigravity::{
    AntigravityReadRepair, AntigravityUpdateStepsPlans, extract_antigravity_elicitation_form,
    normalize_antigravity_session_update,
};

fn announce(reads: &mut AntigravityReadRepair, tool_call_id: &str) -> Value {
    reads.repair(json!({
        "sessionId": "session-1",
        "update": {
            "sessionUpdate": "tool_call",
            "toolCallId": tool_call_id,
            "title": "Running client_view_file",
            "kind": "read",
            "status": "in_progress",
            "locations": [{ "path": "/repo/a.ts" }],
        },
    }))
}

fn flush(reads: &mut AntigravityReadRepair, tool_call_id: &str) -> Value {
    reads.repair(json!({
        "sessionId": "session-1",
        "update": {
            "sessionUpdate": "tool_call_update",
            "toolCallId": tool_call_id,
            "status": "failed",
            "rawOutput": "Tool execution failed",
        },
    }))["update"]
        .clone()
}

#[test]
fn credits_a_read_tern_served_before_the_agent_announced_it() {
    let mut reads = AntigravityReadRepair::new();
    assert_eq!(reads.attempted("/repo/a.ts", true), None);
    let announced = announce(&mut reads, "call_late");
    assert_matches(&announced["update"], &json!({ "status": "completed" }));
    assert_eq!(
        flush(&mut reads, "call_late"),
        json!({ "sessionUpdate": "tool_call_update", "toolCallId": "call_late", "status": "completed" })
    );
}

#[test]
fn forgets_an_earlier_turns_unannounced_served_read() {
    let mut reads = AntigravityReadRepair::new();
    reads.attempted("/repo/a.ts", true);
    reads.reset();
    announce(&mut reads, "call_refused");
    assert_eq!(reads.attempted("/repo/a.ts", false), None);
    assert_matches(
        &flush(&mut reads, "call_refused"),
        &json!({ "status": "failed" }),
    );
}

#[test]
fn drops_an_earlier_turns_unanswered_read_so_a_new_turns_served_read_gets_the_credit() {
    let mut reads = AntigravityReadRepair::new();
    announce(&mut reads, "call_abandoned");
    reads.reset();
    announce(&mut reads, "call_current");
    let served = reads.attempted("/repo/a.ts", true).unwrap();
    assert_eq!(
        (served.session_id.as_str(), served.tool_call_id.as_str()),
        ("session-1", "call_current")
    );
    assert_eq!(
        flush(&mut reads, "call_current"),
        json!({ "sessionUpdate": "tool_call_update", "toolCallId": "call_current", "status": "completed" })
    );
}

// From `AntigravityAdapterV2.test.ts`.
#[test]
fn shows_each_ask_question_question_as_the_question_body_not_the_generic_form_message() {
    // agy's ask_question puts each question in its field's title, with no description, and a
    // generic count in the form message.
    let choice = |title: &str| {
        json!({
            "type": "string",
            "title": title,
            "oneOf": [{ "const": "npm", "title": "npm" }, { "const": "pnpm", "title": "pnpm" }],
        })
    };
    let form = extract_antigravity_elicitation_form(&json!({
        "sessionId": "session-1",
        "mode": "form",
        "message": "The agent has 2 questions.",
        "requestedSchema": {
            "type": "object",
            "properties": {
                "q0": choice("Which package manager should this new TypeScript project use?"),
                "q0_other": { "type": "string", "title": "Other" },
                "q1": choice("Which package manager should the docs site use?"),
                "q1_other": { "type": "string", "title": "Other" },
            },
        },
    }))
    .unwrap();
    let questions: Vec<&str> = form
        .questions
        .iter()
        .map(|question| question.question.as_str())
        .collect();
    assert_eq!(
        questions,
        [
            "Which package manager should this new TypeScript project use?",
            "Which package manager should the docs site use?",
        ]
    );
    for question in &form.questions {
        assert_ne!(question.header, question.question);
    }
    let mut answers = Map::new();
    answers.insert("q0".to_owned(), json!("pnpm"));
    answers.insert("q1".to_owned(), json!("npm"));
    assert_eq!(
        (form.respond)(&answers),
        json!({ "action": "accept", "content": { "q0": "pnpm", "q1": "npm" } })
    );
}

// From `AntigravityAdapterV2.test.ts`: agy 1.5.15 and 1.5.16 report the checklist only as tool
// calls, never as ACP `plan`.
#[test]
fn shows_update_steps_calls_as_plans_not_tool_rows() {
    let mut plans = AntigravityUpdateStepsPlans::new();
    let calls = [
        json!([
            { "title": "Create a.txt", "status": "in_progress" },
            { "title": "Create b.txt", "status": "pending" },
        ]),
        json!([
            { "title": "Create a.txt", "status": "done" },
            { "title": "Create b.txt", "status": "in_progress" },
        ]),
    ];
    let mut shown = Vec::new();
    for (index, steps) in calls.into_iter().enumerate() {
        let tool_call_id = format!("update-steps-{}", index + 1);
        for update in [
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": tool_call_id,
                "title": "Run update_steps",
                "kind": "other",
                "status": "in_progress",
                "rawInput": { "steps": steps },
            }),
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": tool_call_id, "status": "completed" }),
        ] {
            let notification = normalize_antigravity_session_update(
                json!({ "sessionId": "mock-session-1", "update": update }),
            );
            shown.extend(plans.apply(notification));
        }
    }
    let entry = |content: &str, status: &str| json!({ "content": content, "priority": "medium", "status": status });
    let plan = |entries: Vec<Value>| json!({ "sessionId": "mock-session-1", "update": { "sessionUpdate": "plan", "entries": entries } });
    assert_eq!(
        shown,
        [
            plan(vec![
                entry("Create a.txt", "in_progress"),
                entry("Create b.txt", "pending")
            ]),
            plan(vec![
                entry("Create a.txt", "completed"),
                entry("Create b.txt", "in_progress")
            ]),
        ]
    );
    // Other notifications pass through.
    let message = json!({ "sessionId": "s", "update": { "sessionUpdate": "agent_message_chunk" } });
    assert_eq!(plans.apply(message.clone()), Some(message));
}
