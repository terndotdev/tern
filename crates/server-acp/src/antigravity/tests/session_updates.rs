//! agy's `toolSummary` on tern MCP calls.

use serde_json::{Value, json};
use tern_server_acp_core::model::merge_tool_call_state;

use super::parse_tool_update;
use crate::antigravity::{normalize_antigravity_session_update, normalize_antigravity_tool_call};

#[test]
fn keeps_array_inputs_and_distinguishes_clear_content_from_omitted_content() {
    let tool_call = |update: Value| {
        parse_tool_update(normalize_antigravity_session_update(json!({
            "sessionId": "s1", "update": update,
        })))
        .0
    };
    let input = json!(["first", {"key": "second"}]);
    let started = tool_call(json!({
        "sessionUpdate": "tool_call", "toolCallId": "t1",
        "rawInput": input,
        "content": [{ "type": "content", "content": { "type": "text", "text": "Draft" } }],
    }));
    let unchanged = merge_tool_call_state(
        Some(&started),
        &tool_call(json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "t1", "rawInput": {},
        })),
    );
    assert_eq!(unchanged.data["rawInput"], input);
    assert_eq!(unchanged.data["content"], started.data["content"]);
    let cleared = merge_tool_call_state(
        Some(&unchanged),
        &tool_call(json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "t1", "content": null,
        })),
    );
    assert!(cleared.data.get("content").is_none());
    assert_eq!(cleared.data["rawInput"], input);
}

#[test]
fn marks_text_omitted_by_the_shared_content_budget() {
    let entry = |text: String| {
        json!({
            "type": "content", "content": { "type": "text", "text": text }
        })
    };
    let normal = entry("a".repeat(8_000));
    // Each entry also spends budget on the "content" and "text" type strings.
    let exact = entry("b".repeat(32_000 - 3 * 8_000 - 4 * ("content".len() + "text".len())));
    let notice = entry("[Additional tool output truncated]".to_owned());
    for (last, expected) in [
        (None, None),
        (Some(entry("dropped".to_owned())), Some(&notice)),
    ] {
        let content: Vec<_> = std::iter::repeat_n(normal.clone(), 3)
            .chain([exact.clone()])
            .chain(last)
            .collect();
        let normalized = normalize_antigravity_session_update(json!({
            "sessionId": "s1",
            "update": { "sessionUpdate": "tool_call", "toolCallId": "t1", "content": content },
        }));
        let kept = normalized["update"]["content"].as_array().unwrap();
        assert!(kept[..3].iter().all(|entry| entry == &normal));
        assert!(kept[3] == exact);
        assert_eq!(kept.get(4), expected);
    }
}

fn normalized_raw_input(update: Value, normalize_first: bool) -> Value {
    let notification = json!({ "sessionId": "session-1", "update": update });
    let notification = if normalize_first {
        normalize_antigravity_session_update(notification)
    } else {
        notification
    };
    let (tool_call, _) = parse_tool_update(notification);
    normalize_antigravity_tool_call(tool_call).data["rawInput"].clone()
}

#[test]
fn drops_agys_tool_summary_from_tern_mcp_call_arguments_only() {
    let tern_call = normalized_raw_input(
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_tern_send",
            "title": "Run mcp_tern_send_to_user",
            "kind": "other",
            "status": "in_progress",
            "rawInput": { "message": "Hello", "toolSummary": "Send greeting" },
        }),
        true,
    );
    assert_eq!(tern_call, json!({ "message": "Hello" }));

    let proxied = normalized_raw_input(
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_tern_proxy_send",
            "title": "Run mcp_tern_tool_call",
            "kind": "other",
            "status": "in_progress",
            "rawInput": {
                "name": "send_to_user",
                "arguments": { "message": "Hello", "toolSummary": "Nested summary" },
                "toolSummary": "Outer summary",
            },
        }),
        true,
    );
    assert_eq!(
        proxied,
        json!({ "name": "send_to_user", "arguments": { "message": "Hello" } })
    );

    let call_mcp_proxied = normalized_raw_input(
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_tern_call_mcp_proxy_send",
            "title": "MCP Tool tool_call",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": {
                "ServerName": "tern",
                "ToolName": "tool_call",
                "Arguments": {
                    "name": "send_to_user",
                    "arguments": { "message": "Hello", "toolSummary": "Nested summary" },
                    "toolSummary": "Outer summary",
                },
            },
        }),
        true,
    );
    assert_eq!(
        call_mcp_proxied,
        json!({
            "ServerName": "tern",
            "ToolName": "tool_call",
            "Arguments": { "name": "send_to_user", "arguments": { "message": "Hello" } },
        })
    );

    // Upstream's test leaves this one unnormalized; a titled non-tern call keeps its summary either
    // way.
    for normalize_first in [false, true] {
        let foreign = normalized_raw_input(
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call_other",
                "title": "Run mcp_other_send_to_user",
                "kind": "other",
                "status": "in_progress",
                "rawInput": { "message": "Hello", "toolSummary": "Send greeting" },
            }),
            normalize_first,
        );
        assert_eq!(
            foreign,
            json!({ "message": "Hello", "toolSummary": "Send greeting" })
        );
    }
}
