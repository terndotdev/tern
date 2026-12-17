//! A turn its prompt left with work running, for a flavor that defers finalize: what holds it
//! open, when it completes, and what ends it otherwise. Time is tokio's paused clock, so the
//! debounces pass at once and in order.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_acp_core::flavor::{CommandHold, Flavor, SubagentStatus, SubagentUpdate};
use tern_server_acp_core::model::AcpToolCallState;
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::ClientHandler;
use tern_server_acp_core::testing::FakeAgent;
use tern_server_provider::adapter::{Operation, SessionRuntime};
use tern_server_provider::event::SessionEvent;
use tokio::time::Instant;

use super::handler::Handler;
use super::tests::{Harness, opened_with, start};

/// A flavor whose `execute` tool calls outlive the prompt and whose `task` calls are
/// subagents, as Antigravity's are.
#[derive(Default)]
struct Deferring {
    reply_ends_with_usage: bool,
    hold: Option<Duration>,
    pending_reply: Mutex<Option<bool>>,
    at_work: Mutex<Option<Vec<String>>>,
}

impl Flavor for Deferring {
    fn defers_finalize_for_background_work(&self, _initialize: &Value) -> bool {
        true
    }

    fn reply_ends_with_usage_update(&self) -> bool {
        self.reply_ends_with_usage
    }

    fn has_outliving_tools(&self) -> bool {
        true
    }

    fn tool_outlives_prompt(&self, tool_call: &AcpToolCallState) -> bool {
        tool_call.kind.as_deref() == Some("execute")
    }

    fn post_settle_command_hold(&self) -> Option<CommandHold> {
        self.hold.map(|timeout| CommandHold { timeout })
    }

    fn is_held_command(&self, tool_call: &AcpToolCallState) -> bool {
        tool_call.kind.as_deref() == Some("execute")
    }

    fn reads_pending_reply(&self) -> bool {
        self.pending_reply.lock().unwrap().is_some()
    }

    fn has_pending_reply(&self, _session_id: &str) -> Option<bool> {
        self.pending_reply.lock().unwrap().take()
    }

    fn reports_subagents(&self) -> bool {
        true
    }

    fn reports_subagents_at_work(&self) -> bool {
        self.at_work.lock().unwrap().is_some()
    }

    fn subagents_outliving_prompt(
        &self,
        _session_id: &str,
        _native_task_ids: &[String],
    ) -> Option<Vec<String>> {
        self.at_work.lock().unwrap().clone()
    }

    fn extract_subagent_update(&self, tool_call: &AcpToolCallState) -> Option<SubagentUpdate> {
        (tool_call.kind.as_deref() == Some("task")).then(|| SubagentUpdate {
            native_task_id: tool_call.tool_call_id.clone(),
            prompt: "look around".into(),
            title: None,
            model: None,
            status: SubagentStatus::Running,
            child_session_id: None,
            result: None,
            suppress_normal_tool: None,
        })
    }
}

async fn opened(flavor: Deferring) -> Harness {
    opened_with(
        "full-access",
        json!({ "protocolVersion": 1, "agentCapabilities": {} }),
        Arc::new(flavor),
    )
    .await
}

async fn tool(harness: &mut Harness, update: &str, kind: &str, status: &str) {
    harness
        .agent
        .update(
            "s1",
            json!({
                "sessionUpdate": update,
                "toolCallId": "bg-1",
                "kind": kind,
                "title": "npm run dev",
                "status": status,
            }),
        )
        .await
        .unwrap();
}

/// Whether no turn ends within `wait`.
async fn stays_open(harness: &mut Harness, wait: Duration) -> bool {
    harness.next_within("turn.terminal", wait).await.is_none()
}

/// Starts a turn, runs a command that outlives it, and ends the prompt; returns once the turn
/// took the prompt's end.
async fn held(harness: &mut Harness) {
    let (prompt, _) = start(harness, "run it", "full-access").await;
    tool(harness, "tool_call", "execute", "in_progress").await;
    harness.next("turn_item.updated").await;
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    while !harness
        .runtime
        .session
        .lock()
        .active_turn
        .as_ref()
        .is_some_and(|turn| turn.prompt_settled)
    {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn an_outliving_tool_holds_the_turn_until_it_ends() {
    let mut harness = opened(Deferring::default()).await;
    held(&mut harness).await;
    assert!(stays_open(&mut harness, Duration::from_secs(3600)).await);
    tool(&mut harness, "tool_call_update", "execute", "completed").await;
    let ended = Instant::now();
    let terminal = harness.next("turn.terminal").await;
    assert_eq!(terminal["status"], "completed");
    // It completes after a quiet spell, not on the tool's end itself.
    assert!(ended.elapsed() >= Duration::from_secs(3));
}

#[tokio::test(start_paused = true)]
async fn a_reply_after_the_prompt_holds_the_turn_until_its_usage_update() {
    let mut harness = opened(Deferring {
        reply_ends_with_usage: true,
        ..Deferring::default()
    })
    .await;
    held(&mut harness).await;
    harness
        .agent
        .update(
            "s1",
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "The server is up." },
            }),
        )
        .await
        .unwrap();
    tool(&mut harness, "tool_call_update", "execute", "completed").await;
    // The reply is still open, so the turn waits far longer than the usual quiet spell.
    assert!(stays_open(&mut harness, Duration::from_secs(60)).await);
    harness
        .agent
        .update(
            "s1",
            json!({ "sessionUpdate": "usage_update", "used": 10, "size": 100 }),
        )
        .await
        .unwrap();
    let ended = Instant::now();
    assert_eq!(harness.next("turn.terminal").await["status"], "completed");
    assert!(ended.elapsed() < Duration::from_secs(60));
}

