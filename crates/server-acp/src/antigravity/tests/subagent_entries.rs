//! Ported from upstream's `AntigravityChildWork.test.ts`: a child's transcript as the subagent
//! timeline's entries.

use serde_json::{Value, json};
use tern_server_acp_core::flavor::{TranscriptEntry, TranscriptKind, TranscriptRequest};
use tern_server_acp_core::model::AcpToolCallStatus;

use super::assert_matches;
use super::native_kit::{CHILD, ROOT, write_brain, write_swarm_worker, write_transcript};
use crate::antigravity::native::AppDataDir;
use crate::antigravity::native::child_work::read_subagent_transcript;
use crate::antigravity::native::entries::{EntryOptions, transcript_to_subagent_entries};

fn entries(contents: &str, prompt: &str, finalize: bool) -> Vec<TranscriptEntry> {
    transcript_to_subagent_entries(
        contents,
        EntryOptions {
            prompt,
            finalize,
            ..EntryOptions::default()
        },
    )
}

fn kinds(entries: &[TranscriptEntry]) -> Vec<&'static str> {
    entries.iter().map(|entry| entry.kind.name()).collect()
}

fn tool_json(entry: &TranscriptEntry) -> Value {
    match &entry.kind {
        TranscriptKind::Tool { tool_call, .. } => tool_call.to_json(),
        other => panic!("expected a tool, got {other:?}"),
    }
}

fn text_of(entry: &TranscriptEntry) -> &str {
    match &entry.kind {
        TranscriptKind::Reasoning { text, .. }
        | TranscriptKind::AssistantMessage { text }
        | TranscriptKind::UserMessage { text } => text,
        TranscriptKind::Error { message } => message,
        TranscriptKind::Tool { .. } => panic!("a tool has no text"),
    }
}

// A backtracking parser takes tens of seconds here.
#[test]
fn parses_an_unterminated_inter_agent_message_with_a_long_whitespace_run_in_linear_time() {
    let line = json!({
        "step_index": 1,
        "type": "SYSTEM_MESSAGE",
        "content": format!("<SYSTEM_MESSAGE>\n[Message] sender=root content=hi{}x", " ".repeat(200_000)),
    })
    .to_string();
    let entries = entries(&line, "launch", false);
    assert_eq!(kinds(&entries), ["user_message"]);
    assert!(text_of(&entries[0]).starts_with("hi"));
}

