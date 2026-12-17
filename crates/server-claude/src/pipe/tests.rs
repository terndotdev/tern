use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tern_server_bridge::{Handler, RpcError};

use super::node::{Link, LinkError, NodePipe, Router, STOPPED};
use super::*;

/// Records what reaches the program and answers from a script.
#[derive(Default)]
struct FakeLink {
    sent: Mutex<Vec<(Option<u64>, &'static str, Value)>>,
    answers: Mutex<Vec<Result<(u64, Value), LinkError>>>,
}

impl FakeLink {
    fn sent(&self) -> Vec<(Option<u64>, &'static str, Value)> {
        self.sent.lock().unwrap().clone()
    }

    fn answer(&self, answer: Result<(u64, Value), LinkError>) {
        self.answers.lock().unwrap().push(answer);
    }
}

impl Link for FakeLink {
    fn request(
        &self,
        generation: Option<u64>,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<(u64, Value), LinkError>> {
        self.sent.lock().unwrap().push((generation, method, params));
        let mut answers = self.answers.lock().unwrap();
        let answer = if answers.is_empty() {
            Ok((generation.unwrap_or(1), Value::Null))
        } else {
            answers.remove(0)
        };
        Box::pin(async move { answer })
    }
}

/// Records what the SDK asked and answers with what it was asked.
#[derive(Default)]
struct Echo {
    pids: Mutex<Vec<u32>>,
}

impl QueryCallbacks for Echo {
    fn spawned(&self, pid: u32) -> CallbackAnswer<()> {
        self.pids.lock().unwrap().push(pid);
        Box::pin(async { Ok(()) })
    }
    fn can_use_tool(&self, request: Value) -> CallbackAnswer {
        Box::pin(async move { Ok(json!({ "behavior": "allow", "asked": request })) })
    }
    fn elicitation(&self, _: Value) -> CallbackAnswer {
        Box::pin(async { Err(CallbackError("declined here".into())) })
    }
    fn user_dialog(&self, request: Value) -> CallbackAnswer {
        Box::pin(async move { Ok(request) })
    }
    fn hook(&self, request: Value) -> CallbackAnswer {
        Box::pin(async move { Ok(json!({ "hook": request["event"] })) })
    }
}

fn pipe() -> (NodePipe, Arc<FakeLink>, Arc<Router>) {
    let link = Arc::new(FakeLink::default());
    let router = Arc::new(Router::default());
    (NodePipe::new(link.clone(), router.clone()), link, router)
}

fn start_with_hooks() -> QueryStart {
    let mut options = Map::new();
    options.insert("model".into(), json!("claude-test"));
    let mut hooks = Map::new();
    hooks.insert("SubagentStart".into(), json!([{}]));
    hooks.insert("Stop".into(), json!([]));
    QueryStart {
        options,
        callbacks: Callbacks {
            can_use_tool: true,
            ..Callbacks::default()
        },
        hooks,
    }
}

#[tokio::test]
async fn poisoned_routes_end_open_queries_and_reject_new_ones() {
    let (pipe, link, router) = pipe();
    let mut query = pipe
        .start(QueryStart::default(), Arc::new(Echo::default()))
        .await
        .unwrap();
    router.poison_for_test();

    let result = pipe
        .start(QueryStart::default(), Arc::new(Echo::default()))
        .await;
    assert!(matches!(result, Err(SdkError::Unavailable(message)) if message.contains("poisoned")));
    assert_eq!(link.sent().len(), 1);
    let ended = query.events.try_recv().unwrap();
    assert!(
        matches!(ended, QueryEvent::Ended(end) if end.error.as_ref().is_some_and(|error| error.message.contains("poisoned")))
    );
}

#[tokio::test]
async fn a_query_starts_with_its_callbacks_and_hooks_and_hears_its_messages_then_its_end() {
    let (pipe, link, router) = pipe();
    link.answer(Ok((3, Value::Null)));
    let mut query = pipe
        .start(start_with_hooks(), Arc::new(Echo::default()))
        .await
        .unwrap();
    let (generation, method, params) = link.sent().remove(0);
    assert_eq!((generation, method), (None, method::QUERY_START));
    assert_eq!(params["queryId"], json!(query.id));
    assert_eq!(params["options"], json!({ "model": "claude-test" }));
    assert_eq!(
        params["callbacks"],
        json!({ "canUseTool": true, "onElicitation": false, "onUserDialog": false })
    );
    // A hook event with no matchers installs nothing.
    assert_eq!(params["hooks"], json!({ "SubagentStart": [{}] }));

    router.notification(
        method::MESSAGE,
        json!({ "queryId": query.id, "message": { "type": "system", "subtype": "init" } }),
    );
    router.notification(
        method::ENDED,
        json!({
            "queryId": query.id,
            "error": {
                "message": "Claude Code process exited with code 1: boom",
                "errorClass": "process_exited_nonzero",
                "telemetryMessage": "Claude Code process exited with code 1",
            },
            "stderr": "boom",
        }),
    );
    assert_eq!(
        query.events.recv().await,
        Some(QueryEvent::Message(
            json!({ "type": "system", "subtype": "init" })
        ))
    );
    assert_eq!(
        query.events.recv().await,
        Some(QueryEvent::Ended(QueryEnd {
            error: Some(QueryFailure {
                message: "Claude Code process exited with code 1: boom".into(),
                error_class: Some("process_exited_nonzero".into()),
                telemetry_message: Some("Claude Code process exited with code 1".into()),
            }),
            stderr: Some("boom".into()),
        }))
    );
    assert_eq!(query.events.recv().await, None);
    // An ended query takes nothing more, and closing it again is no error.
    assert_eq!(
        query.control.control(Control::Interrupt).await,
        Err(SdkError::NotRunning)
    );
    assert_eq!(query.control.close(false).await, Ok(()));
    assert_eq!(link.sent().len(), 1);
}

#[tokio::test]
async fn controls_go_to_the_start_that_runs_the_query() {
    let (pipe, link, _) = pipe();
    link.answer(Ok((2, Value::Null)));
    let query = pipe
        .start(QueryStart::default(), Arc::new(Echo::default()))
        .await
        .unwrap();
    query
        .control
        .input(json!({ "type": "user", "message": { "role": "user", "content": "hi" } }))
        .await
        .unwrap();
    query
        .control
        .control(Control::SetModel("claude-next".into()))
        .await
        .unwrap();
    query.control.close(true).await.unwrap();
    let sent = link.sent();
    assert_eq!(
        sent[1..]
            .iter()
            .map(|(generation, method, params)| (*generation, *method, params.clone()))
            .collect::<Vec<_>>(),
        vec![
            (
                Some(2),
                method::QUERY_INPUT,
                json!({
                    "queryId": query.id,
                    "message": { "type": "user", "message": { "role": "user", "content": "hi" } },
                })
            ),
            (
                Some(2),
                method::QUERY_CONTROL,
                json!({
                    "queryId": query.id,
                    "operation": "setModel",
                    "input": { "model": "claude-next" },
                })
            ),
            (
                Some(2),
                method::QUERY_CLOSE,
                json!({ "queryId": query.id, "kill": true })
            ),
        ]
    );
}

#[tokio::test]
async fn the_sdk_s_callbacks_reach_the_query_that_asked() {
    let (pipe, _, router) = pipe();
    let echo = Arc::new(Echo::default());
    let query = pipe
        .start(QueryStart::default(), echo.clone())
        .await
        .unwrap();
    let ask = |method: &str, params: Value| router.request(method.to_owned(), params);

    ask(method::SPAWNED, json!({ "queryId": query.id, "pid": 4242 }))
        .await
        .unwrap();
    assert_eq!(*echo.pids.lock().unwrap(), vec![4242]);
    let asked = json!({ "queryId": query.id, "toolName": "Bash", "input": { "command": "ls" } });
    assert_eq!(
        ask(method::CAN_USE_TOOL, asked.clone()).await,
        Ok(json!({ "behavior": "allow", "asked": asked }))
    );
    assert_eq!(
        ask(
            method::HOOK,
            json!({ "queryId": query.id, "event": "Stop" })
        )
        .await,
        Ok(json!({ "hook": "Stop" }))
    );
    // A callback that throws reaches the SDK as a failure with its message.
    assert_eq!(
        ask(method::ELICITATION, json!({ "queryId": query.id }))
            .await
            .unwrap_err()
            .message,
        "declined here"
    );
    // A query that is not running asks nothing.
    assert_eq!(
        ask(method::CAN_USE_TOOL, json!({ "queryId": "q999" }))
            .await
            .unwrap_err()
            .code,
        RpcError::FAILED
    );
}

#[tokio::test]
async fn the_program_s_exit_ends_the_queries_it_ran_and_no_other() {
    let (pipe, link, router) = pipe();
    link.answer(Ok((1, Value::Null)));
    link.answer(Ok((2, Value::Null)));
    let mut old = pipe
        .start(QueryStart::default(), Arc::new(Echo::default()))
        .await
        .unwrap();
    let mut new = pipe
        .start(QueryStart::default(), Arc::new(Echo::default()))
        .await
        .unwrap();
    router.exited(1);
    let Some(QueryEvent::Ended(end)) = old.events.recv().await else {
        panic!("the old query ended");
    };
    assert_eq!(end.error.unwrap().message, STOPPED);
    assert!(new.events.try_recv().is_err());

    // A start answered by a program that exited before the answer was read ends at once.
    link.answer(Ok((2, Value::Null)));
    router.exited(2);
    let mut late = pipe
        .start(QueryStart::default(), Arc::new(Echo::default()))
        .await
        .unwrap();
    assert!(matches!(
        late.events.recv().await,
        Some(QueryEvent::Ended(QueryEnd { error: Some(_), .. }))
    ));
    assert!(matches!(
        new.events.recv().await,
        Some(QueryEvent::Ended(_))
    ));
}

#[tokio::test]
async fn a_start_that_fails_leaves_nothing_routed() {
    let (pipe, link, router) = pipe();
    link.answer(Err(LinkError::Failed(RpcError::new(
        RpcError::FAILED,
        "Claude Code executable not found",
    ))));
    let error = pipe
        .start(QueryStart::default(), Arc::new(Echo::default()))
        .await
        .err()
        .unwrap();
    assert_eq!(
        error,
        SdkError::Failed {
            method: method::QUERY_START,
            message: "Claude Code executable not found".into(),
        }
    );
    assert!(
        router
            .request(method::SPAWNED.into(), json!({ "queryId": "q1", "pid": 1 }))
            .await
            .is_err()
    );
    link.answer(Err(LinkError::Start("node was not found".into())));
    assert_eq!(
        pipe.settings(None, vec!["user".into()]).await,
        Err(SdkError::Unavailable("node was not found".into()))
    );
}

#[tokio::test]
async fn session_file_calls_name_the_session_its_folder_and_its_home() {
    let (pipe, link, _) = pipe();
    let target = HistoryTarget {
        session_id: "s1".into(),
        dir: Some("/work".into()),
        config_dir: Some("/homes/b".into()),
    };
    for call in [
        HistoryCall::Messages,
        HistoryCall::Fork {
            up_to_message_id: Some("m9".into()),
        },
        HistoryCall::SubagentMessages {
            agent_id: "a1".into(),
            limit: Some(1),
        },
    ] {
        pipe.history(call, target.clone()).await.unwrap();
    }
    assert_eq!(
        link.sent()
            .into_iter()
            .map(|(_, method, params)| (method, params))
            .collect::<Vec<_>>(),
        vec![
            (
                method::SESSION_MESSAGES,
                json!({ "sessionId": "s1", "dir": "/work", "configDir": "/homes/b" })
            ),
            (
                method::SESSION_FORK,
                json!({
                    "sessionId": "s1", "dir": "/work", "configDir": "/homes/b", "upToMessageId": "m9",
                })
            ),
            (
                method::SUBAGENT_MESSAGES,
                json!({
                    "sessionId": "s1", "dir": "/work", "configDir": "/homes/b",
                    "agentId": "a1", "limit": 1,
                })
            ),
        ]
    );
}
