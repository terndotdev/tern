//! Background work that ended leaves the provider thread's list, however its end reaches tern: with
//! a wake that says nothing, with no wake at all, or with the process that ran it.

use std::time::Duration;

use serde_json::{Value, json};
use tern_server_provider::event::{OfferGuard, SessionEvent};

use super::tests::{Harness, harness};
use super::turn_tests::{of_type, prompt, success, turn_input, until_terminal};
use super::wakes::WAKE_TURN_START_DEADLINE;
use crate::pipe::QueryEnd;
use crate::pipe::fake::FakeQuery;

fn listing(tasks: &[&str]) -> Value {
    let tasks: Vec<Value> = tasks
        .iter()
        .map(|id| json!({ "task_id": id, "task_type": "local_bash", "description": id }))
        .collect();
    json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": tasks })
}

fn notification(task: &str) -> Value {
    json!({
        "type": "system", "subtype": "task_notification", "task_id": task,
        "status": "completed", "summary": format!("{task} finished"),
    })
}

fn init() -> Value {
    json!({ "type": "system", "subtype": "init", "session_id": "native-1" })
}

/// Claude's result for a turn it opened itself and said nothing in.
fn empty_wake_result() -> Value {
    json!({
        "type": "result", "subtype": "success", "is_error": false, "result": "",
        "uuid": "result-wake", "num_turns": 1, "origin": { "kind": "task-notification" },
        "usage": { "input_tokens": 3, "output_tokens": 0 },
    })
}

/// What Claude sends for a task's end that opens no turn.
fn lifecycle_result() -> Value {
    json!({
        "type": "result", "subtype": "success", "is_error": false, "result": "",
        "uuid": "result-task", "num_turns": 0, "origin": { "kind": "task-notification" },
    })
}

/// A thread whose turn left `tasks` running in the background, each awaited.
struct Waiting {
    harness: Harness,
    query: FakeQuery,
    /// The provider thread as the server stored it last.
    thread: Value,
}

impl Waiting {
    async fn on(tasks: &[&str]) -> Self {
        let mut harness = harness();
        harness
            .session
            .start_turn(turn_input("a1", "run the checks"))
            .await
            .unwrap();
        prompt(&harness, 0).await;
        let query = harness.sdk.query(0).unwrap();
        for task in tasks {
            query
                .emit(json!({
                    "type": "system", "subtype": "task_started", "task_id": task,
                    "task_type": "local_bash", "is_backgrounded": true, "description": task,
                }))
                .unwrap();
        }
        query.emit(success("Checks started.")).unwrap();
        let events = until_terminal(&mut harness.events).await;
        let thread = last_thread(&events);
        let answer = harness.session.await_background_tasks(&json!({
            "providerThread": thread, "taskIds": tasks, "awaited": true,
        }));
        assert_eq!(answer, json!({ "matched": tasks }));
        let mut waiting = Self {
            harness,
            query,
            thread,
        };
        let listed = waiting.until_listed(tasks).await;
        assert!(listed.iter().all(|task| task["awaited"] == true));
        waiting
    }

    /// Reads events until the thread lists exactly `tasks`.
    async fn until_listed(&mut self, tasks: &[&str]) -> Vec<Value> {
        let read = async {
            loop {
                if let SessionEvent::Event { event, .. } =
                    self.harness.events.recv().await.expect("the session lives")
                    && event["type"] == "provider_thread.updated"
                {
                    self.thread = event["providerThread"].clone();
                    if listed(&self.thread) == tasks {
                        return;
                    }
                }
            }
        };
        let read = tokio::time::timeout(Duration::from_secs(5), read).await;
        assert!(
            read.is_ok(),
            "{:?} is listed, not {tasks:?}",
            listed(&self.thread)
        );
        self.thread["pendingBackgroundTasks"]
            .as_array()
            .unwrap()
            .clone()
    }

