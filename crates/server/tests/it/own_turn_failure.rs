//! An own-mode turn whose fake adapter ends it without an error payload.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server::bridge::RpcError;
use tern_server_provider::Registry;
use tern_server_provider::adapter::{Answer, Opened, Operation, ProviderAdapter, SessionRuntime};
use tern_server_provider::error::AdapterError;
use tern_server_provider::event::SessionEvent;
use tern_server_wire::Answer as RpcAnswer;
use tokio::sync::mpsc;

use crate::common::{
    Socket, Streamed, TestResult, call, collect, open, replay, start_own, start_stream,
};

const DISPATCH: &str = "orchestration.dispatchCommand";
const SUBSCRIBE: &str = "orchestration.subscribeThread";
const SHELL: &str = "orchestration.subscribeShell";
const THREAD: &str = "failed-turn";
const AT: &str = "2026-12-10T00:00:00.000Z";
const TIMEOUT: Duration = Duration::from_secs(15);

struct FakeAdapter {
    events: mpsc::Sender<SessionEvent>,
    failure: Option<Value>,
}

impl ProviderAdapter for FakeAdapter {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn capabilities(&self, _: &str) -> Answer {
        Box::pin(async { Ok(json!({})) })
    }

    fn plan_selection_transition(&self, _: &str, _: Value) -> Answer {
        Box::pin(async { Ok(json!({})) })
    }

    fn open_session(&self, _: &str, input: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let events = self.events.clone();
        let failure = self.failure.clone();
        Box::pin(async move {
            let id = input["providerSessionId"]
                .as_str()
                .ok_or_else(|| {
                    AdapterError::Failed(RpcError::new(
                        RpcError::INVALID_PARAMS,
                        "missing fixture providerSessionId",
                    ))
                })?
                .to_owned();
            let provider_session = [
                ("id", json!(id)),
                ("driver", json!("codex")),
                ("providerInstanceId", json!("codex")),
                ("threadId", input["threadId"].clone()),
                ("status", json!("ready")),
                ("capabilities", json!({})),
                ("extensionStatuses", json!([])),
                ("createdAt", json!(AT)),
                ("updatedAt", json!(AT)),
                ("lastError", Value::Null),
            ]
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect();
            let session: Arc<dyn SessionRuntime> = Arc::new(FakeSession {
                id,
                opened: Opened {
                    provider_session,
                    ..Opened::default()
                },
                events,
                failure,
            });
            Ok(session)
        })
    }
}

struct FakeSession {
    id: String,
    opened: Opened,
    events: mpsc::Sender<SessionEvent>,
    failure: Option<Value>,
}

impl SessionRuntime for FakeSession {
    fn adapter(&self) -> &'static str {
        "fake"
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn opened(&self) -> &Opened {
        &self.opened
    }

    fn supports(&self, operation: Operation) -> bool {
        operation.required()
    }

    fn run(&self, operation: Operation, input: Value) -> Answer {
        let session_id = self.id.clone();
        let events = self.events.clone();
        let failure = self.failure.clone();
        Box::pin(async move {
            match operation {
                Operation::EnsureThread => {
                    let mut thread = input["existingProviderThread"].clone();
                    thread["providerSessionId"] = json!(session_id);
                    thread["nativeThreadRef"] =
                        json!({"driver": "codex", "nativeId": "fake-thread", "strength": "strong"});
                    thread["status"] = json!("idle");
                    Ok(thread)
                }
                Operation::StartTurn => {
                    let provider_thread_id = &input["providerThread"]["id"];
                    let mut terminal = json!({
                        "type": "turn.terminal", "driver": "codex", "status": "failed",
                        "providerTurnId": "fake-turn", "providerThreadId": provider_thread_id,
                        "runOrdinal": input["runOrdinal"], "threadDisposition": "reusable",
                    });
                    if let Some(failure) = failure {
                        terminal["failure"] = failure;
                        terminal["retry"] =
                            json!({"attempt": 2, "maxAttempts": 3, "retryDelayMs": 1000});
                        terminal["retryStartedAt"] = json!(AT);
                    } else {
                        terminal["stderr"] = json!("synthetic private provider output");
                    }
                    for event in [
                        json!({
                            "type": "provider_turn.updated",
                            "driver": "codex",
                            "threadId": input["threadId"],
                            "providerTurn": {
                                "id": "fake-turn", "providerThreadId": provider_thread_id,
                                "runAttemptId": input["attemptId"], "nodeId": input["rootNodeId"],
                                "nativeTurnRef": {"driver": "codex", "nativeId": "fake-turn", "strength": "strong"},
                                "ordinal": input["providerTurnOrdinal"], "status": "failed",
                                "startedAt": AT, "completedAt": AT,
                            },
                        }),
                        terminal,
                    ] {
                        events
                            .send(SessionEvent::Event {
                                session_id: session_id.clone(),
                                event,
                            })
                            .await
                            .map_err(|_| AdapterError::Closed)?;
                    }
                    Ok(Value::Null)
                }
                _ => Err(AdapterError::Closed),
            }
        })
    }

