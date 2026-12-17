use serde_json::{Map, json};

use super::*;
use crate::model::emission::{
    AcpToolCallEmitDecision, AcpToolCallEmitDecisionInput, decide_tool_call_update_emission,
    tool_call_progress_length,
};

fn call(detail: Option<&str>, status: Option<AcpToolCallStatus>) -> AcpToolCallState {
    AcpToolCallState {
        tool_call_id: "tool-1".to_owned(),
        title: Some("Grok Tool".to_owned()),
        status,
        detail: detail.map(str::to_owned),
        ..AcpToolCallState::default()
    }
}

fn decide(
    previous: Option<&AcpToolCallState>,
    next: &AcpToolCallState,
    last_emitted_detail_length: Option<usize>,
    skipped_since_emit: usize,
) -> AcpToolCallEmitDecision {
    decide_tool_call_update_emission(AcpToolCallEmitDecisionInput {
        previous,
        next,
        last_emitted_detail_length,
        skipped_since_emit,
    })
}

const EMIT: AcpToolCallEmitDecision = AcpToolCallEmitDecision {
    emit: true,
    skipped_since_emit: 0,
};

#[test]
fn always_emits_completed_and_failed_updates() {
    let running = call(Some("same"), Some(AcpToolCallStatus::InProgress));
    let completed = call(Some("same"), Some(AcpToolCallStatus::Completed));
    let failed = call(Some("same"), Some(AcpToolCallStatus::Failed));
    assert_eq!(decide(Some(&running), &completed, Some(4), 0), EMIT);
    assert_eq!(decide(Some(&running), &failed, Some(4), 3), EMIT);
}

#[test]
fn coalesces_command_updates_whose_output_grew_while_the_detail_stayed() {
    let command_call = |stdout: String| {
        let mut data = Map::new();
        data.insert("command".to_owned(), json!("ls"));
        data.insert(
            "content".to_owned(),
            json!([{ "type": "content", "content": { "type": "text", "text": stdout } }]),
        );
        AcpToolCallState {
            tool_call_id: "tool-1".to_owned(),
            title: Some("Ran command".to_owned()),
            status: Some(AcpToolCallStatus::InProgress),
            command: Some("ls".to_owned()),
            detail: Some("ls".to_owned()),
            data,
            ..AcpToolCallState::default()
        }
    };
    let mut previous: Option<AcpToolCallState> = None;
    let mut last = None;
    let mut skipped = 0;
    let mut emitted = Vec::new();
    for i in 1..=12 {
        let next = command_call("x".repeat(i));
        let decision = decide(previous.as_ref(), &next, last, skipped);
        skipped = decision.skipped_since_emit;
        if decision.emit {
            emitted.push(i);
            last = Some(tool_call_progress_length(&next));
        }
        previous = Some(next);
    }
    assert_eq!(emitted, [1, 11]);
}

#[test]
fn coalesces_small_deltas_until_the_coalesce_limit() {
    let mut previous: Option<AcpToolCallState> = None;
    let mut last = Some(0);
    let mut skipped = 0;
    let mut emitted = Vec::new();
    for i in 1..=12 {
        let next = call(Some(&"x".repeat(i)), Some(AcpToolCallStatus::InProgress));
        let decision = decide(previous.as_ref(), &next, last, skipped);
        skipped = decision.skipped_since_emit;
        if decision.emit {
            emitted.push(i);
            last = next.detail.as_deref().map(str::len);
        }
        previous = Some(next);
    }
    assert_eq!(emitted, [1, 11]);
}

#[test]
fn keeps_the_latest_snapshot_when_equal_length_updates_are_coalesced() {
    let mut previous = call(Some("frame-a"), Some(AcpToolCallStatus::InProgress));
    let last = Some(7);
    let mut skipped = 0;
    for detail in ["frame-b", "frame-c"] {
        let next = merge_tool_call_state(
            Some(&previous),
            &call(Some(detail), Some(AcpToolCallStatus::InProgress)),
        );
        let decision = decide(Some(&previous), &next, last, skipped);
        assert!(!decision.emit);
        skipped = decision.skipped_since_emit;
        previous = next;
    }
    let completed = merge_tool_call_state(
        Some(&previous),
        &call(None, Some(AcpToolCallStatus::Completed)),
    );
    assert_eq!(completed.detail.as_deref(), Some("frame-c"));
    assert_eq!(decide(Some(&previous), &completed, last, skipped), EMIT);
}

#[test]
fn coalesces_equal_normalized_output_even_when_repeated_on_the_wire() {
    let content = json!([{ "type": "content", "content": { "type": "text", "text": "same" } }]);
    let update = |content: Option<&Value>| {
        let mut update =
            json!({ "toolCallId": "tool-1", "kind": "other", "status": "in_progress" });
        if let Some(content) = content {
            update["content"] = content.clone();
        }
        update
    };
    let make = |update: &Value| {
        make_tool_call_state(ToolCallInput::of_update(update), None).expect("tool call")
    };
    let first = merge_tool_call_state(None, &make(&update(Some(&content))));
    let resent = merge_tool_call_state(Some(&first), &make(&update(Some(&content))));
    let repeated = decide(Some(&first), &resent, Some(0), 9);
    assert!(!repeated.emit);
    assert_eq!(repeated.skipped_since_emit, 9);
    let bare = merge_tool_call_state(Some(&resent), &make(&update(None)));
    assert!(!decide(Some(&resent), &bare, Some(0), 0).emit);

    let changed = merge_tool_call_state(Some(&bare), &make(&update(Some(&json!([])))));
    assert!(decide(Some(&bare), &changed, Some(0), 9).emit);
}

#[test]
fn extracts_commands_as_sent_or_trimmed() {
    let raw = json!({ "command": ["git", " status\r"] });
    assert_eq!(
        extract_tool_call_command(Some(&raw), None, None, false).as_deref(),
        Some("git status")
    );
    assert_eq!(
        extract_tool_call_command(Some(&raw), None, None, true).as_deref(),
        Some("git  status\r")
    );
    let executable = json!({ "executable": " bun ", "args": ["run", "x"] });
    assert_eq!(
        extract_tool_call_command(Some(&executable), None, None, false).as_deref(),
        Some("bun run x")
    );
    assert_eq!(
        extract_tool_call_command(None, Some("Run `ls -la`"), Some("execute"), false).as_deref(),
        Some("ls -la")
    );
    assert_eq!(
        extract_tool_call_command(None, Some("Run `ls -la`"), Some("read"), false),
        None
    );
}