    async fn offer(&mut self) -> OfferGuard {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), self.harness.events.recv())
                .await
                .expect("Claude's wake is offered")
                .expect("the session lives");
            match event {
                SessionEvent::GuardedContinuationOffer { guard, .. } => return guard,
                SessionEvent::Event { event, .. } if event["type"] == "provider_thread.updated" => {
                    self.thread = event["providerThread"].clone();
                }
                _ => {}
            }
        }
    }

    /// The task ended off the thread's list of running work, and Claude was told.
    async fn end(&mut self, task: &str) {
        self.query.emit(listing(&[])).unwrap();
        // It stays listed for the wake it is owed.
        self.until_listed(&[task]).await;
        self.query.emit(notification(task)).unwrap();
    }

    /// Starts a turn on the thread as the server stored it.
    async fn start(&mut self, mut input: Value) {
        input["providerTurnOrdinal"] = json!(2);
        input["providerThread"] = self.thread.clone();
        self.harness.session.start_turn(input).await.unwrap();
    }

    /// Runs a turn on the thread as the server stored it, to its end with `result`.
    async fn run(&mut self, input: Value, result: Value) {
        self.start(input).await;
        self.query.emit(result).unwrap();
        let events = until_terminal(&mut self.harness.events).await;
        self.thread = last_thread(&events);
    }
}

/// Lets the wait for a wake run out.
async fn no_wake_comes() {
    tokio::time::pause();
    tokio::time::sleep(WAKE_TURN_START_DEADLINE + Duration::from_secs(1)).await;
    tokio::time::resume();
}

fn wake_input(attempt: &str) -> Value {
    let mut input = turn_input(attempt, "");
    input["message"]["createdBy"] = json!("agent");
    input["message"]["creationSource"] = json!("provider");
    input
}

fn last_thread(events: &[Value]) -> Value {
    of_type(events, "provider_thread.updated")
        .last()
        .expect("the turn reports its provider thread")["providerThread"]
        .clone()
}