    fn context_window(&self, _: Value) -> Answer {
        Box::pin(async { Ok(json!({"window": null, "reuse": false})) })
    }

    fn close(&self) -> Answer<()> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn failed_turn_without_a_payload_has_a_durable_diagnostic() -> TestResult {
    let failure = json!({
        "class": "unknown",
        "message": "The turn failed without an error message.",
        "code": null,
        "retryable": null,
    });
    tokio::time::timeout(TIMEOUT, check_failed_turn(None, failure))
        .await
        .map_err(|_| "the fake provider and socket did not finish in time")??;
    Ok(())
}

#[tokio::test]
async fn a_reported_usage_limit_keeps_its_diagnostic_and_retry() -> TestResult {
    let failure = json!({
        "class": "usage_limit", "message": "The fake plan is temporarily out of requests.",
        "code": "rate_limit", "retryable": true, "resetAt": "2099-01-01T00:00:00.000Z",
    });
    tokio::time::timeout(TIMEOUT, check_failed_turn(Some(failure.clone()), failure))
        .await
        .map_err(|_| "the fake provider and socket did not finish in time")??;
    Ok(())
}

async fn stream(socket: &mut Socket, after: Option<i64>) -> TestResult<Vec<Value>> {
    let mut subscribe = json!({"threadId": THREAD, "requestCompletionMarker": true});
    if let Some(after) = after {
        subscribe["afterSequence"] = json!(after);
    }
    start_stream(socket, 1, SUBSCRIBE, &subscribe).await?;
    let mut streamed = Streamed::default();
    collect(
        socket,
        1,
        &mut streamed,
        |items| items.iter().any(|item| item["kind"] == "synchronized"),
        TIMEOUT,
    )
    .await?;
    Ok(streamed.items)
}

async fn shell_failure(address: &str, failure: &Value) -> TestResult {
    let mut socket = open(address).await?;
    start_stream(&mut socket, 1, SHELL, &json!({})).await?;
    let mut streamed = Streamed::default();
    collect(
        &mut socket,
        1,
        &mut streamed,
        |items| items.iter().any(|item| item["kind"] == "snapshot"),
        TIMEOUT,
    )
    .await?;
    let shell = &streamed.items[0]["snapshot"]["threads"][0];
    assert_eq!(shell["id"], THREAD, "{shell}");
    assert_eq!(shell["lastError"], failure["message"], "{shell}");
    assert_eq!(shell["lastErrorClass"], failure["class"], "{shell}");
    assert_eq!(shell["usageLimitResetAt"], failure["resetAt"], "{shell}");
    Ok(())
}

async fn check_failed_turn(provider_failure: Option<Value>, failure: Value) -> TestResult {
    let dir = tempfile::tempdir()?;
    let workspace = dir.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let (own, address) = start_own(dir.path()).await?;
    let (tx, rx) = mpsc::channel(8);
    let with_retry = provider_failure.is_some();
    let adapter = Arc::new(FakeAdapter {
        events: tx,
        failure: provider_failure,
    });
    own.turns
        .attach(Arc::new(Registry::new().route("codex", adapter)), rx);
    let mut socket = open(&address).await?;
    let project = json!({
        "type": "project.create", "commandId": "create-project", "projectId": "p-main",
        "title": "Failed turn test", "workspaceRoot": workspace,
    });
    let mut thread = replay::create_thread(THREAD, "default");
    thread["modelSelection"] = json!({"instanceId": "codex", "model": "gpt-5.4"});
    for (id, method, input) in [(1, "projects.mutate", project), (2, DISPATCH, thread)] {
        let answer = call(&mut socket, id, method, &input).await?;
        assert_eq!(answer["_tag"], "Success", "{answer}");
    }
    let mut before = open(&address).await?;
    let opening = stream(&mut before, None).await?;
    let cursor = opening
        .iter()
        .find_map(|item| item["snapshotSequence"].as_i64())
        .ok_or("opening thread snapshot has no sequence cursor")?;
    drop(before);
    let answer = call(&mut socket, 3, DISPATCH, &replay::message(THREAD, 0)).await?;
    assert_eq!(answer["_tag"], "Success", "{answer}");
    let answer = own
        .threads
        .wait(&json!({"projectId": "p-main", "threadId": THREAD, "timeoutMs": 10_000}))
        .await;
    let RpcAnswer::Exit(Ok(answer)) = answer else {
        return Err(format!("thread wait failed: {answer:?}").into());
    };
    assert_eq!(answer["timedOut"], false, "{answer}");
    assert_eq!(answer["run"]["status"], "failed", "{answer}");
    assert_eq!(answer["run"]["failure"], failure, "{answer}");
    drop(socket);

    let mut socket = open(&address).await?;
    let replayed = stream(&mut socket, Some(cursor)).await?;
    let settled = replayed
        .iter()
        .find(|item| {
            item["event"]["type"] == "run.updated" && item["event"]["payload"]["status"] == "failed"
        })
        .ok_or("the failed run is missing from replay")?;
    assert_eq!(settled["event"]["payload"]["failure"], failure);
    drop(socket);

    let mut socket = open(&address).await?;
    let reopened = stream(&mut socket, None).await?;
    let snapshot = reopened
        .iter()
        .find(|item| item["kind"] == "snapshot")
        .ok_or("reopened thread did not send a snapshot")?;
    assert_eq!(snapshot["projection"]["runs"][0]["failure"], failure);
    let items = snapshot["projection"]["turnItems"]
        .as_array()
        .ok_or("thread snapshot has no turn items")?;
    let error = items
        .iter()
        .find(|item| item["type"] == "error")
        .ok_or("thread snapshot has no error item")?;
    assert_eq!(error["failure"], failure);
    if with_retry {
        assert_eq!(error["title"], "Usage limit reached");
        assert_eq!(error["startedAt"], AT);
        assert_eq!(
            error["retry"],
            json!({"attempt": 2, "maxAttempts": 3, "retryDelayMs": 1000})
        );
    }
    shell_failure(&address, &failure).await?;

    if !with_retry {
        // The previous server stored this shape in the projection. A reconnect can still
        // decode the historical error item, and the shell and wait both explain the failure.
        own.db.write(|tx| {
            tx.execute(
                "UPDATE orchestration_v2_projection_runs \
                 SET payload_json = json_remove(payload_json, '$.failure') WHERE thread_id = ?1",
                [THREAD],
            )?;
            tx.execute(
                "UPDATE orchestration_v2_projection_turn_items \
                 SET payload_json = json_set(payload_json, '$.failure', NULL) \
                 WHERE thread_id = ?1 AND type = 'error'",
                [THREAD],
            )?;
            Ok::<_, rusqlite::Error>(())
        })?;
        let mut legacy = open(&address).await?;
        let items = stream(&mut legacy, None).await?;
        let card = items
            .iter()
            .find_map(|item| item["projection"]["turnItems"].as_array())
            .ok_or("legacy thread snapshot has no turn items")?
            .iter()
            .find(|item| item["type"] == "error")
            .ok_or("legacy thread snapshot has no error item")?;
        assert_eq!(card["failure"], failure);
        shell_failure(&address, &failure).await?;
        let answer = own
            .threads
            .wait(&json!({
                "projectId": "p-main", "threadId": THREAD, "timeoutMs": 10_000,
            }))
            .await;
        assert!(
            matches!(answer, RpcAnswer::Exit(Ok(result)) if result["run"]["failure"] == failure)
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_turn_adapter_reports_a_closed_event_sink() -> TestResult {
    let (events, receiver) = mpsc::channel(1);
    drop(receiver);
    let fake = FakeAdapter {
        events,
        failure: None,
    };
    let session = fake
        .open_session("codex", json!({"providerSessionId": "fixture"}))
        .await?;
    let result = tokio::time::timeout(
        TIMEOUT,
        session.run(
            Operation::StartTurn,
            json!({
                "threadId": THREAD, "providerThread": {"id": "fixture"}, "runOrdinal": 1,
            }),
        ),
    )
    .await?;
    assert_eq!(result, Err(AdapterError::Closed));
    Ok(())
}
