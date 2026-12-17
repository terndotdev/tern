//! Subagents on a scripted SDK: the row, the child thread and how each ends.

use serde_json::{Value, json};

use super::tests::harness;
use super::turn_tests::{of_type, prompt, success, turn_input, until_terminal};
use crate::pipe::{Control, fake::Sent};

fn launch(id: &str, input: Value) -> Value {
    json!({
        "type": "assistant",
        "uuid": format!("assistant-{id}"),
        "parent_tool_use_id": null,
        "message": { "id": format!("msg-{id}"), "model": "claude-opus-5-5", "content": [
            { "type": "tool_use", "id": id, "name": "Agent", "input": input },
        ] },
    })
}

fn started(task: &str, tool_use_id: &str) -> Value {
    json!({
        "type": "system", "subtype": "task_started", "task_id": task, "tool_use_id": tool_use_id,
        "task_type": "local_agent", "description": "Review the diff", "prompt": "Review src/",
    })
}

fn child_reply(parent: &str, uuid: &str, content: Value) -> Value {
    json!({
        "type": "assistant", "uuid": uuid, "parent_tool_use_id": parent,
        "message": { "id": format!("msg-{uuid}"), "model": "claude-sonnet-5-5", "content": content },
    })
}

fn result_of(id: &str, parent: Option<&str>, content: Value) -> Value {
    json!({
        "type": "user", "parent_tool_use_id": parent,
        "message": { "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": id, "content": content, "is_error": false },
        ] },
    })
}

/// The last `subagent.updated` of each subagent.
fn subagents(events: &[Value]) -> Vec<Value> {
    let mut last: Vec<Value> = Vec::new();
    for event in of_type(events, "subagent.updated") {
        let task = &event["subagent"];
        last.retain(|known| known["id"] != task["id"]);
        last.push(task.clone());
    }
    last
}

fn items_in<'a>(events: &'a [Value], thread: &Value) -> Vec<&'a Value> {
    of_type(events, "turn_item.updated")
        .into_iter()
        .map(|event| &event["turnItem"])
        .filter(|item| item["threadId"] == *thread)
        .collect()
}

#[tokio::test]
async fn stop_reaches_only_the_matching_native_task() {
    use std::time::Duration;
    use tern_server_provider::event::SessionEvent;

    let mut harness = harness();
    let turn = turn_input("a1", "review");
    harness.session.start_turn(turn.clone()).await.unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    for (launch_id, task_id) in [("agent-1", "task-1"), ("agent-2", "task-2")] {
        query
            .emit(launch(
                launch_id,
                json!({ "prompt": "Review", "run_in_background": true }),
            ))
            .unwrap();
        query.emit(started(task_id, launch_id)).unwrap();
    }
    let task = tokio::time::timeout(Duration::from_secs(5), async {
        let mut first = None;
        while let Some(SessionEvent::Event { event, .. }) = harness.events.recv().await {
            if event["type"] != "subagent.updated" {
                continue;
            }
            match event["subagent"]["nativeTaskRef"]["nativeId"].as_str() {
                Some("task-1") => first = Some(event["subagent"].clone()),
                Some("task-2") => return first.expect("the first task was reported"),
                _ => {}
            }
        }
        panic!("the fake session did not report both tasks");
    })
    .await
    .unwrap();
    let request = json!({
        "threadId": "thread-1",
        "providerThread": turn["providerThread"],
        "subagent": task,
    });
    let mut stale = request.clone();
    stale["subagent"]["startedAt"] = json!("2026-12-11T00:00:00Z");
    let before = query.sent().unwrap();
    assert!(harness.session.stop_subagent(stale).await.is_err());
    assert_eq!(query.sent().unwrap(), before);

    harness
        .session
        .stop_subagent(request.clone())
        .await
        .unwrap();
    assert_eq!(
        &query.sent().unwrap()[before.len()..],
        &[Sent::Control(Control::StopTask("task-1".into()))]
    );
    query
        .emit(json!({
            "type": "system", "subtype": "task_notification", "task_id": "task-1",
            "tool_use_id": "agent-1", "status": "stopped", "summary": "Stopped early",
        }))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(SessionEvent::Event { event, .. }) = harness.events.recv().await
                && event["type"] == "subagent.updated"
                && event["subagent"]["id"] == request["subagent"]["id"]
                && event["subagent"]["status"] == "cancelled"
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    {
        let state = harness.session.lock();
        assert_eq!(state.subagents["task-2"].status(), "running");
        assert!(state.active_turn.is_some());
    }
    let stopped = query.sent().unwrap();
    harness.session.stop_subagent(request).await.unwrap();
    assert_eq!(query.sent().unwrap(), stopped);
}

