//! Subagents, for a flavor that reports them: a spawn makes a child thread, the child's own
//! session shows in it, its end reads the transcript once more, and one still working when the
//! turn ends goes idle or waits for the next turn.

use std::sync::{Arc, Mutex, OnceLock};
use std::thread::ThreadId;

use serde_json::{Value, json};
use tern_server_acp_core::flavor::{
    Flavor, SubagentStatus, SubagentUpdate, TranscriptEntry, TranscriptKind, TranscriptRequest,
};
use tern_server_acp_core::model::{AcpToolCallState, AcpToolCallStatus};
use tern_server_provider::event::SessionEvent;

use super::tests::{Harness, opened_with, start};

/// A flavor whose `task` tool calls are subagents: `rawInput` holds the prompt and the child's
/// session, `rawOutput` the result. Its transcript shows only on the read that finalizes.
#[derive(Default)]
struct Tasks {
    idle_on_completion: bool,
    transcript: Mutex<Vec<TranscriptEntry>>,
    /// The test's runtime runs on one thread, which holds the session's lock while it
    /// projects; a read made there blocked it.
    worker: OnceLock<ThreadId>,
    /// Whether each read that finalizes ran on that thread.
    reads_on_worker: Mutex<Vec<bool>>,
}

impl Flavor for Tasks {
    fn extract_subagent_update(&self, tool_call: &AcpToolCallState) -> Option<SubagentUpdate> {
        if tool_call.kind.as_deref() != Some("task") {
            return None;
        }
        let input = tool_call.data.get("rawInput")?;
        let status = match tool_call.status {
            Some(AcpToolCallStatus::Pending) => SubagentStatus::Pending,
            Some(AcpToolCallStatus::Completed) => SubagentStatus::Completed,
            Some(AcpToolCallStatus::Failed) => SubagentStatus::Failed,
            _ => SubagentStatus::Running,
        };
        Some(SubagentUpdate {
            native_task_id: tool_call.tool_call_id.clone(),
            prompt: input["prompt"].as_str().unwrap_or_default().to_owned(),
            title: None,
            model: None,
            status,
            child_session_id: input["session"].as_str().map(str::to_owned),
            result: tool_call
                .data
                .get("rawOutput")
                .and_then(|output| output["result"].as_str())
                .map(str::to_owned),
            suppress_normal_tool: None,
        })
    }

    fn reports_subagents(&self) -> bool {
        true
    }

    fn subagents_idle_on_turn_completion(&self) -> bool {
        self.idle_on_completion
    }

    fn reads_subagent_transcripts(&self) -> bool {
        true
    }

    fn read_subagent_transcript(
        &self,
        request: &TranscriptRequest,
    ) -> Result<Vec<TranscriptEntry>, String> {
        Ok(if request.finalize {
            let on_worker = self.worker.get() == Some(&std::thread::current().id());
            self.reads_on_worker.lock().unwrap().push(on_worker);
            self.transcript.lock().unwrap().clone()
        } else {
            Vec::new()
        })
    }
}

async fn opened(flavor: &Arc<Tasks>) -> Harness {
    let _ = flavor.worker.set(std::thread::current().id());
    opened_with(
        "full-access",
        json!({ "protocolVersion": 1, "agentCapabilities": {} }),
        flavor.clone(),
    )
    .await
}