#[tokio::test(start_paused = true)]
async fn a_reply_the_agent_still_writes_holds_a_quiet_turn() {
    let mut harness = opened(Deferring {
        pending_reply: Mutex::new(Some(true)),
        ..Deferring::default()
    })
    .await;
    let (prompt, _) = start(&mut harness, "hi", "full-access").await;
    let settled = Instant::now();
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    let terminal = harness
        .next_within("turn.terminal", Duration::from_secs(240))
        .await
        .expect("the turn ends once the reply stays quiet");
    assert_eq!(terminal["status"], "completed");
    assert!(settled.elapsed() >= Duration::from_secs(120));
}

#[tokio::test(start_paused = true)]
async fn a_tool_the_agent_stops_waiting_for_goes_on_in_the_completed_turn() {
    let mut harness = opened(Deferring::default()).await;
    held(&mut harness).await;
    let matched = harness
        .runtime
        .run(
            Operation::AwaitBackgroundTasks,
            json!({
                "providerThread": { "nativeThreadRef": { "nativeId": "s1" } },
                "taskIds": ["task-1", "task-1"],
                "awaited": false,
            }),
        )
        .await
        .expect("an answer");
    assert_eq!(matched, json!({ "matched": ["task-1"] }));
    // The turn completes without completing the tool it let go of.
    let terminal = loop {
        let SessionEvent::Event { event, .. } = harness.events.recv().await.expect("an event")
        else {
            continue;
        };
        if event["type"] == "turn_item.updated" {
            assert_ne!(
                event["turnItem"]["status"], "completed",
                "the released tool completed"
            );
        }
        if event["type"] == "turn.terminal" {
            break event;
        }
    };
    assert_eq!(terminal["status"], "completed");
    let provider_turn_id = terminal["providerTurnId"].clone();
    // Its end still shows, in the turn that started it.
    tool(&mut harness, "tool_call_update", "execute", "completed").await;
    let item = loop {
        let event = harness.next("turn_item.updated").await;
        if event["turnItem"]["status"] == "completed" {
            break event;
        }
    };
    assert_eq!(item["turnItem"]["providerTurnId"], provider_turn_id);
}

#[tokio::test(start_paused = true)]
async fn a_new_agent_fails_the_tools_the_old_one_was_let_go_with() {
    let mut harness = opened(Deferring::default()).await;
    held(&mut harness).await;
    harness
        .runtime
        .run(
            Operation::AwaitBackgroundTasks,
            json!({
                "providerThread": { "nativeThreadRef": { "nativeId": "s1" } },
                "taskIds": ["task-1"],
                "awaited": false,
            }),
        )
        .await
        .expect("an answer");
    assert_eq!(harness.next("turn.terminal").await["status"], "completed");
    let (mut next, reader, writer) = FakeAgent::pipes();
    harness
        .runtime
        .session
        .lock()
        .test_pipes
        .push((reader, writer));
    let replacing = tokio::spawn({
        let session = harness.runtime.session.clone();
        async move { session.replace_native_thread("t1").await }
    });
    let request = next.expect("initialize").await.unwrap();
    next.answer(
        &request,
        json!({ "protocolVersion": 1, "agentCapabilities": {} }),
    )
    .await
    .unwrap();
    let request = next.expect("session/new").await.unwrap();
    next.answer(&request, json!({ "sessionId": "s2" }))
        .await
        .unwrap();
    replacing.await.unwrap().expect("the new agent starts");
    let item = loop {
        let event = harness.next("turn_item.updated").await;
        if event["turnItem"]["status"] != "running" {
            break event;
        }
    };
    assert_eq!(item["turnItem"]["status"], "failed");
}

#[tokio::test(start_paused = true)]
async fn the_agent_ending_fails_the_turn_it_held() {
    let mut harness = opened(Deferring::default()).await;
    held(&mut harness).await;
    assert!(stays_open(&mut harness, Duration::from_secs(60)).await);
    let generation = harness.runtime.session.lock().generation;
    Handler {
        session: Arc::downgrade(&harness.runtime.session),
        generation,
        updates: None,
        update_permit: Default::default(),
    }
    .terminated(AcpError::transport("gone"))
    .await;
    let terminal = harness.next("turn.terminal").await;
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["failure"]["class"], "transport_error");
}

#[tokio::test(start_paused = true)]
async fn a_quiet_command_hold_completes_the_turn() {
    let mut harness = opened(Deferring {
        hold: Some(Duration::from_secs(1800)),
        ..Deferring::default()
    })
    .await;
    held(&mut harness).await;
    let settled = Instant::now();
    let terminal = harness
        .next_within("turn.terminal", Duration::from_secs(3600))
        .await
        .expect("the turn ends once the hold passes");
    assert_eq!(terminal["status"], "completed");
    assert!(settled.elapsed() >= Duration::from_secs(1800));
}

#[tokio::test(start_paused = true)]
async fn subagents_no_longer_at_work_go_idle_when_the_prompt_ends() {
    let mut harness = opened(Deferring {
        at_work: Mutex::new(Some(Vec::new())),
        ..Deferring::default()
    })
    .await;
    let (prompt, _) = start(&mut harness, "look", "full-access").await;
    tool(&mut harness, "tool_call", "task", "in_progress").await;
    loop {
        let event = harness.next("subagent.updated").await;
        if event["subagent"]["status"] == "running" {
            break;
        }
    }
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    loop {
        let event = harness.next("subagent.updated").await;
        if event["subagent"]["status"] == "idle" {
            break;
        }
    }
    assert_eq!(harness.next("turn.terminal").await["status"], "completed");
}
