//! A model the running agent refuses: the agent starts anew once, unless that would lose
//! something, and the thread goes on whatever comes of it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_acp_core::flavor::{Flavor, Generic, SubagentStatus, SubagentUpdate};
use tern_server_acp_core::model::{AcpToolCallState, AcpToolCallStatus};
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::{AcpRuntime, ClientHandler, StartResult};
use tern_server_acp_core::testing::FakeAgent;
use tern_server_provider::AdapterError;
use tern_server_provider::adapter::{Operation, SessionRuntime};

use super::handler::Handler;
use super::tests::{Harness, Opening, host, turn};
use crate::AcpHost;

/// What the agent refuses a model with.
const REFUSED: &str = "The agent did not accept the model \"new\". Choose another model for this provider, then retry.";
const NEW_THREAD: &str =
    "This agent was started before \"new\" was available. Open a new thread to use it.";
const BUSY: &str = "This agent was started before \"new\" was available, and it still has work or a question open. Send the message again once that is done, or open a new thread to use the model.";

/// The models tern lists for the instance, which a test changes as it goes.
type Listed = Arc<Mutex<Vec<String>>>;

fn listing(models: &[&str]) -> Listed {
    Arc::new(Mutex::new(owned(models)))
}

fn owned(models: &[&str]) -> Vec<String> {
    models.iter().map(|&model| model.to_owned()).collect()
}

fn loads() -> Value {
    json!({ "loadSession": true })
}

/// The agent's model option, which offers `models` and holds the first.
fn setup(models: &[&str]) -> Value {
    let options: Vec<Value> = models
        .iter()
        .map(|model| json!({ "value": model, "name": model }))
        .collect();
    json!({ "configOptions": [{
        "id": "model", "name": "Model", "category": "model", "type": "select",
        "currentValue": models[0], "options": options,
    }] })
}

/// A session whose agent offers the model `old` alone, on `flavor`, while tern lists `listed`.
async fn opened(capabilities: Value, flavor: Arc<dyn Flavor>, listed: &Listed) -> Harness {
    let listed = listed.clone();
    let host = Arc::new(AcpHost {
        models: Arc::new(move |_| listed.lock().unwrap().clone()),
        ..Arc::into_inner(host()).expect("a host of its own")
    });
    let mut opening = Opening::start(super::open_tests::input(None), flavor, host);
    begin(&mut opening.agent, capabilities, "s1", &["old"]).await;
    opening.opened().await
}

/// [`opened`], whose agent has had a turn.
async fn used(capabilities: Value, flavor: Arc<dyn Flavor>, listed: &Listed) -> Harness {
    let mut harness = opened(capabilities, flavor, listed).await;
    finish_on_the_first(&mut harness).await;
    harness
}

/// Answers a new agent's handshake, whose first session is `session_id`.
async fn begin(agent: &mut FakeAgent, capabilities: Value, session_id: &str, models: &[&str]) {
    let request = agent.expect("initialize").await.unwrap();
    let initialize = json!({ "protocolVersion": 1, "agentCapabilities": capabilities });
    agent.answer(&request, initialize).await.unwrap();
    let request = agent.expect("session/new").await.unwrap();
    let mut created = setup(models);
    created["sessionId"] = json!(session_id);
    agent.answer(&request, created).await.unwrap();
}

/// Answers a restarted agent up to the thread's session, which it loads again.
async fn begin_again(agent: &mut FakeAgent, models: &[&str]) {
    begin(agent, loads(), "s2", models).await;
    let request = agent.expect("session/load").await.unwrap();
    assert_eq!(request["params"]["sessionId"], "s1");
    agent.answer(&request, setup(models)).await.unwrap();
}

/// Takes the agent's switch to `model`.
async fn switch_to(agent: &mut FakeAgent, model: &str, models: &[&str]) {
    let request = agent.expect("session/set_config_option").await.unwrap();
    assert_eq!(request["params"]["value"], model);
    let mut options = setup(models);
    options["configOptions"][0]["currentValue"] = json!(model);
    agent.answer(&request, options).await.unwrap();
}

