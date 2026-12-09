//! Ported from upstream's `AntigravityChildWork.test.ts`: which detached children are still at
//! work, whether a reply is pending, and which model a session ran.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use serde_json::{Value, json};

use super::native_kit::{CHILD, ROOT, launch, write_brain, write_file, write_swarm_worker};
use crate::antigravity::native::AppDataDir;
use crate::antigravity::native::activity::{
    read_children_at_work, read_executed_model, read_pending_reply,
};

fn at_work(profile: &Path, tool_call_ids: &[&str]) -> Vec<String> {
    let ids: Vec<String> = tool_call_ids.iter().map(|id| (*id).to_owned()).collect();
    read_children_at_work(profile, AppDataDir::Managed, ROOT, &ids)
}

/// A detached child's record and the parent's launch message in its inbox.
fn write_child(
    profile: &Path,
    conversation_id: &str,
    role: &str,
    state: &str,
    call_id: &str,
    content: &str,
) {
    write_brain(
        profile,
        &[
            ROOT,
            ".system_generated",
            "subagents",
            &format!("{conversation_id}.json"),
        ],
        &json!({
            "conversationId": conversation_id,
            "subagentDescriptor": { "typeName": "research", "role": role },
            "state": state,
        }),
    );
    write_brain(
        profile,
        &[
            conversation_id,
            ".system_generated",
            "messages",
            "launch.json",
        ],
        &json!({
            "sender": ROOT,
            "content": content,
            "sourceMetadata": {
                "tool": { "conversationId": ROOT, "toolCall": { "id": call_id, "name": "invoke_subagent" } },
            },
        }),
    );
}

#[test]
fn counts_a_detached_child_killed_before_it_reported_as_no_longer_at_work() {
    let profile = tempfile::tempdir().unwrap();
    let killed = "0a591388-d9d9-439d-a2a0-90932fd25b39";
    // agy 1.5.13 `manage_subagents(kill)` only rewrites the record's state; nothing reaches the
    // parent's inbox.
    let launch = launch();
    write_child(
        profile.path(),
        CHILD,
        &launch.role,
        "SUBAGENT_STATE_ALIVE",
        "call_alive",
        &launch.prompt,
    );
    write_child(
        profile.path(),
        killed,
        &launch.role,
        "SUBAGENT_STATE_KILLED",
        "call_killed",
        &launch.prompt,
    );
    assert_eq!(
        at_work(profile.path(), &["call_alive", "call_killed"]),
        ["call_alive"]
    );
}

#[test]
fn counts_a_detached_child_the_runtime_reported_idle_as_no_longer_at_work() {
    let profile = tempfile::tempdir().unwrap();
    // As agy 1.5.19 writes them when a `self` child ends its turn without send_message: the
    // record stays alive and the parent's inbox gets a `system` notice naming the child.
    write_child(
        profile.path(),
        CHILD,
        "self",
        "SUBAGENT_STATE_ALIVE",
        "call_idle",
        "Reply directly with PONG. Do not call send_message.",
    );
    assert_eq!(at_work(profile.path(), &["call_idle"]), ["call_idle"]);
    write_brain(
        profile.path(),
        &[ROOT, ".system_generated", "messages", "idle.json"],
        &json!({
            "id": "idle",
            "recipient": ROOT,
            "sender": "system",
            "priority": "MESSAGE_PRIORITY_HIGH",
            "content": format!("Subagent {CHILD} has gone idle. This was the subagent's most recent response: PONG"),
            "sourceMetadata": {
                "conversationId": CHILD,
                "stepIndex": 1,
                "rootConversationId": ROOT,
                "contentKind": "CONTENT_KIND_CONVERSATION",
            },
        }),
    );
    assert!(at_work(profile.path(), &["call_idle"]).is_empty());
}

#[test]
fn tracks_working_swarm_members_apart_from_parked_or_killed_ones() {
    let profile = tempfile::tempdir().unwrap();
    let profile = profile.path();
    let (one, two, killed) = (
        "11111111-1111-4000-8000-111111111111",
        "22222222-2222-4000-8000-222222222222",
        "33333333-3333-4000-8000-333333333333",
    );
    let batch = json!({ "action": "add", "name": "shard", "brief": "Inspect shard", "tasks": ["First shard", "Second shard"] });
    write_swarm_worker(
        profile,
        one,
        "shard-1",
        "call_batch",
        &batch,
        "shard-1 finished",
    );
    write_swarm_worker(
        profile,
        two,
        "shard-2",
        "call_batch",
        &batch,
        "shard-2 working",
    );
    write_swarm_worker(
        profile,
        killed,
        "retired",
        "call_retired",
        &json!({ "action": "add", "name": "retired", "brief": "Old task" }),
        "stopped",
    );
    let roster = |shard_two_wake: &str| {
        json!({
            "title": "Shard audit",
            "members": {
                "coordinator": { "conversation_id": ROOT, "role": "coordinator", "wake_mode": "mentions" },
                "shard-1": { "conversation_id": one, "role": "worker", "wake_mode": "mentions" },
                "shard-2": { "conversation_id": two, "role": "worker", "wake_mode": shard_two_wake },
                "retired": {
                    "conversation_id": killed,
                    "role": "worker",
                    "desired_state": "KILLED",
                    "phase": "KILLED",
                    "wake_mode": "working",
                },
            },
        })
    };
    let members = [ROOT, ".system_generated", "swarm", "members.json"];
    write_brain(profile, &members, &roster("working"));
    // shard-1 is parked on mentions and retired is killed; only shard-2 keeps call_batch active.
    assert_eq!(
        at_work(profile, &["call_batch", "call_retired"]),
        ["call_batch"]
    );
    write_brain(profile, &members, &roster("anything"));
    assert!(at_work(profile, &["call_batch", "call_retired"]).is_empty());
    // A roster that does not decode parks no one.
    write_brain(
        profile,
        &members,
        &json!({ "members": { "shard-1": "parked" } }),
    );
    assert_eq!(
        at_work(profile, &["call_batch", "call_retired"]),
        ["call_batch", "call_retired"]
    );
    // A worker named only by its session is at work under its direct id.
    assert_eq!(
        at_work(profile, &[&format!("swarm:{two}")]),
        [format!("swarm:{two}")]
    );
}

