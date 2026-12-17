//! "native Antigravity subagent tools": the titles legacy swarm tools show.

use serde_json::{Value, json};
use tern_server_acp_core::model::AcpToolCallState;

use super::state;
use crate::antigravity::normalize_antigravity_tool_call;

fn board_call(id: &str, title: &str, raw_input: Value) -> AcpToolCallState {
    normalize_antigravity_tool_call(state(json!({
        "toolCallId": id,
        "title": title,
        "kind": "other",
        "data": { "rawInput": raw_input },
    })))
}

#[test]
fn formats_legacy_swarm_board_tools_cleanly() {
    let add_call = board_call(
        "swarm-add-1",
        "Run swarm",
        json!({ "action": "add", "name": "parser", "brief": "Audit parser module" }),
    );
    assert_eq!(add_call.title.as_deref(), Some("Add swarm worker @parser"));
    assert_eq!(
        add_call.data["meta"],
        json!({ "antigravity": { "swarm": { "tool": "swarm", "action": "add" } } })
    );

    let kill_call = board_call(
        "swarm-kill-1",
        "Run swarm",
        json!({ "action": "kill", "name": "parser" }),
    );
    assert_eq!(
        kill_call.title.as_deref(),
        Some("Stop swarm worker @parser")
    );

    let post_call = board_call(
        "swarm-post-1",
        "Run post_message",
        json!({ "channel": "backend", "text": "@coordinator done" }),
    );
    assert_eq!(post_call.title.as_deref(), Some("Post to #backend"));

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