/// The agent the session starts next.
fn next_agent(harness: &Harness) -> FakeAgent {
    let (agent, reader, writer) = FakeAgent::pipes();
    let session = &harness.runtime.session;
    session.lock().test_pipes.push((reader, writer));
    agent
}

/// How many of [`next_agent`]'s agents the session has not started.
fn unstarted(harness: &Harness) -> usize {
    harness.runtime.session.lock().test_pipes.len()
}

/// A message on `model`, on its way.
fn send(harness: &Harness, model: &str) -> tokio::task::JoinHandle<Result<Value, AdapterError>> {
    let mut input = turn("hi", "full-access");
    input["modelSelection"]["model"] = json!(model);
    tokio::spawn(harness.runtime.run(Operation::StartTurn, input))
}

/// Why a message on `new` did not start, which leaves the session for the next one.
async fn refused(harness: &Harness) -> String {
    let error = send(harness, "new").await.unwrap().expect_err("refused");
    let data = failure_data(error);
    assert_eq!(data["cause"]["_tag"], "AcpModelSelectionError");
    assert_eq!(data["refusedBeforePrompt"], true);
    data["providerFailure"]["message"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn failure_data(error: AdapterError) -> Value {
    match error {
        AdapterError::Failed(failure) => failure.data.expect("data"),
        other => panic!("a failure, not {other:?}"),
    }
}

/// Ends the prompt `agent` got, which must be its only one.
async fn finish(harness: &mut Harness, agent: &mut FakeAgent) {
    let prompt = agent.expect("session/prompt").await.unwrap();
    assert_eq!(prompt["params"]["sessionId"], "s1");
    let end = json!({ "stopReason": "end_turn" });
    agent.answer(&prompt, end).await.unwrap();
    assert_eq!(harness.next("turn.terminal").await["status"], "completed");
    assert!(agent.try_next().unwrap().is_none());
}

/// Runs a message on `old`, on the session's first agent.
async fn finish_on_the_first(harness: &mut Harness) {
    let started = send(harness, "old").await.unwrap();
    started.expect("the turn starts");
    let prompt = harness.agent.expect("session/prompt").await.unwrap();
    let end = json!({ "stopReason": "end_turn" });
    harness.agent.answer(&prompt, end).await.unwrap();
    assert_eq!(harness.next("turn.terminal").await["status"], "completed");
}

/// Waits until the session's state is as `matches` says.
async fn until(harness: &Harness, matches: impl Fn(&super::State) -> bool) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !matches(&harness.runtime.session.lock()) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the session gets there");
}

/// The user signed the agent in to a provider after the thread's first message (#1801): its
/// models were listed, and the thread's agent refused each of them until the thread was left.
#[tokio::test]
async fn a_model_only_a_new_agent_knows_runs_after_one_restart_with_one_prompt() {
    let listed = listing(&["old", "new"]);
    let mut harness = opened(loads(), Arc::new(Generic), &listed).await;
    finish_on_the_first(&mut harness).await;
    let old_generation = harness.runtime.session.lock().generation;
    let mut next = next_agent(&harness);
    let starting = send(&harness, "new");
    begin_again(&mut next, &["old", "new"]).await;
    switch_to(&mut next, "new", &["old", "new"]).await;
    starting.await.unwrap().expect("the turn starts");

    // What the old agent still says reaches neither the turn nor the session.
    let old = Handler {
        session: Arc::downgrade(&harness.runtime.session),
        generation: old_generation,
        updates: None,
        update_permit: Default::default(),
    };
    old.session_update(json!({ "sessionId": "s1", "update": {
        "sessionUpdate": "available_commands_update", "availableCommands": [{ "name": "stale" }],
    } }))
    .await;
    old.terminated(AcpError::transport("gone")).await;
    {
        let state = harness.runtime.session.lock();
        assert!(state.advertised_commands.borrow().is_empty());
        assert!(!state.runtime_restart_required);
        assert!(state.active_turn.is_some());
    }
    finish(&mut harness, &mut next).await;
    // The old agent got no second prompt either.
    assert!(harness.agent.try_next().unwrap().is_none());
}

#[tokio::test]
async fn a_model_the_new_agent_refuses_too_restarts_it_once_until_the_list_changes() {
    let listed = listing(&["old", "new"]);
    let mut harness = used(loads(), Arc::new(Generic), &listed).await;
    let mut second = next_agent(&harness);
    let mut third = next_agent(&harness);
    let (error, ()) = tokio::join!(refused(&harness), begin_again(&mut second, &["old"]));
    assert_eq!(error, REFUSED);
    // The same message again finds the same agent, which is not started anew for it.
    assert_eq!(refused(&harness).await, REFUSED);
    assert_eq!(unstarted(&harness), 1);
    assert!(second.try_next().unwrap().is_none());

    *listed.lock().unwrap() = owned(&["old", "new", "newer"]);
    let starting = send(&harness, "new");
    begin_again(&mut third, &["old", "new"]).await;
    switch_to(&mut third, "new", &["old", "new"]).await;
    starting.await.unwrap().expect("the turn starts");
    finish(&mut harness, &mut third).await;
}

/// A list that changed while the new agent started may hold what it read too early.
#[tokio::test]
async fn a_list_that_changes_while_the_agent_starts_allows_another_restart() {
    let listed = listing(&["old", "new"]);
    let harness = used(loads(), Arc::new(Generic), &listed).await;
    let mut second = next_agent(&harness);
    let mut third = next_agent(&harness);
    let (error, ()) = tokio::join!(refused(&harness), async {
        begin(&mut second, loads(), "s2", &["old"]).await;
        listed.lock().unwrap().push("newer".into());
        let request = second.expect("session/load").await.unwrap();
        second.answer(&request, setup(&["old"])).await.unwrap();
    });
    assert_eq!(error, REFUSED);
    let (error, ()) = tokio::join!(refused(&harness), begin_again(&mut third, &["old"]));
    assert_eq!(error, REFUSED);
    assert_eq!(unstarted(&harness), 0);
}

/// The server opens a session with the model of the message it opens it for.
#[tokio::test]
async fn a_session_opened_on_a_refused_model_fails_with_its_first_agent() {
    let mut input = super::open_tests::input(None);
    input["modelSelection"]["model"] = json!("new");
    let mut opening = Opening::start(input, Arc::new(Generic), host());
    begin(&mut opening.agent, loads(), "s1", &["old"]).await;
    // Another agent would have no pipes, and fail to start instead.
    assert!(opening.failure().await.refuses_model());
}

#[tokio::test]
async fn an_agent_with_no_turn_yet_restarts_only_when_the_list_changed_since_it_started() {
    let listed = listing(&["old", "new"]);
    let mut harness = opened(loads(), Arc::new(Generic), &listed).await;
    let _spare = next_agent(&harness);
    assert_eq!(refused(&harness).await, REFUSED);
    // Nor once it had one: the list it refused the model under is the same.
    finish_on_the_first(&mut harness).await;
    assert_eq!(refused(&harness).await, REFUSED);
    assert_eq!(unstarted(&harness), 1);

    let mut harness = opened(loads(), Arc::new(Generic), &listed).await;
    let mut changed = next_agent(&harness);
    listed.lock().unwrap().push("newer".into());
    let starting = send(&harness, "new");
    begin_again(&mut changed, &["old", "new"]).await;
    switch_to(&mut changed, "new", &["old", "new"]).await;
    starting.await.unwrap().expect("the turn starts");
    finish(&mut harness, &mut changed).await;
}

/// The server replaces the agent and its session for the turn when it recovers a conversation.
#[tokio::test]
async fn an_agent_that_replaced_another_for_the_turn_is_not_restarted_for_it() {
    let listed = listing(&["old"]);
    let harness = used(loads(), Arc::new(Generic), &listed).await;
    // The replacement starts on a list its predecessor did not.
    *listed.lock().unwrap() = owned(&["old", "new"]);
    let mut replacement = next_agent(&harness);
    let _spare = next_agent(&harness);
    let replace = json!({ "threadId": "t1", "forceNewNativeThread": true });
    let replacing = tokio::spawn(harness.runtime.run(Operation::EnsureThread, replace));
    begin(&mut replacement, loads(), "s2", &["old"]).await;
    replacing.await.unwrap().expect("the thread is replaced");
    let mut input = turn("hi", "full-access");
    input["providerThread"]["nativeThreadRef"]["nativeId"] = json!("s2");
    input["modelSelection"]["model"] = json!("new");
    let error = harness.runtime.run(Operation::StartTurn, input).await;
    let data = failure_data(error.expect_err("refused"));
    assert_eq!(data["providerFailure"]["message"], REFUSED);
    assert_eq!(unstarted(&harness), 1);
}

/// Applies the model itself, as Antigravity's flavor does, and leaves the agent to judge it.
struct Applying;

impl Flavor for Applying {
    fn applies_model_selection(&self) -> bool {
        true
    }

    fn apply_model_selection(
        &self,
        runtime: AcpRuntime,
        _setup: StartResult,
        selection: Value,
    ) -> futures_util::future::BoxFuture<'static, Result<Option<String>, AcpError>> {
        Box::pin(async move {
            let model = selection["model"].as_str().unwrap_or_default().to_owned();
            if model != "default" {
                runtime.request("model/set", json!(model)).await?;
            }
            Ok(Some(model))
        })
    }
}

