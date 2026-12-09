//! "native Antigravity subagent tools".

use serde_json::json;

use super::state;
use crate::antigravity::{
    AntigravitySubagentCall, antigravity_subagent_output, classify_antigravity_subagent_tool_call,
    normalize_antigravity_tool_call,
};

#[test]
fn recognizes_only_native_invocation_titles_and_excludes_mcp_tools() {
    let call = |title: &str, kind: &str| {
        state(json!({ "toolCallId": "trajectory:4", "kind": kind, "title": title, "data": {} }))
    };
    let mcp = json!({ "update": { "_meta": { "is_mcp_tool_call": true } } });
    for title in [
        "Running start_subagent",
        "Run start_subagent?",
        "Running invoke_subagent",
        "Run invoke_subagent?",
    ] {
        let tool_call = call(title, "other");
        assert_eq!(
            classify_antigravity_subagent_tool_call(&tool_call, Some(&json!({}))),
            Some(AntigravitySubagentCall::Subagent)
        );
        assert_eq!(
            classify_antigravity_subagent_tool_call(&tool_call, Some(&mcp)),
            Some(AntigravitySubagentCall::Mcp)
        );
    }
    for title in [
        "Running subagent",
        "start_subagent",
        "Run command",
        "Running manage_task",
    ] {
        assert_eq!(
            classify_antigravity_subagent_tool_call(&call(title, "other"), Some(&json!({}))),
            None
        );
    }
    assert_eq!(
        classify_antigravity_subagent_tool_call(
            &call("Running start_subagent", "execute"),
            Some(&json!({}))
        ),
        None
    );
}

#[test]
fn recognizes_history_starts_and_bounds_the_launch_output() {
    let output = |raw_output| {
        antigravity_subagent_output(&state(
            json!({ "toolCallId": "trajectory:4", "data": { "rawOutput": raw_output } }),
        ))
    };
    assert_eq!(
        output(json!("  Finished review.  ")).as_deref(),
        Some("Finished review.")
    );
    let result = output(json!(format!("{}The result.", "x".repeat(16_000)))).unwrap();
    assert!(result.len() < 8_100);
    assert!(result.ends_with("The result."));
    assert_eq!(output(json!({})), None);
}

#[test]
fn classifies_swarm_worker_launches_and_formats_legacy_swarm_board_tools_cleanly() {
    let add_call = normalize_antigravity_tool_call(state(json!({
        "toolCallId": "swarm-add-1",
        "title": "Run swarm",
        "kind": "other",
        "status": "completed",
        "data": {
            "rawInput": { "action": "add", "name": "parser", "brief": "Audit parser module" },
            "rawOutput": { "status": "added", "name": "parser", "conversation_id": "child-1" },
        },
    })));
    assert_eq!(add_call.title.as_deref(), Some("Add swarm worker @parser"));
    assert_eq!(
        classify_antigravity_subagent_tool_call(&add_call, Some(&json!({}))),
        Some(AntigravitySubagentCall::Subagent)
    );
    let mcp_call = state(json!({
        "toolCallId": "swarm-mcp",
        "title": "Run swarm",
        "kind": "other",
        "data": { "rawInput": { "action": "add", "name": "parser" } },
    }));
    assert_eq!(
        classify_antigravity_subagent_tool_call(
            &mcp_call,
            Some(&json!({ "update": { "_meta": { "is_mcp_tool_call": true } } }))
        ),
        Some(AntigravitySubagentCall::Mcp)
    );

    let board_call = |id: &str, title: &str, raw_input| {
        normalize_antigravity_tool_call(state(json!({
            "toolCallId": id,
            "title": title,
            "kind": "other",
            "data": { "rawInput": raw_input },
        })))
    };
    let kill_call = board_call(
        "swarm-kill-1",
        "Run swarm",
        json!({ "action": "kill", "name": "parser" }),
    );
    assert_eq!(
        kill_call.title.as_deref(),
        Some("Stop swarm worker @parser")
    );
    assert_eq!(
        classify_antigravity_subagent_tool_call(&kill_call, Some(&json!({}))),
        None
    );

    let post_call = board_call(
        "swarm-post-1",
        "Run post_message",
        json!({ "channel": "backend", "text": "@coordinator done" }),
    );
    assert_eq!(post_call.title.as_deref(), Some("Post to #backend"));
    assert_eq!(
        classify_antigravity_subagent_tool_call(&post_call, Some(&json!({}))),
        None
    );

    let read_call = board_call("swarm-read-1", "Run read_board", json!({ "since": 1 }));
    assert_eq!(read_call.title.as_deref(), Some("Read swarm board"));
    assert_eq!(read_call.kind.as_deref(), Some("other"));

    let wait_call = board_call(
        "swarm-wait-1",
        "Run swarm_wait",
        json!({ "since": 2, "wake_on": "mentions" }),
    );
    assert_eq!(wait_call.title.as_deref(), Some("Wait for swarm board"));
    assert_eq!(wait_call.kind.as_deref(), Some("think"));
}
