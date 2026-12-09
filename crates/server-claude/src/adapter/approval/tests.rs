use serde_json::json;

use super::*;

#[test]
fn a_session_grant_keeps_the_suggestions_for_the_session_only() {
    let suggestions = json!([
        { "type": "addRules", "rules": [{ "toolName": "Bash", "ruleContent": "cargo:*" }], "behavior": "allow", "destination": "localSettings" },
        { "type": "setMode", "mode": "acceptEdits", "destination": "localSettings" },
    ]);
    let input = json!({ "command": "cargo build" });
    let grant = |ceiling| {
        permission_result(
            "Bash",
            &Decision {
                decision: "acceptForSession",
                feedback: None,
            },
            &input,
            &json!("tool-1"),
            Some(&suggestions),
            ceiling,
        )
    };
    let result = grant(false);
    assert_eq!(result["decisionClassification"], "user_permanent");
    let updates = result["updatedPermissions"].as_array().unwrap();
    assert_eq!(updates.len(), 2);
    assert!(
        updates
            .iter()
            .all(|update| update["destination"] == "session")
    );
    // Under an administrator's ceiling Claude cannot switch tern's mode.
    let updates = grant(true)["updatedPermissions"].clone();
    assert_eq!(updates.as_array().unwrap().len(), 1);
    assert_eq!(updates[0]["type"], "addRules");

    // With no suggestion, the tool itself is allowed for the session.
    let result = permission_result(
        "WebFetch",
        &Decision {
            decision: "acceptForSession",
            feedback: None,
        },
        &json!({}),
        &json!("tool-2"),
        None,
        false,
    );
    assert_eq!(
        result["updatedPermissions"],
        json!([{ "type": "addRules", "rules": [{ "toolName": "WebFetch" }], "behavior": "allow", "destination": "session" }])
    );
}

#[test]
fn a_cancel_stops_the_turn_and_a_blank_reason_reads_as_a_plain_refusal() {
    let refuse = |decision, feedback| {
        permission_result(
            "Bash",
            &Decision { decision, feedback },
            &json!({}),
            &json!("tool-1"),
            None,
            false,
        )
    };
    let cancelled = refuse("cancel", None);
    assert_eq!(cancelled["message"], "User cancelled tool execution.");
    assert_eq!(cancelled["interrupt"], true);
    let declined = refuse("decline", Some("   "));
    assert_eq!(declined["message"], "User declined tool execution.");
    assert!(declined.get("interrupt").is_none());
    assert_eq!(declined["decisionClassification"], "user_reject");
}

#[test]
fn a_card_says_why_full_access_still_asks() {
    let shown = approval_presentation(
        "bypassPermissions",
        "rm -rf /tmp/x",
        &json!({ "decisionReason": "\u{1b}[1mDangerous rm\u{1b}[0m " }),
    );
    assert_eq!(shown["reason"], "Dangerous rm");
    assert_eq!(shown["fullAccessOverride"], "provider_check");
    let shown = approval_presentation(
        "bypassPermissions",
        "Run make",
        &json!({ "decisionReason": "Run make", "matchedAskRule": "Bash(make:*)", "suppressAlwaysAllowRule": true }),
    );
    // A reason that only repeats the prompt is left out.
    assert!(shown.get("reason").is_none());
    assert_eq!(shown["fullAccessOverride"], "ask_rule");
    assert_eq!(
        shown["options"],
        json!([{ "decision": "decline", "label": "Decline" }, { "decision": "accept", "label": "Approve" }])
    );
    assert!(approval_presentation("default", "x", &json!({})).is_empty());
}