#[tokio::test]
async fn a_model_the_agent_itself_refuses_restarts_it_too() {
    let listed = listing(&["old", "new"]);
    let mut harness = opened(loads(), Arc::new(Applying), &listed).await;
    // One the agent accepts runs on it as before.
    let starting = send(&harness, "old");
    let request = harness.agent.expect("model/set").await.unwrap();
    harness.agent.answer(&request, json!({})).await.unwrap();
    starting.await.unwrap().expect("the turn starts");
    let prompt = harness.agent.expect("session/prompt").await.unwrap();
    let end = json!({ "stopReason": "end_turn" });
    harness.agent.answer(&prompt, end).await.unwrap();
    harness.next("turn.terminal").await;

    let mut next = next_agent(&harness);
    let starting = send(&harness, "new");
    let request = harness.agent.expect("model/set").await.unwrap();
    harness.agent.fail(&request, -32602, "no").await.unwrap();
    begin_again(&mut next, &["old"]).await;
    let request = next.expect("model/set").await.unwrap();
    assert_eq!(request["params"], "new");
    next.answer(&request, json!({})).await.unwrap();
    starting.await.unwrap().expect("the turn starts");
    finish(&mut harness, &mut next).await;
}

#[tokio::test]
async fn an_agent_that_cannot_open_the_session_again_stays_and_a_new_thread_is_advised() {
    let listed = listing(&["old", "new"]);
    let mut harness = used(json!({}), Arc::new(Generic), &listed).await;
    let _spare = next_agent(&harness);
    assert_eq!(refused(&harness).await, NEW_THREAD);
    // A model tern does not list would not run in a new thread either.
    *listed.lock().unwrap() = owned(&["old"]);
    assert_eq!(refused(&harness).await, REFUSED);
    finish_on_the_first(&mut harness).await;
    assert_eq!(unstarted(&harness), 1);
}