#[tokio::test]
async fn a_foreground_subagent_shows_its_work_in_its_own_thread() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "review"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(launch(
            "agent-1",
            json!({ "description": "Review", "prompt": "Review src/" }),
        ))
        .unwrap();
    // A frame the subagent sends before its task started waits for it.
    query.emit(child_reply(
        "agent-1",
        "child-1",
        json!([
            { "type": "thinking", "thinking": "Look at the diff." },
            { "type": "text", "text": "Reading the files." },
            { "type": "tool_use", "id": "child-tool", "name": "Bash", "input": { "command": "git diff" } },
        ]),
    )).unwrap();
    query.emit(started("task-1", "agent-1")).unwrap();
    query
        .emit(result_of(
            "child-tool",
            Some("agent-1"),
            json!("diff --git"),
        ))
        .unwrap();
    query
        .emit(result_of(
            "agent-1",
            None,
            json!([{ "type": "text", "text": "No problems found." }]),
        ))
        .unwrap();
    query.emit(success("Reviewed.")).unwrap();
    let events = until_terminal(&mut harness.events).await;

    let task = &subagents(&events)[0];
    assert_eq!(task["status"], "completed");
    assert_eq!(task["prompt"], "Review src/");
    assert_eq!(task["title"], "Review the diff");
    assert_eq!(task["result"], "No problems found.");
    assert_eq!(task["model"], "claude-sonnet-5-5");
    let child = &task["childThreadId"];
    let created = of_type(&events, "app_thread.created");
    assert_eq!(created.len(), 1);
    assert_eq!(created[0]["appThread"]["id"], *child);
    assert_eq!(created[0]["appThread"]["title"], "Review the diff");

    let shown = items_in(&events, child);
    let kinds: Vec<&str> = shown
        .iter()
        .filter_map(|item| item["type"].as_str())
        .collect();
    assert!(kinds.contains(&"user_message"));
    assert!(kinds.contains(&"reasoning"));
    assert!(kinds.contains(&"assistant_message"));
    let call = shown
        .iter()
        .rfind(|item| item["type"] == "command_execution")
        .unwrap();
    assert_eq!(call["status"], "completed");
    assert!(call["runId"].is_null());
    // The report shows as the subagent's last reply.
    let replies: Vec<&str> = shown
        .iter()
        .filter(|item| item["type"] == "assistant_message")
        .filter_map(|item| item["text"].as_str())
        .collect();
    assert_eq!(replies, ["Reading the files.", "No problems found."]);

    // The launch is the subagent row, not a call on the turn.
    let turn_thread = json!("thread-1");
    let on_turn = items_in(&events, &turn_thread);
    assert!(on_turn.iter().all(|item| item["type"] != "dynamic_tool"));
    assert!(on_turn.iter().any(|item| item["type"] == "subagent"));

    // The prompt is no workflow's script, and the turn's usage counts its subagent.
    let prompt = of_type(&events, "message.updated")
        .into_iter()
        .map(|event| &event["message"])
        .find(|message| message["threadId"] == *child && message["role"] == "user")
        .unwrap();
    assert_eq!(prompt["workflowScript"], false);
    let usage = of_type(&events, "provider_turn.updated")
        .into_iter()
        .filter_map(|event| event["providerTurn"].get("turnTokenUsage"))
        .next_back()
        .unwrap();
    assert_eq!(usage["hasSubagents"], true);
}

#[tokio::test]
async fn a_background_subagent_ends_with_its_notification() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "review"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(launch(
            "agent-1",
            json!({ "prompt": "Review", "run_in_background": true }),
        ))
        .unwrap();
    query.emit(started("task-1", "agent-1")).unwrap();
    // The launch's acknowledgement settles nothing.
    query
        .emit(result_of(
            "agent-1",
            None,
            json!([{ "type": "text", "text": "Async agent launched successfully." }]),
        ))
        .unwrap();
    query
        .emit(json!({
            "type": "system", "subtype": "task_progress", "task_id": "task-1",
            "tool_use_id": "agent-1", "description": "Reading files",
        }))
        .unwrap();
    query
        .emit(json!({
            "type": "system", "subtype": "task_notification", "task_id": "task-1",
            "tool_use_id": "agent-1", "status": "stopped", "summary": "Stopped early",
        }))
        .unwrap();
    query.emit(success("Done.")).unwrap();
    let events = until_terminal(&mut harness.events).await;
    let statuses: Vec<(&str, Option<&str>)> = of_type(&events, "subagent.updated")
        .into_iter()
        .map(|event| {
            (
                event["subagent"]["status"].as_str().unwrap(),
                event["subagent"]["progress"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        statuses,
        [
            ("running", None),
            ("running", Some("Reading files")),
            ("cancelled", Some("Reading files")),
        ]
    );
    assert_eq!(subagents(&events)[0]["result"], "Stopped early");
}

#[tokio::test]
async fn background_bash_is_not_a_subagent_and_a_query_that_fails_fails_its_subagents() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "build"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(json!({
            "type": "system", "subtype": "task_started", "task_id": "bash-1",
            "task_type": "local_bash", "description": "npm test",
        }))
        .unwrap();
    query
        .emit(launch("agent-1", json!({ "prompt": "Review" })))
        .unwrap();
    query.emit(started("task-1", "agent-1")).unwrap();
    query.end(crate::pipe::QueryEnd::default()).unwrap();
    let events = until_terminal(&mut harness.events).await;
    let tasks = subagents(&events);
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["status"], "failed");
}
