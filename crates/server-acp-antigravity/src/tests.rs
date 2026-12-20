//! Ported from upstream's `AntigravityEditLocation.test.ts` and `AntigravityProtocol.test.ts`.
//!
//! The tests that set file modes run on Unix. Links are made on every OS ([`symlink`]).

mod activity;
mod auth;
mod child_work;
mod client_files;
mod edit_location;
#[cfg(unix)]
mod local;
mod native_kit;
mod prompt;
mod requests;
mod runtime_temp;
mod served_reads;
mod session_updates;
mod subagent_entries;
mod subagents;
mod support;
mod swarm;
mod tool_results;
mod turn_outcome;

use serde_json::{Value, json};
use tern_server_acp_core::model::{
    AcpParsedSessionEvent, AcpToolCallState, AcpToolCallStatus, parse_session_update_event,
};

use crate::normalize_antigravity_session_update;

/// Makes a link at `link` to `target`. Windows tells a folder's link from a
/// file's, and lets only Developer Mode or an administrator make one, as CI's
/// runners are.
fn symlink(
    target: impl AsRef<std::path::Path>,
    link: impl AsRef<std::path::Path>,
) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        let link = link.as_ref();
        let resolved = link.parent().unwrap_or(link).join(target.as_ref());
        if resolved.is_dir() {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }
}

/// A tool call state written as upstream's tests write one.
fn state(value: Value) -> AcpToolCallState {
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    AcpToolCallState {
        tool_call_id: text("toolCallId").unwrap_or_default(),
        kind: text("kind"),
        title: text("title"),
        command: text("command"),
        detail: text("detail"),
        status: text("status").map(|status| match status.as_str() {
            "pending" => AcpToolCallStatus::Pending,
            "inProgress" => AcpToolCallStatus::InProgress,
            "completed" => AcpToolCallStatus::Completed,
            "failed" => AcpToolCallStatus::Failed,
            other => panic!("unknown status {other}"),
        }),
        data: value
            .get("data")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        ..AcpToolCallState::default()
    }
}

/// `parseToolUpdate`: the tool call a normalized notification updates, and its raw payload.
fn parse_tool_update(notification: Value) -> (AcpToolCallState, Value) {
    let parsed = parse_session_update_event(&normalize_antigravity_session_update(notification));
    match parsed.events.into_iter().next() {
        Some(AcpParsedSessionEvent::ToolCallUpdated {
            tool_call,
            raw_payload,
        }) => (tool_call, raw_payload),
        other => panic!("expected a tool update, got {other:?}"),
    }
}

/// `toMatchObject`: every field `expected` names matches; arrays match entry by entry.
fn matches_object(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => expected.iter().all(|(key, value)| {
            actual
                .get(key)
                .is_some_and(|actual| matches_object(actual, value))
        }),
        (Value::Array(actual), Value::Array(expected)) => {
            actual.len() == expected.len()
                && actual
                    .iter()
                    .zip(expected)
                    .all(|(actual, expected)| matches_object(actual, expected))
        }
        _ => actual == expected,
    }
}

#[track_caller]
fn assert_matches(actual: &Value, expected: &Value) {
    assert!(
        matches_object(actual, expected),
        "{actual:#}\ndoes not match\n{expected:#}"
    );
}

/// `{ ...base, ...extra }`.
fn with(base: &Value, extra: Value) -> Value {
    let mut base = base.clone();
    for (key, value) in extra.as_object().expect("an object") {
        base[key] = value.clone();
    }
    base
}

fn command_started() -> Value {
    json!({
        "sessionId": "session-1",
        "update": {
            "sessionUpdate": "tool_call",
            "toolCallId": "fc28d0af6ad14be8bbba20f4258d4d3e",
            "title": "run_command",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "CommandLine": "cat probe.txt", "Cwd": "/workspace" },
        },
    })
}

fn command_completed() -> Value {
    json!({
        "sessionId": "session-1",
        "update": {
            "toolCallId": "fc28d0af6ad14be8bbba20f4258d4d3e",
            "status": "completed",
            "rawOutput": {
                "commandLine": "cat probe.txt",
                "workingDir": "/workspace",
                "exitCode": 0,
                "exit_code": 0,
                "combinedOutput": "after\n",
                "formatted_output": "after\n",
            },
            "sessionUpdate": "tool_call_update",
        },
    })
}

/// The notification with its update's fields replaced.
fn with_update(notification: &Value, extra: Value) -> Value {
    let mut notification = notification.clone();
    notification["update"] = with(&notification["update"], extra);
    notification
}