/// `task` calls are subagents, which run on past the turn.
struct Tasks;

impl Flavor for Tasks {
    fn reports_subagents(&self) -> bool {
        true
    }

    fn extract_subagent_update(&self, tool_call: &AcpToolCallState) -> Option<SubagentUpdate> {
        (tool_call.kind.as_deref() == Some("task")).then(|| SubagentUpdate {
            native_task_id: tool_call.tool_call_id.clone(),
            prompt: "look around".into(),
            title: None,
            model: None,
            status: match tool_call.status {
                Some(AcpToolCallStatus::Completed) => SubagentStatus::Completed,
                _ => SubagentStatus::Running,
            },
            child_session_id: None,
            result: None,
            suppress_normal_tool: None,
        })
    }
}

#[tokio::test]
async fn an_agent_with_a_command_or_a_subagent_at_work_restarts_only_once_it_ends() {
    let tool = |update: &str, kind: &str, status: &str| {
        json!({
            "sessionUpdate": update, "toolCallId": "run-1", "kind": kind,
            "title": "npm run dev", "status": status,
        })
    };
    let command = |status: &str| tool("tool_call", "execute", status);
    let ended = |kind: &str, status: &str| tool("tool_call_update", kind, status);
    let terminal = json!({
        "sessionUpdate": "terminal_update", "terminalId": "term-1", "command": "npm run dev",
    });
    let mut terminal_ended = terminal.clone();
    terminal_ended["exitStatus"] = json!({ "exitCode": 0 });
    let generic = || -> Arc<dyn Flavor> { Arc::new(Generic) };
    let works: [(&str, Arc<dyn Flavor>, Value, Value); 4] = [
        (
            "a command",
            generic(),
            command("in_progress"),
            ended("execute", "completed"),
        ),
        // Some agents never say that a call is in progress.
        (
            "a command called pending",
            generic(),
            command("pending"),
            ended("execute", "cancelled"),
        ),
        ("a terminal", generic(), terminal, terminal_ended),
        (
            "a subagent",
            Arc::new(Tasks),
            tool("tool_call", "task", "in_progress"),
            ended("task", "completed"),
        ),
    ];
    for (work, flavor, running, ended) in works {
        let listed = listing(&["old", "new"]);
        let mut harness = opened(loads(), flavor, &listed).await;
        send(&harness, "old").await.unwrap().expect("starts");
        let prompt = harness.agent.expect("session/prompt").await.unwrap();
        harness.agent.update("s1", running).await.unwrap();
        let end = json!({ "stopReason": "end_turn" });
        harness.agent.answer(&prompt, end).await.unwrap();
        harness.next("turn.terminal").await;

        let mut next = next_agent(&harness);
        assert_eq!(refused(&harness).await, BUSY, "{work}");
        assert_eq!(unstarted(&harness), 1);
        // The agent goes on with its work and with the thread meanwhile.
        finish_on_the_first(&mut harness).await;
        assert_eq!(refused(&harness).await, BUSY, "{work}");

        harness.agent.update("s1", ended).await.unwrap();
        let session = harness.runtime.session.clone();
        until(&harness, |state| !session.has_open_work(state)).await;
        let starting = send(&harness, "new");
        begin_again(&mut next, &["old", "new"]).await;
        switch_to(&mut next, "new", &["old", "new"]).await;
        starting.await.unwrap().expect("the turn starts");
        finish(&mut harness, &mut next).await;
    }
}