#[test]
fn proves_nothing_when_an_inbox_cannot_be_read() {
    let profile = tempfile::tempdir().unwrap();
    let launch = launch();
    write_child(
        profile.path(),
        CHILD,
        &launch.role,
        "SUBAGENT_STATE_ALIVE",
        "call_alive",
        &launch.prompt,
    );
    write_file(
        profile.path(),
        &[
            "antigravity-acp",
            "brain",
            CHILD,
            ".system_generated",
            "messages",
            "broken.json",
        ],
        "{not json",
    );
    assert!(at_work(profile.path(), &["call_alive"]).is_empty());
}

#[test]
fn detects_unread_high_priority_inbox_wakes_and_trailing_waking_system_messages() {
    let profile = tempfile::tempdir().unwrap();
    let profile = profile.path();
    let write = |segments: &[&str], body: &str| {
        let mut path = vec!["antigravity-acp", "brain", ROOT, ".system_generated"];
        path.extend_from_slice(segments);
        write_file(profile, &path, body)
    };
    let pending = || read_pending_reply(profile, AppDataDir::Managed, ROOT);

    // An empty profile or an invalid session id fails closed.
    assert!(!pending());
    assert!(!read_pending_reply(
        profile,
        AppDataDir::Managed,
        "../escape"
    ));

    // Low priority unread notices, such as a cancelled task or a server restart, do not wake the agent.
    write(
        &["messages", "low-1.json"],
        &json!({ "id": "low-1", "priority": "MESSAGE_PRIORITY_LOW", "sender": "system" })
            .to_string(),
    );
    assert!(!pending());

    // An unread high priority message is a queued wake.
    write(
        &["messages", "high-1.json"],
        &json!({ "id": "high-1", "priority": "MESSAGE_PRIORITY_HIGH", "sender": format!("{ROOT}/task-1") }).to_string(),
    );
    assert!(pending());

    // Once marked read and followed by a completed PLANNER_RESPONSE, nothing is pending.
    write(
        &["messages", "read.json"],
        &json!({ "high-1": true }).to_string(),
    );
    let step = |index: u64, step_type: &str, content: &str| json!({ "step_index": index, "type": step_type, "status": "DONE", "content": content });
    write(
        &["logs", "transcript.jsonl"],
        &format!("{}\n", step(1, "PLANNER_RESPONSE", "Done.")),
    );
    assert!(!pending());

    // A trailing waking SYSTEM_MESSAGE, even past a prefix over 64 KiB, means the reply is in flight.
    let filler = step(0, "GENERIC", &"x".repeat(8_000)).to_string();
    write(
        &["logs", "transcript.jsonl"],
        &format!(
            "{}\n{}\n",
            vec![filler; 12].join("\n"),
            step(
                2,
                "SYSTEM_MESSAGE",
                "priority=MESSAGE_PRIORITY_HIGH task-2 finished"
            )
        ),
    );
    assert!(pending());

    // A low priority trailing SYSTEM_MESSAGE does not hold the turn open.
    write(
        &["logs", "transcript.jsonl"],
        &format!(
            "{}\n",
            step(
                3,
                "SYSTEM_MESSAGE",
                "priority=MESSAGE_PRIORITY_LOW server restart notice"
            )
        ),
    );
    assert!(!pending());

    // A corrupt read.json fails closed rather than counting messages as unread.
    write(&["messages", "read.json"], "{not json");
    assert!(!pending());

    // A linked transcript fails closed.
    let outside = tempfile::tempdir().unwrap();
    let external = write_file(
        outside.path(),
        &["transcript.jsonl"],
        format!(
            "{}\n",
            step(4, "SYSTEM_MESSAGE", "priority=MESSAGE_PRIORITY_HIGH")
        ),
    );
    let transcript = write(&["logs", "transcript.jsonl"], "");
    fs::remove_file(&transcript).unwrap();
    symlink(&external, &transcript).unwrap();
    assert!(!pending());
}

#[test]
fn reads_the_model_the_latest_reply_since_the_last_prompt_ran_in_either_app_data_folder() {
    for app_data in [AppDataDir::Managed, AppDataDir::Local] {
        let profile = tempfile::tempdir().unwrap();
        let write = |lines: &[Value]| {
            let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
            write_file(
                profile.path(),
                &[
                    app_data.name(),
                    "brain",
                    ROOT,
                    ".system_generated",
                    "logs",
                    "transcript.jsonl",
                ],
                body,
            );
        };
        let model = || read_executed_model(profile.path(), app_data, ROOT);
        let reply = |index: u64, model: &str| json!({ "step_index": index, "type": "PLANNER_RESPONSE", "status": "DONE", "model": model });
        let prompt =
            |index: u64| json!({ "step_index": index, "type": "USER_INPUT", "content": "Go" });

        assert_eq!(model(), None);
        write(&[
            prompt(0),
            reply(1, "gemini-3-pro"),
            reply(2, " claude-sonnet-4-5 "),
            reply(3, " "),
        ]);
        assert_eq!(model().as_deref(), Some("claude-sonnet-4-5"));
        // A new prompt the model has not answered yet names no model.
        write(&[prompt(0), reply(1, "gemini-3-pro"), prompt(2)]);
        assert_eq!(model(), None);
    }
}
