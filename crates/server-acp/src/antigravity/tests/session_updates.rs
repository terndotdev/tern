//! agy's `toolSummary` on T3 MCP calls.

use serde_json::{Value, json};

use super::parse_tool_update;
use crate::antigravity::{normalize_antigravity_session_update, normalize_antigravity_tool_call};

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
fn drops_agys_tool_summary_from_t3_mcp_call_arguments_only() {
    let t3_call = normalized_raw_input(
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_t3_send",
            "title": "Run mcp_t3-code_send_to_user",
            "kind": "other",
            "status": "in_progress",
            "rawInput": { "message": "Hello", "toolSummary": "Send greeting" },
        }),
        true,
    );
    assert_eq!(t3_call, json!({ "message": "Hello" }));

    let proxied = normalized_raw_input(
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_t3_proxy_send",
            "title": "Run mcp_t3-code_tool_call",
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
            "toolCallId": "call_t3_call_mcp_proxy_send",
            "title": "MCP Tool tool_call",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": {
                "ServerName": "t3-code",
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
            "ServerName": "t3-code",
            "ToolName": "tool_call",
            "Arguments": { "name": "send_to_user", "arguments": { "message": "Hello" } },
        })
    );

    // Upstream's test leaves this one unnormalized; a titled non-T3 call keeps its summary either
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