/// An agent does not have to report the end of what a Stop cancelled.
#[tokio::test]
async fn what_a_stop_cancelled_does_not_keep_the_agent_from_restarting() {
    let listed = listing(&["old", "new"]);
    let mut harness = opened(loads(), Arc::new(Generic), &listed).await;
    send(&harness, "old").await.unwrap().expect("starts");
    let running = harness.next("provider_turn.updated").await["providerTurn"]["id"].clone();
    let prompt = harness.agent.expect("session/prompt").await.unwrap();
    let tool = json!({
        "sessionUpdate": "tool_call", "toolCallId": "run-1", "kind": "execute",
        "title": "npm test", "status": "in_progress",
    });
    harness.agent.update("s1", tool).await.unwrap();
    let stop = json!({ "providerThread": { "id": "pt1" }, "providerTurnId": running });
    let stopping = tokio::spawn(harness.runtime.run(Operation::InterruptTurn, stop));
    harness.agent.expect("session/cancel").await.unwrap();
    let end = json!({ "stopReason": "cancelled" });
    harness.agent.answer(&prompt, end).await.unwrap();
    stopping.await.unwrap().expect("the turn stops");

    let mut next = next_agent(&harness);
    let (error, ()) = tokio::join!(refused(&harness), begin_again(&mut next, &["old"]));
    assert_eq!(error, REFUSED);
}