fn listed(thread: &Value) -> Vec<&str> {
    thread["pendingBackgroundTasks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|task| task["taskId"].as_str())
        .collect()
}

#[tokio::test]
async fn a_wake_that_says_nothing_clears_the_command_it_reports() {
    let mut waiting = Waiting::on(&["checks"]).await;
    waiting.end("checks").await;
    waiting.query.emit(init()).unwrap();
    waiting.offer().await;
    waiting.run(wake_input("a2"), empty_wake_result()).await;
    assert!(listed(&waiting.thread).is_empty());
}

#[tokio::test]
async fn a_users_turn_ahead_of_the_wake_leaves_the_command_to_it() {
    let mut waiting = Waiting::on(&["checks"]).await;
    waiting.end("checks").await;
    waiting.query.emit(init()).unwrap();
    waiting.offer().await;
    waiting
        .run(turn_input("a2", "go on"), success("Went on."))
        .await;
    assert_eq!(listed(&waiting.thread), ["checks"]);
    waiting.run(wake_input("a3"), empty_wake_result()).await;
    assert!(listed(&waiting.thread).is_empty());
}

/// Claude does not tell every command's end, such as one the agent stopped itself.
#[tokio::test]
async fn a_command_that_ended_without_a_notice_is_not_listed_for_good() {
    let mut waiting = Waiting::on(&["stopped", "checks"]).await;
    waiting.query.emit(listing(&[])).unwrap();
    waiting.query.emit(notification("checks")).unwrap();
    waiting.query.emit(init()).unwrap();
    waiting.offer().await;
    waiting.run(wake_input("a2"), empty_wake_result()).await;
    // Its notice may still be on the way.
    assert_eq!(listed(&waiting.thread), ["stopped"]);
    no_wake_comes().await;
    waiting.until_listed(&[]).await;
}

#[tokio::test]
async fn a_notice_that_opens_no_turn_does_not_list_its_command_for_good() {
    let mut waiting = Waiting::on(&["checks"]).await;
    waiting.end("checks").await;
    waiting.query.emit(lifecycle_result()).unwrap();
    no_wake_comes().await;
    waiting.until_listed(&[]).await;
}

#[tokio::test]
async fn work_that_still_runs_is_listed_however_long_it_takes() {
    let mut waiting = Waiting::on(&["old", "checks"]).await;
    waiting.query.emit(listing(&["old"])).unwrap();
    waiting.until_listed(&["old", "checks"]).await;
    waiting.query.emit(notification("checks")).unwrap();
    waiting.query.emit(lifecycle_result()).unwrap();
    no_wake_comes().await;
    let running = waiting.until_listed(&["old"]).await;
    assert_eq!(running[0]["awaited"], true);
}

#[tokio::test]
async fn a_wake_the_server_drops_clears_its_command() {
    let mut waiting = Waiting::on(&["checks"]).await;
    waiting.end("checks").await;
    waiting.query.emit(init()).unwrap();
    let guard = waiting.offer().await;
    guard.0.clear_if_current();
    waiting.until_listed(&[]).await;
}

#[tokio::test]
async fn a_process_that_exits_between_turns_takes_its_commands_with_it() {
    let mut waiting = Waiting::on(&["checks", "build"]).await;
    waiting.query.end(QueryEnd::default()).unwrap();
    waiting.until_listed(&[]).await;
}

/// The wake's frames are kept past the process, so its run still shows them.
#[tokio::test]
async fn an_exited_process_leaves_the_command_a_wake_on_offer_carries() {
    let mut waiting = Waiting::on(&["checks", "build"]).await;
    waiting.query.emit(listing(&["build"])).unwrap();
    waiting.query.emit(notification("checks")).unwrap();
    waiting.query.emit(init()).unwrap();
    let guard = waiting.offer().await;
    waiting.query.end(QueryEnd::default()).unwrap();
    waiting.until_listed(&["checks"]).await;
    // Nor does the exit keep it once the server drops the offer.
    guard.0.clear_if_current();
    waiting.until_listed(&[]).await;
}

#[tokio::test]
async fn a_turn_on_a_new_process_lists_nothing_of_the_one_before() {
    let mut waiting = Waiting::on(&["checks"]).await;
    let mut input = turn_input("a2", "think about it");
    input["modelSelection"]["options"] = json!([{ "id": "thinking", "value": true }]);
    waiting.start(input).await;
    assert_eq!(waiting.harness.sdk.started().unwrap(), 2);
    waiting.until_listed(&[]).await;
    assert_eq!(waiting.thread["status"], "active");

    // Nor of one an earlier session ran.
    let mut later = harness();
    let mut input = turn_input("a3", "go on");
    input["providerTurnOrdinal"] = json!(3);
    input["providerThread"]["pendingBackgroundTasks"] =
        json!([{ "taskId": "checks", "kind": "command", "awaited": true }]);
    later.session.start_turn(input).await.unwrap();
    later
        .sdk
        .query(0)
        .unwrap()
        .emit(success("Went on."))
        .unwrap();
    let events = until_terminal(&mut later.events).await;
    let first = of_type(&events, "provider_thread.updated")[0];
    assert!(listed(&first["providerThread"]).is_empty());
}

#[tokio::test]
async fn an_exited_process_leaves_no_subagent_at_work_in_the_accounts_folder() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "review"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(json!({
            "type": "system", "subtype": "task_started", "task_id": "review",
            "tool_use_id": "agent-1", "task_type": "local_agent", "is_backgrounded": true,
            "description": "Review", "prompt": "Review src/",
        }))
        .unwrap();
    query.emit(success("Started a reviewer.")).unwrap();
    until_terminal(&mut harness.events).await;
    query.end(QueryEnd::default()).unwrap();
    let mut second = turn_input("a2", "go on");
    second["providerTurnOrdinal"] = json!(2);
    tokio::time::timeout(Duration::from_secs(5), async {
        while harness.session.lock().live.is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the session sees the exit");
    harness.session.start_turn(second).await.unwrap();
    prompt(&harness, 1).await;
    harness
        .sdk
        .query(1)
        .unwrap()
        .emit(success("Went on."))
        .unwrap();
    until_terminal(&mut harness.events).await;
    let home = harness.home.path().join(".claude").display().to_string();
    assert!(!harness.works_in(&home));
}