#[test]
fn maps_child_transcript_steps_into_thinking_tool_user_assistant_and_error_entries() {
    let transcript = [
        // Step 0's launch envelope is left out: the child thread's prompt already shows it.
        json!({
            "step_index": 0, "source": "SYSTEM", "type": "SYSTEM_MESSAGE", "status": "DONE",
            "created_at": "2026-11-26T01:33:44Z",
            "content": "The following is a <SYSTEM_MESSAGE>...\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=2026-11-26T01:33:44Z sender=root priority=MESSAGE_PRIORITY_HIGH content=Read README.md and fix the typo\n</SYSTEM_MESSAGE>",
        }),
        json!({
            "step_index": 1, "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE",
            "created_at": "2026-11-26T01:33:45Z",
            "thinking": "Inspect README.md first and check lines.",
            "tool_calls": [
                { "name": "read_file", "args": { "Path": "\"/project/README.md\"" } },
                { "name": "edit_file", "args": { "Path": "\"/project/README.md\"", "Target": "\"teh\"", "Replacement": "\"the\"" } },
                { "name": "run_command", "args": { "CommandLine": "\"npm test\"", "Cwd": "\"/project\"", "toolSummary": "\"Run tests\"" } },
                { "name": "grep_search", "args": { "Query": "\"marker\"", "SearchPath": "\"/project/src\"" } },
                { "name": "search_web", "args": { "query": "\"antigravity acp\"" } },
                { "name": "read_url_content", "args": { "Url": "\"https://example.com/docs\"" } },
            ],
        }),
        json!({
            "step_index": 2, "source": "MODEL", "type": "GENERIC", "status": "DONE",
            "created_at": "2026-11-26T01:33:46Z",
            "content": "Created At: 2026-11-26T02:33:46+01:00\nCompleted At: 2026-11-26T02:33:47+01:00\n1: teh readme",
        }),
        json!({ "step_index": 3, "source": "MODEL", "type": "GENERIC", "status": "DONE", "created_at": "2026-11-26T01:33:47Z", "content": "Edited README.md" }),
        json!({
            "step_index": 4, "source": "MODEL", "type": "GENERIC", "status": "ERROR",
            "created_at": "2026-11-26T01:33:48Z",
            "error": "Command exited with code 1",
            "content": "Created At: 2026-11-26T02:33:48+01:00\nEncountered error in step execution: Command exited with code 1",
        }),
        json!({ "step_index": 5, "source": "MODEL", "type": "GENERIC", "status": "DONE", "created_at": "2026-11-26T01:33:49Z", "content": "src/index.ts:10:marker" }),
        json!({ "step_index": 6, "source": "MODEL", "type": "GENERIC", "status": "DONE", "created_at": "2026-11-26T01:33:50Z", "content": "See https://example.com/acp" }),
        // Step 7, read_url_content's result, is missing: live it runs, finalized it was interrupted.
        // Internal harness reminders are left out; inter-agent [Message] updates become user messages.
        json!({
            "step_index": 8, "source": "SYSTEM", "type": "SYSTEM_MESSAGE", "status": "DONE",
            "content": "The following is a <SYSTEM_MESSAGE>...\n\n<SYSTEM_MESSAGE>\nReminder: work efficiently.\n</SYSTEM_MESSAGE>",
        }),
        json!({
            "step_index": 9, "source": "SYSTEM", "type": "SYSTEM_MESSAGE", "status": "DONE",
            "created_at": "2026-11-26T01:33:52Z",
            "content": "The following is a <SYSTEM_MESSAGE>...\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=2026-11-26T01:33:52Z sender=root priority=MESSAGE_PRIORITY_HIGH content=Also check CHANGELOG.md\n</SYSTEM_MESSAGE>",
        }),
        json!({ "step_index": 10, "source": "SYSTEM", "type": "CHECKPOINT", "status": "DONE" }),
        json!({
            "step_index": 11, "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE",
            "created_at": "2026-11-26T01:33:55Z",
            "content": "Fixed the typo in README.md and checked CHANGELOG.md.",
        }),
        json!({ "step_index": 12, "source": "SYSTEM", "type": "ERROR_MESSAGE", "status": "ERROR", "error": "Transient warning" }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");

    let live = entries(&transcript, "Read README.md and fix the typo", false);
    assert_eq!(
        kinds(&live),
        [
            "reasoning",
            "tool",
            "tool",
            "tool",
            "tool",
            "tool",
            "tool",
            "user_message",
            "assistant_message",
            "error",
        ]
    );
    assert_eq!(
        text_of(&live[0]),
        "Inspect README.md first and check lines."
    );
    assert_matches(
        &tool_json(&live[1]),
        &json!({
            "kind": "read",
            "status": "completed",
            "data": { "locations": [{ "path": "/project/README.md" }], "rawOutput": "1: teh readme" },
        }),
    );
    assert_eq!(
        live[1].created_at.as_deref(),
        Some("2026-11-26T01:33:46.000Z")
    );
    assert_matches(
        &tool_json(&live[2]),
        &json!({
            "kind": "edit",
            "status": "completed",
            "data": {
                "locations": [{ "path": "/project/README.md" }],
                "content": [{ "type": "diff", "path": "/project/README.md", "oldText": "teh", "newText": "the" }],
            },
        }),
    );
    assert_matches(
        &tool_json(&live[3]),
        &json!({
            "kind": "execute",
            "status": "failed",
            "command": "npm test",
            "title": "Run tests",
            "data": { "rawOutput": "Command exited with code 1" },
        }),
    );
    assert_matches(
        &tool_json(&live[4]),
        &json!({
            "kind": "search",
            "status": "completed",
            "data": {
                "rawInput": { "query": "marker", "pattern": "marker", "path": "/project/src" },
                "locations": [{ "path": "/project/src" }],
            },
        }),
    );
    assert_matches(
        &tool_json(&live[5]),
        &json!({ "kind": "search", "title": "Web search", "status": "completed" }),
    );
    assert_matches(&tool_json(&live[6]), &json!({ "status": "inProgress" }));
    assert_eq!(text_of(&live[7]), "Also check CHANGELOG.md");
    assert_eq!(
        text_of(&live[8]),
        "Fixed the typo in README.md and checked CHANGELOG.md."
    );

    let finalized = entries(&transcript, "Read README.md and fix the typo", true);
    assert!(matches!(
        &finalized[6].kind,
        TranscriptKind::Tool { tool_call, interrupted: true }
            if tool_call.status == Some(AcpToolCallStatus::Failed)
    ));

    let checkpoint_mid_tool = [
        json!({
            "step_index": 1, "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE",
            "tool_calls": [{ "name": "read_file", "args": { "Path": "\"/project/a.ts\"" } }],
        }),
        json!({ "step_index": 2, "source": "SYSTEM", "type": "CHECKPOINT", "status": "DONE" }),
        json!({ "step_index": 3, "source": "MODEL", "type": "GENERIC", "status": "DONE", "content": "export const a = 1;" }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    let checkpoint_entries = entries(&checkpoint_mid_tool, "Read a.ts", false);
    assert_eq!(checkpoint_entries.len(), 1);
    assert_matches(
        &tool_json(&checkpoint_entries[0]),
        &json!({ "kind": "read", "status": "completed", "data": { "rawOutput": "export const a = 1;" } }),
    );
}

#[test]
fn reads_detached_and_direct_child_session_transcripts() {
    let profile = tempfile::tempdir().unwrap();
    let profile = profile.path();
    write_brain(
        profile,
        &[
            ROOT,
            ".system_generated",
            "subagents",
            &format!("{CHILD}.json"),
        ],
        &json!({ "conversationId": CHILD, "subagentDescriptor": { "role": "Researcher" } }),
    );
    write_brain(
        profile,
        &[CHILD, ".system_generated", "messages", "launch.json"],
        &json!({
            "sender": ROOT,
            "content": "Check package.json",
            "sourceMetadata": {
                "tool": {
                    "toolCall": {
                        "id": "call_sub_1",
                        "name": "invoke_subagent",
                        "argumentsJson": json!({ "Role": "Researcher", "Prompt": "Check package.json" }).to_string(),
                    },
                },
            },
        }),
    );
    write_transcript(
        profile,
        CHILD,
        &[
            json!({ "step_index": 0, "type": "SYSTEM_MESSAGE", "status": "DONE", "content": "Check package.json" }),
            json!({
                "step_index": 1, "type": "PLANNER_RESPONSE", "status": "DONE",
                "thinking": "Reading package.json now.",
                "tool_calls": [{ "name": "read_file", "args": { "Path": "\"/project/package.json\"" } }],
            }),
            json!({ "step_index": 2, "type": "GENERIC", "status": "DONE", "content": "{\"name\":\"demo\"}" }),
            json!({ "step_index": 3, "type": "PLANNER_RESPONSE", "status": "DONE", "content": "Package name is demo." }),
        ],
    );
    let request = |native_task_id: &str, child_session_id: Option<&str>, title: &str, finalize| {
        TranscriptRequest {
            session_id: ROOT.to_owned(),
            native_task_id: native_task_id.to_owned(),
            child_session_id: child_session_id.map(str::to_owned),
            launch_title: Some(title.to_owned()),
            launch_prompt: "Check package.json".to_owned(),
            siblings: Vec::new(),
            finalize,
        }
    };

    let detached = read_subagent_transcript(
        profile,
        AppDataDir::Managed,
        &request("call_sub_1", None, "Researcher", false),
    );
    assert_eq!(kinds(&detached), ["reasoning", "tool", "assistant_message"]);
    // A lone child's ids and key already name it, so a sibling appearing later renames nothing.
    assert!(
        detached
            .iter()
            .all(|entry| entry.child_key.as_deref() == Some(CHILD))
    );
    assert!(
        detached
            .iter()
            .all(|entry| entry.item_id.starts_with(&format!("{CHILD}:")))
    );

    // The direct child session works without a subagents/ inbox record, as for a swarm worker.
    let direct = read_subagent_transcript(
        profile,
        AppDataDir::Managed,
        &request("call_swarm_unknown", Some(CHILD), "@worker", true),
    );
    assert_eq!(kinds(&direct), ["reasoning", "tool", "assistant_message"]);
}

#[test]
fn labels_and_orders_the_entries_of_several_children_by_time() {
    let profile = tempfile::tempdir().unwrap();
    let profile = profile.path();
    let args = json!({ "action": "add", "name": "shard", "tasks": ["One", "Two"] });
    let (one, two) = (
        "11111111-1111-4000-8000-111111111111",
        "22222222-2222-4000-8000-222222222222",
    );
    write_swarm_worker(profile, one, "shard-1", "call_batch", &args, "unused");
    write_swarm_worker(profile, two, "shard-2", "call_batch", &args, "unused");
    let planner = |index: u64, at: Option<&str>, content: &str| {
        let mut step = json!({ "step_index": index, "type": "PLANNER_RESPONSE", "status": "DONE", "content": content });
        if let Some(at) = at {
            step["created_at"] = json!(at);
        }
        step
    };
    write_transcript(
        profile,
        one,
        &[
            planner(1, Some("2026-11-26T01:33:45Z"), "a1"),
            planner(2, None, "a2"),
            planner(3, Some("2026-11-26T01:33:50Z"), "a3"),
        ],
    );
    write_transcript(
        profile,
        two,
        &[planner(1, Some("2026-11-26T01:33:47Z"), "b1")],
    );
    let entries = read_subagent_transcript(
        profile,
        AppDataDir::Managed,
        &TranscriptRequest {
            session_id: ROOT.to_owned(),
            native_task_id: "call_batch".to_owned(),
            child_session_id: None,
            launch_title: None,
            launch_prompt: String::new(),
            siblings: Vec::new(),
            finalize: false,
        },
    );
    // An undated entry keeps its child's previous time; each shows under its worker's label.
    let texts: Vec<&str> = entries.iter().map(text_of).collect();
    assert_eq!(
        texts,
        [
            "**@shard-1**\n\na1",
            "**@shard-1**\n\na2",
            "**@shard-2**\n\nb1",
            "**@shard-1**\n\na3",
        ]
    );
    let keys: Vec<&str> = entries
        .iter()
        .filter_map(|entry| entry.child_key.as_deref())
        .collect();
    assert_eq!(keys, [one, one, two, one]);
    assert_eq!(entries[1].item_id, format!("{one}:step:2:assistant"));
}