#[tokio::test]
async fn an_agent_whose_question_waits_for_the_user_does_not_restart() {
    let listed = listing(&["old", "new"]);
    let mut harness = opened(loads(), Arc::new(Generic), &listed).await;
    let _spare = next_agent(&harness);
    let mut input = turn("hi", "approval-required");
    input["modelSelection"]["model"] = json!("old");
    let started = harness.runtime.run(Operation::StartTurn, input).await;
    started.expect("the turn starts");
    let prompt = harness.agent.expect("session/prompt").await.unwrap();
    let ask = json!({
        "jsonrpc": "2.0", "id": 7, "method": "session/request_permission",
        "params": {
            "sessionId": "s1",
            "toolCall": { "toolCallId": "c1", "kind": "edit", "title": "Edit a.rs" },
            "options": [{ "optionId": "once", "name": "Allow", "kind": "allow_once" }],
        },
    });
    harness.agent.send(ask).await.unwrap();
    harness.next("runtime_request.updated").await;
    let end = json!({ "stopReason": "end_turn" });
    harness.agent.answer(&prompt, end).await.unwrap();
    harness.next("turn.terminal").await;
    assert_eq!(refused(&harness).await, BUSY);
    assert_eq!(unstarted(&harness), 1);
}

#[tokio::test]
async fn a_restart_that_fails_fails_the_turn_and_the_next_one_runs_on_the_earlier_model() {
    // Where the new agent fails: before its session, or at the thread's.
    for fails_at in ["initialize", "session/load"] {
        let listed = listing(&["old", "new"]);
        let mut harness = used(loads(), Arc::new(Generic), &listed).await;
        let mut second = next_agent(&harness);
        let mut third = next_agent(&harness);
        let starting = send(&harness, "new");
        if fails_at == "session/load" {
            begin(&mut second, loads(), "s2", &["old", "new"]).await;
        }
        let request = second.expect(fails_at).await.unwrap();
        second.fail(&request, -32000, "Out of luck").await.unwrap();
        let data = failure_data(starting.await.unwrap().expect_err("no agent to run on"));
        assert_eq!(data["cause"]["errorMessage"], "Out of luck", "{data}");
        // The conversation is not lost, so the server must not start it anew.
        assert!(data["cause"].get("reason").is_none());
        assert_eq!(unstarted(&harness), 1);

        // The server loads a thread whose model changed before it starts the turn.
        let mut resume = turn("hi", "full-access");
        resume["modelSelection"]["model"] = json!("old");
        let resuming = tokio::spawn(harness.runtime.run(Operation::ResumeThread, resume));
        begin_again(&mut third, &["old", "new"]).await;
        resuming.await.unwrap().expect("the thread resumes");
        send(&harness, "old").await.unwrap().expect("starts");
        finish(&mut harness, &mut third).await;
        assert!(second.try_next().unwrap().is_none());
    }
}