/// Waits until the carried-over subagent has `status`, recorded or shown.
async fn carried_over_as(harness: &Harness, status: SubagentStatus) {
    loop {
        {
            let state = harness.runtime.session.lock();
            let carried = state.carryover.as_ref().and_then(|carryover| {
                let key = *carryover.subagents.first()?;
                state
                    .subagents
                    .get(key)
                    .map(|subagent| subagent.task.status)
            });
            if carried == Some(status) {
                return;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

/// The events up to the first one `matches` accepts, that one last.
async fn until(harness: &mut Harness, matches: impl Fn(&Value) -> bool) -> Vec<Value> {
    let mut seen = Vec::new();
    loop {
        if let SessionEvent::Event { event, .. } = harness.events.recv().await.expect("an event") {
            let found = matches(&event);
            seen.push(event);
            if found {
                return seen;
            }
        }
    }
}

fn subagent(status: &'static str) -> impl Fn(&Value) -> bool {
    move |event| event["type"] == "subagent.updated" && event["subagent"]["status"] == status
}

fn message_in(thread_id: &str, role: &'static str) -> impl Fn(&Value) -> bool {
    let thread_id = thread_id.to_owned();
    move |event| {
        event["type"] == "message.updated"
            && event["message"]["threadId"] == thread_id.as_str()
            && event["message"]["role"] == role
    }
}

/// The root's `task` call, `status`, starting a child on session `c1`.
async fn task(harness: &mut Harness, update: &str, status: &str, output: Value) {
    harness
        .agent
        .update(
            "s1",
            json!({
                "sessionUpdate": update,
                "toolCallId": "task-1",
                "kind": "task",
                "title": "Find bugs",
                "status": status,
                "rawInput": { "prompt": "find bugs", "session": "c1" },
                "rawOutput": output,
            }),
        )
        .await
        .unwrap();
}

/// Spawns the subagent; returns its child thread's id.
async fn spawn(harness: &mut Harness) -> String {
    task(harness, "tool_call", "in_progress", Value::Null).await;
    let events = until(harness, subagent("running")).await;
    let created = events
        .iter()
        .find(|event| event["type"] == "app_thread.created")
        .expect("the child thread");
    created["appThread"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_spawned_subagent_shows_in_a_child_thread_of_its_own() {
    let flavor = Arc::new(Tasks::default());
    let mut harness = opened(&flavor).await;
    let (prompt, _) = start(&mut harness, "review", "full-access").await;
    task(&mut harness, "tool_call", "in_progress", Value::Null).await;
    let events = until(&mut harness, subagent("running")).await;
    let child = events
        .iter()
        .find(|event| event["type"] == "app_thread.created")
        .expect("the child thread")["appThread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(child, "t1");
    // The child thread opens with the prompt it was given, from the parent thread.
    let given = events
        .iter()
        .find(|event| message_in(&child, "user")(event))
        .expect("the prompt");
    assert_eq!(given["message"]["text"], "find bugs");
    assert_eq!(given["message"]["senderThreadId"], "t1");
    // The subagent shows as itself, not as the tool call that started it.
    assert!(!events.iter().any(|event| {
        event["type"] == "turn_item.updated" && event["turnItem"]["type"] == "dynamic_tool"
    }));
    let record = &events.last().unwrap()["subagent"];
    assert_eq!(record["threadId"], "t1");
    assert_eq!(record["childThreadId"], child.as_str());
    assert_eq!(record["prompt"], "find bugs");

    // What the child's own session says and does shows in the child thread.
    harness
        .agent
        .update(
            "c1",
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Found one." },
            }),
        )
        .await
        .unwrap();
    let reply = until(&mut harness, message_in(&child, "assistant")).await;
    assert_eq!(reply.last().unwrap()["message"]["text"], "Found one.");
    harness
        .agent
        .update(
            "c1",
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "read-1",
                "kind": "read",
                "title": "Read a.rs",
                "status": "completed",
            }),
        )
        .await
        .unwrap();
    let tool = until(&mut harness, |event| {
        event["type"] == "turn_item.updated" && event["turnItem"]["type"] == "dynamic_tool"
    })
    .await;
    let tool = &tool.last().unwrap()["turnItem"];
    assert_eq!(tool["threadId"], child.as_str());
    assert_eq!(tool["status"], "completed");

    // Its end reads the transcript once more before it shows.
    *flavor.transcript.lock().unwrap() = vec![TranscriptEntry {
        item_id: "e1".into(),
        kind: TranscriptKind::AssistantMessage {
            text: "Two bugs.".into(),
        },
        created_at: None,
        child_key: None,
    }];
    task(
        &mut harness,
        "tool_call_update",
        "completed",
        json!({ "result": "Two bugs." }),
    )
    .await;
    let ended = until(&mut harness, subagent("completed")).await;
    let last_reply = ended
        .iter()
        .rposition(|event| message_in(&child, "assistant")(event))
        .expect("the transcript's reply");
    assert_eq!(ended[last_reply]["message"]["text"], "Two bugs.");
    assert_eq!(ended.last().unwrap()["subagent"]["result"], "Two bugs.");
    // The read is disk work, so it ran off the async worker before the lock was taken.
    assert_eq!(*flavor.reads_on_worker.lock().unwrap(), [false]);
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    assert_eq!(harness.next("turn.terminal").await["status"], "completed");
    assert!(harness.runtime.session.lock().carryover.is_none());
}

#[tokio::test]
async fn subagents_still_working_go_idle_when_the_turn_completes() {
    let mut harness = opened(&Arc::new(Tasks {
        idle_on_completion: true,
        ..Tasks::default()
    }))
    .await;
    let (prompt, _) = start(&mut harness, "review", "full-access").await;
    spawn(&mut harness).await;
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    let events = until(&mut harness, |event| event["type"] == "turn.terminal").await;
    assert!(events.iter().any(subagent("idle")));
    // Idle is an end, so nothing waits for the next turn.
    assert!(harness.runtime.session.lock().carryover.is_none());
}

#[tokio::test]
async fn a_subagent_first_seen_as_completed_reads_its_transcript_off_the_worker() {
    let flavor = Arc::new(Tasks::default());
    let mut harness = opened(&flavor).await;
    let (prompt, _) = start(&mut harness, "review", "full-access").await;
    *flavor.transcript.lock().unwrap() = vec![TranscriptEntry {
        item_id: "final".into(),
        kind: TranscriptKind::AssistantMessage {
            text: "Transcript reply.".into(),
        },
        created_at: None,
        child_key: None,
    }];
    task(&mut harness, "tool_call", "completed", Value::Null).await;
    task(&mut harness, "tool_call_update", "completed", Value::Null).await;
    let events = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        until(&mut harness, |event| {
            event["subagent"]["result"] == "Transcript reply."
        }),
    )
    .await
    .unwrap();
    assert!(
        events
            .iter()
            .any(|event| event["message"]["text"] == "Transcript reply.")
    );
    let reads = flavor.reads_on_worker.lock().unwrap().clone();
    assert!(!reads.is_empty() && reads.iter().all(|on_worker| !on_worker));

    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    assert_eq!(harness.next("turn.terminal").await["status"], "completed");
}

#[tokio::test]
async fn a_subagent_the_turn_idles_shows_its_last_transcript_before_its_end() {
    let flavor = Arc::new(Tasks {
        idle_on_completion: true,
        ..Tasks::default()
    });
    let mut harness = opened(&flavor).await;
    let (prompt, _) = start(&mut harness, "review", "full-access").await;
    let child = spawn(&mut harness).await;
    *flavor.transcript.lock().unwrap() = vec![TranscriptEntry {
        item_id: "e1".into(),
        kind: TranscriptKind::AssistantMessage {
            text: "Halfway.".into(),
        },
        created_at: None,
        child_key: None,
    }];
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    let events = until(&mut harness, |event| event["type"] == "turn.terminal").await;
    let reply = events
        .iter()
        .position(|event| message_in(&child, "assistant")(event))
        .expect("the transcript's reply");
    assert_eq!(events[reply]["message"]["text"], "Halfway.");
    let idle = events
        .iter()
        .position(subagent("idle"))
        .expect("the subagent's end");
    assert!(reply < idle);
    assert_eq!(*flavor.reads_on_worker.lock().unwrap(), [false]);
}

#[tokio::test]
async fn an_end_reported_after_a_completed_turn_shows_at_once() {
    let mut harness = opened(&Arc::new(Tasks::default())).await;
    let (prompt, _) = start(&mut harness, "review", "full-access").await;
    spawn(&mut harness).await;
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    harness.next("turn.terminal").await;
    assert!(harness.runtime.session.lock().carryover.is_some());
    task(
        &mut harness,
        "tool_call_update",
        "completed",
        json!({ "result": "Done." }),
    )
    .await;
    let ended = until(&mut harness, subagent("completed")).await;
    assert_eq!(ended.last().unwrap()["subagent"]["result"], "Done.");
}

#[tokio::test]
async fn an_end_reported_after_a_failed_turn_shows_when_the_next_turn_starts() {
    let mut harness = opened(&Arc::new(Tasks::default())).await;
    let (prompt, _) = start(&mut harness, "review", "full-access").await;
    spawn(&mut harness).await;
    // The prompt itself failed, so nothing says the agent goes on with its subagents.
    harness
        .agent
        .fail(&prompt, -32000, "Model overloaded")
        .await
        .unwrap();
    assert_eq!(harness.next("turn.terminal").await["status"], "failed");
    task(
        &mut harness,
        "tool_call_update",
        "completed",
        json!({ "result": "Done." }),
    )
    .await;
    // The end is recorded, not shown, until a turn on the session takes the subagent back.
    carried_over_as(&harness, SubagentStatus::Completed).await;
    while let Ok(event) = harness.events.try_recv() {
        if let SessionEvent::Event { event, .. } = event {
            assert!(!subagent("completed")(&event), "shown early: {event}");
        }
    }
    start(&mut harness, "again", "full-access").await;
    assert!(harness.runtime.session.lock().carryover.is_none());
    let ended = until(&mut harness, subagent("completed")).await;
    assert_eq!(ended.last().unwrap()["subagent"]["result"], "Done.");
}

#[tokio::test]
async fn subagents_go_on_past_a_turn_the_agent_ended_with_an_error() {
    let mut harness = opened(&Arc::new(Tasks::default())).await;
    let (prompt, _) = start(&mut harness, "review", "full-access").await;
    spawn(&mut harness).await;
    // The agent answered the prompt, so it survives the error and its subagent goes on.
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "refusal" }))
        .await
        .unwrap();
    let terminal = harness.next("turn.terminal").await;
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["childTurnsContinue"], true);
    task(
        &mut harness,
        "tool_call_update",
        "completed",
        json!({ "result": "Done." }),
    )
    .await;
    let ended = until(&mut harness, subagent("completed")).await;
    assert_eq!(ended.last().unwrap()["subagent"]["result"], "Done.");
}
