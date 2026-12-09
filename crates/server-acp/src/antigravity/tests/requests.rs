//! "Antigravity permissions and questions".

use serde_json::{Map, Value, json};

use super::with;
use crate::antigravity::{
    antigravity_approval_options, extract_antigravity_user_input_question,
    is_antigravity_user_input_request, make_antigravity_user_input_response,
};

fn question_request() -> Value {
    json!({
        "sessionId": "session-1",
        "toolCall": {
            "toolCallId": "interaction_9960062f",
            "status": "pending",
            "title": "Which result label should be used for the verification?",
            "rawInput": {},
        },
        "options": [
            { "optionId": "1", "name": "Verified", "kind": "allow_once" },
            { "optionId": "2", "name": "Needs review", "kind": "allow_once" },
        ],
    })
}

fn permission_request() -> Value {
    json!({
        "sessionId": "session-1",
        "toolCall": { "toolCallId": "command-1", "kind": "execute", "title": "Run command" },
        "options": [
            { "optionId": "remember-this-command", "name": "Allow always", "kind": "allow_always" },
            { "optionId": "run-this-time", "name": "Allow", "kind": "allow_once" },
            { "optionId": "stop-this-command", "name": "Deny", "kind": "reject_once" },
        ],
    })
}

fn answer(value: Value) -> Map<String, Value> {
    let mut answers = Map::new();
    answers.insert("interaction_9960062f".to_owned(), value);
    answers
}

fn selected(option_id: &str) -> Option<Value> {
    Some(json!({ "outcome": { "outcome": "selected", "optionId": option_id } }))
}

fn question_json(request: &Value) -> Option<Value> {
    extract_antigravity_user_input_question(request).map(|question| json!(question))
}

#[test]
fn surfaces_the_agents_prompt_injection_warning_on_the_remembered_approval() {
    let risky = with(
        &permission_request(),
        json!({ "options": [
            {
                "optionId": "remember-this-command",
                "name": "Allow Always (risky)",
                "kind": "allow_always",
                "_meta": { "agy.security.warning": {
                    "severity": "high",
                    "risk": "prompt_injection",
                    "title": "Allowing always can be risky",
                    "message": "Untrusted files could re-run this action without asking.",
                } },
            },
            { "optionId": "run-this-time", "name": "Allow", "kind": "allow_once" },
            { "optionId": "stop-this-command", "name": "Deny", "kind": "reject_once" },
        ] }),
    );
    assert_eq!(
        antigravity_approval_options(&risky),
        vec![
            json!({ "decision": "accept", "label": "Allow once" }),
            json!({
                "decision": "acceptForSession",
                "label": "Allow for this thread",
                "warning": "Untrusted files could re-run this action without asking.",
            }),
            json!({ "decision": "decline", "label": "Deny" }),
            json!({ "decision": "cancel", "label": "Cancel" }),
        ]
    );
    assert!(
        antigravity_approval_options(&permission_request())[1]
            .get("warning")
            .is_none()
    );
}

#[test]
fn routes_the_captured_native_question_to_single_choice_input_not_approval() {
    assert!(is_antigravity_user_input_request(&question_request()));
    assert_eq!(
        question_json(&question_request()),
        Some(json!({
            "id": "interaction_9960062f",
            "header": "Question",
            "question": "Which result label should be used for the verification?",
            "multiSelect": false,
            "allowCustomAnswer": false,
            "options": [
                { "value": "1", "label": "Verified", "description": "Verified" },
                { "value": "2", "label": "Needs review", "description": "Needs review" },
            ],
        }))
    );
    assert_eq!(question_json(&permission_request()), None);
}

#[test]
fn returns_exact_opaque_ids_and_accepts_a_unique_label_from_an_older_client() {
    for value in [json!("1"), json!(["1"]), json!("Verified")] {
        assert_eq!(
            make_antigravity_user_input_response(&question_request(), &answer(value)),
            selected("1")
        );
    }
    let request = with(
        &question_request(),
        json!({ "options": [{ "optionId": " choice: opaque ", "name": "Keep", "kind": "allow_once" }] }),
    );
    assert_eq!(
        make_antigravity_user_input_response(&request, &answer(json!(" choice: opaque "))),
        selected(" choice: opaque ")
    );
}

#[test]
fn does_not_treat_a_questions_reject_choice_as_cancellation() {
    let request = with(
        &question_request(),
        json!({ "options": [{ "optionId": "deny", "name": "Do not trust", "kind": "reject_once" }] }),
    );
    assert_eq!(
        make_antigravity_user_input_response(&request, &answer(json!("deny"))),
        selected("deny")
    );
}

#[test]
fn preserves_duplicate_labels_and_rejects_ambiguous_label_answers() {
    let request = with(
        &question_request(),
        json!({ "options": [
            { "optionId": "1", "name": "Same label", "kind": "allow_once" },
            { "optionId": "2", "name": "Same label", "kind": "allow_once" },
        ] }),
    );
    let values: Vec<_> = extract_antigravity_user_input_question(&request)
        .unwrap()
        .options
        .into_iter()
        .map(|option| option.value)
        .collect();
    assert_eq!(values, [Some("1".to_owned()), Some("2".to_owned())]);
    assert_eq!(
        make_antigravity_user_input_response(&request, &answer(json!("Same label"))),
        None
    );
    assert_eq!(
        make_antigravity_user_input_response(&request, &answer(json!("2"))),
        selected("2")
    );
}

#[test]
fn keeps_the_question_open_for_an_unsupported_answer() {
    assert_eq!(
        make_antigravity_user_input_response(&question_request(), &Map::new()),
        None
    );
    for value in [
        json!(null),
        json!(""),
        json!("arbitrary answer"),
        json!([]),
        json!(["1", "2"]),
        json!({ "answer": "1" }),
        json!(1),
    ] {
        assert_eq!(
            make_antigravity_user_input_response(&question_request(), &answer(value.clone())),
            None,
            "{value}"
        );
    }
}

#[test]
fn rejects_missing_or_duplicate_native_option_ids() {
    for option_id in ["", "1"] {
        let request = with(
            &question_request(),
            json!({ "options": [
                { "optionId": "1", "name": "Verified", "kind": "allow_once" },
                { "optionId": option_id, "name": "Needs review", "kind": "allow_once" },
            ] }),
        );
        assert_eq!(question_json(&request), None);
        assert_eq!(
            make_antigravity_user_input_response(&request, &answer(json!("1"))),
            None
        );
    }
}

#[test]
fn bounds_question_text_without_changing_choice_ids() {
    let title = format!("{}🧪", "Q".repeat(7_994));
    let label = format!("{}🧪", "O".repeat(506));
    let mut request = question_request();
    request["toolCall"]["title"] = json!(format!("{title}🚀 continued"));
    request["options"] = json!([{
        "optionId": "stable-choice",
        "name": format!("{label}🚀 continued"),
        "kind": "allow_once",
    }]);
    let question = extract_antigravity_user_input_question(&request).unwrap();
    assert_eq!(question.question, format!("{title}..."));
    assert_eq!(
        json!(question.options),
        json!([{
            "value": "stable-choice",
            "label": format!("{label}..."),
            "description": format!("{label}..."),
        }])
    );
    assert_eq!(
        make_antigravity_user_input_response(&request, &answer(json!(format!("{label}...")))),
        selected("stable-choice")
    );
}