/// An agent program that is gone, as while its update replaces it, comes back with the next try.
#[tokio::test]
async fn an_agent_that_does_not_start_is_started_again_by_the_next_message() {
    let listed = listing(&["old", "new"]);
    let mut harness = used(loads(), Arc::new(Generic), &listed).await;
    // No pipes are ready, so the session starts its command, which is no program.
    let error = send(&harness, "new").await.unwrap();
    let data = failure_data(error.expect_err("no agent to run on"));
    assert_eq!(data["cause"]["_tag"], "AcpSpawnError", "{data}");
    let mut next = next_agent(&harness);
    let starting = send(&harness, "old");
    begin_again(&mut next, &["old"]).await;
    starting.await.unwrap().expect("the turn starts");
    finish(&mut harness, &mut next).await;
}

/// The agent ended between two messages, and the second is on a model it does not have. An error
/// from the resume would have the server start the conversation anew.
#[tokio::test]
async fn a_resume_leaves_a_refused_model_to_the_turn_start_which_restarts_no_more() {
    let listed = listing(&["old", "new"]);
    let harness = opened(loads(), Arc::new(Generic), &listed).await;
    harness.runtime.session.lock().runtime_restart_required = true;
    let mut second = next_agent(&harness);
    let _third = next_agent(&harness);
    let mut resume = turn("hi", "full-access");
    resume["modelSelection"]["model"] = json!("new");
    let resuming = tokio::spawn(harness.runtime.run(Operation::ResumeThread, resume));
    begin_again(&mut second, &["old"]).await;
    resuming.await.unwrap().expect("the session is loaded");
    assert_eq!(refused(&harness).await, REFUSED);
    assert_eq!(unstarted(&harness), 1);
}

/// Takes a prompt sent mid-turn as a steer.
struct Steering;

impl Flavor for Steering {
    fn steers_with_prompt(&self, _initialize: &Value) -> bool {
        true
    }
}

#[tokio::test]
async fn a_second_message_a_steer_and_a_stop_wait_for_the_restarted_agent() {
    let listed = listing(&["old", "new"]);
    let mut harness = opened(loads(), Arc::new(Steering), &listed).await;
    finish_on_the_first(&mut harness).await;
    let first = harness.runtime.session.lock().active_setup.clone();
    assert!(first.is_some());
    let mut next = next_agent(&harness);
    let starting = send(&harness, "new");
    let request = next.expect("initialize").await.unwrap();
    let second = send(&harness, "old");
    // A steer and a Stop of a turn that has not opened find none, once the agent is there.
    let steer = json!({
        "threadId": "t1", "runId": "r1", "providerThread": { "id": "pt1" },
        "providerTurnId": "not-open",
        "message": { "messageId": "m2", "text": "and this", "attachments": [] },
    });
    let steering = tokio::spawn(harness.runtime.run(Operation::SteerTurn, steer));
    let stop = json!({ "providerThread": { "id": "pt1" }, "providerTurnId": "not-open" });
    let stopping = tokio::spawn(harness.runtime.run(Operation::InterruptTurn, stop));
    tokio::task::yield_now().await;
    assert!(!second.is_finished() && !steering.is_finished() && !stopping.is_finished());

    let initialize = json!({ "protocolVersion": 1, "agentCapabilities": loads() });
    next.answer(&request, initialize).await.unwrap();
    let request = next.expect("session/new").await.unwrap();
    let mut created = setup(&["old", "new"]);
    created["sessionId"] = json!("s2");
    next.answer(&request, created).await.unwrap();
    let request = next.expect("session/load").await.unwrap();
    next.answer(&request, setup(&["old", "new"])).await.unwrap();
    switch_to(&mut next, "new", &["old", "new"]).await;
    starting.await.unwrap().expect("the turn starts");
    let error = second.await.unwrap().expect_err("one turn at a time");
    assert!(error.running_turn().is_some());
    steering.await.unwrap().expect_err("nothing to steer");
    stopping.await.unwrap().expect("nothing to stop");
    finish(&mut harness, &mut next).await;
}