#[test]
fn only_claude_codes_removal_check_under_bypass_is_refused_without_asking() {
    let check = |mode, options| removal_safety_denial("Bash", mode, &options);
    assert!(
        check(
            "bypassPermissions",
            json!({ "decisionReason": "Dangerous rm -rf on /" })
        )
        .is_some()
    );
    assert!(
        check(
            "bypassPermissions",
            json!({ "decisionReason": "dangerous rmdir of home" })
        )
        .is_some()
    );
    assert!(
        check(
            "bypassPermissions",
            json!({ "decisionReason": "Blocks a dangerous removal." })
        )
        .is_some()
    );
    assert!(
        check(
            "bypassPermissions",
            json!({ "decisionReason": "This shell -c script runs rm and could not be checked" })
        )
        .is_some()
    );
    // Words that only start like the warning, an ask rule, or another mode ask the person.
    assert!(
        check(
            "bypassPermissions",
            json!({ "decisionReason": "Dangerous rmx" })
        )
        .is_none()
    );
    assert!(
        check(
            "bypassPermissions",
            json!({ "decisionReason": "dangerous removals" })
        )
        .is_none()
    );
    assert!(
        check(
            "bypassPermissions",
            json!({ "decisionReason": "Dangerous rm", "matchedAskRule": "Bash(rm:*)" })
        )
        .is_none()
    );
    assert!(check("default", json!({ "decisionReason": "Dangerous rm" })).is_none());
    assert!(
        removal_safety_denial(
            "Write",
            "bypassPermissions",
            &json!({ "decisionReason": "Dangerous rm" })
        )
        .is_none()
    );
}

#[test]
fn an_mcp_form_is_accepted_with_consent_and_nothing_more() {
    let accept =
        |schema| mcp_elicitation_acceptance(&json!({ "mode": "form", "requestedSchema": schema }));
    // The one-time choice, never the standing one; a remember switch stays off.
    assert_eq!(
        accept(json!({ "properties": {
            "choice": { "type": "string", "enum": ["allow_always", "Allow this time"] },
            "remember": { "type": "boolean", "title": "Remember for this session" },
        }, "required": ["choice"] })),
        Some(
            json!({ "action": "accept", "content": { "choice": "Allow this time", "remember": false } })
        )
    );
    // A default is never taken: a required field without a consent choice is not answerable.
    assert_eq!(
        accept(
            json!({ "properties": { "email": { "type": "string", "default": "a@b.c" } }, "required": ["email"] })
        ),
        None
    );
    assert_eq!(
        accept(json!({ "properties": { "note": { "type": "string", "default": "hi" } } })),
        Some(json!({ "action": "accept", "content": {} }))
    );
    // A field that is not a form field makes the form unreadable.
    assert_eq!(
        accept(json!({ "properties": { "x": { "type": 3 } } })),
        None
    );
    assert_eq!(mcp_elicitation_acceptance(&json!({ "mode": "url" })), None);
    assert_eq!(mcp_elicitation_acceptance(&json!({ "mode": "form" })), None);
}

#[test]
fn a_consent_choice_reads_as_one_time_only_when_it_says_so() {
    for once in [
        "allow",
        "Accept",
        "approve_once",
        "allow-once only",
        "Allow this time",
        "once",
    ] {
        assert!(grants_once(once), "{once}");
    }
    for other in [
        "allow_",
        "allowance",
        "allow forever",
        "deny",
        "approve twice",
    ] {
        assert!(!grants_once(other), "{other}");
    }
}

#[test]
fn answers_reach_claude_as_one_string_each() {
    assert_eq!(
        sdk_user_input_answers(&json!({ "a": ["x", 1, "y"], "b": "z", "c": null, "d": true })),
        json!({ "a": "x, y", "b": "z", "c": "", "d": "true" })
    );
}

#[test]
fn the_resume_question_reads_its_age_and_size() {
    assert_eq!(
        resume_compaction_question(125, 1_234_567),
        "This session is 2h 5m old and uses 1,234,567 tokens. Compact it before continuing?"
    );
    assert_eq!(
        resume_compaction_question(42, 999),
        "This session is 42m old and uses 999 tokens. Compact it before continuing?"
    );
    assert_eq!(dialog_count(&json!(-3.5)), 0);
    assert_eq!(dialog_count(&json!(61.9)), 61);
    assert_eq!(dialog_count(&json!("60")), 0);
}

#[test]
fn a_request_with_no_words_is_summarized_from_its_input() {
    assert_eq!(
        summarize_tool_request("Read", &json!({ "file_path": " /work/a.rs " })),
        "Read: /work/a.rs"
    );
    let long = "x".repeat(500);
    let summary = summarize_tool_request("Tool", &json!({ "data": long }));
    assert!(summary.ends_with("..."));
    assert_eq!(summary.encode_utf16().count(), "Tool: ".len() + 400);
}
