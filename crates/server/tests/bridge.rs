//! The bridge supervisor against a fake bridge process
//! (`src/bin/tern-fake-bridge.rs`): requests both ways, notifications,
//! cancellation, the handshake, a crash and the start after it, and shutdown.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server::bridge::{
    BASELINE, Bridge, BridgeError, CallError, Command, Event, Handler, Options, PROTOCOL_VERSION,
    RpcError, StartError,
};
use tokio::sync::mpsc;

/// Answers the fake's requests to Rust.
#[derive(Default)]
struct Server {
    /// Set when a `server.wait` request was dropped before it finished.
    wait_aborted: Arc<AtomicBool>,
}

struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Handler for Server {
    fn request(
        &self,
        method: String,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, RpcError>> {
        let aborted = self.wait_aborted.clone();
        Box::pin(async move {
            match method.as_str() {
                "thread.hasPendingWake" => Ok(json!({ "pending": params["threadId"] == "t1" })),
                "server.wait" => {
                    let _guard = SetOnDrop(aborted);
                    std::future::pending::<()>().await;
                    Ok(Value::Null)
                }
                _ => Err(RpcError::method_not_found(&method)),
            }
        })
    }
}

fn command(env: &[(&str, &str)]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tern-fake-bridge"));
    for (key, value) in env {
        command = command.env(key, value);
    }
    command
}

fn options(command: Command, server: Arc<Server>) -> Options {
    let mut options = Options::new(command, server);
    options.startup_timeout = Duration::from_secs(10);
    options.shutdown_timeout = Duration::from_millis(500);
    options.restart_delay = Duration::from_millis(10);
    options
}

fn start(env: &[(&str, &str)]) -> (Arc<Bridge>, mpsc::Receiver<Event>, Arc<Server>) {
    let server = Arc::new(Server::default());
    let (bridge, events) = Bridge::new(options(command(env), server.clone()));
    (bridge, events, server)
}

async fn next(events: &mut mpsc::Receiver<Event>) -> Event {
    tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("an event in time")
        .expect("the bridge still reports")
}

#[tokio::test]
async fn starts_on_first_use_and_answers_requests() {
    let (bridge, _events, _) = start(&[]);
    assert!(bridge.running().await.is_none(), "nothing started it yet");
    assert_eq!(
        bridge.request("echo", json!({ "a": 1 })).await,
        Ok(json!({ "a": 1 }))
    );
    let client = bridge.running().await.expect("running");
    assert_eq!(client.generation, 1);
    assert_eq!(client.info["protocolVersion"], json!(PROTOCOL_VERSION));
    assert_eq!(client.info["baseline"], json!(BASELINE));
    bridge.shutdown().await;
}

#[tokio::test]
async fn a_failure_keeps_its_data() {
    let (bridge, _events, _) = start(&[]);
    let data = json!({ "_tag": "ProviderAdapterProtocolError", "detail": "x" });
    assert_eq!(
        bridge.request("fail", data.clone()).await,
        Err(BridgeError::Call(CallError::Failed(RpcError {
            code: RpcError::FAILED,
            message: "failed".into(),
            data: Some(data),
        })))
    );
    bridge.shutdown().await;
}

#[tokio::test]
async fn notifications_arrive_in_order_before_the_answer() {
    let (bridge, mut events, _) = start(&[]);
    let count = bridge
        .request("notify", json!({ "method": "session.event", "count": 3 }))
        .await;
    assert_eq!(count, Ok(json!(3)));
    for index in 0..3 {
        match next(&mut events).await {
            Event::Notification {
                generation,
                method,
                params,
            } => {
                assert_eq!(generation, 1);
                assert_eq!(method, "session.event");
                assert_eq!(params, json!({ "index": index }));
            }
            other => panic!("expected a notification, got {other:?}"),
        }
    }
    bridge.shutdown().await;
}

#[tokio::test]
async fn a_dropped_request_is_cancelled_in_the_bridge() {
    let (bridge, _events, _) = start(&[]);
    let client = bridge.client().await.unwrap();
    let slow = client.request("slow", json!({ "tag": "turn-1" }));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), slow)
            .await
            .is_err()
    );
    let mut cancelled = Value::Null;
    for _ in 0..100 {
        cancelled = client.request("cancelled", json!({})).await.unwrap();
        if cancelled != json!([]) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(cancelled, json!(["turn-1"]));
    // A request that finishes is not reported as cancelled.
    assert_eq!(
        client
            .request("slow", json!({ "tag": "quick", "ms": 1 }))
            .await,
        Ok(json!("quick"))
    );
    assert_eq!(
        client.request("cancelled", json!({})).await,
        Ok(json!(["turn-1"]))
    );
    bridge.shutdown().await;
}

#[tokio::test]
async fn the_bridge_asks_rust_and_can_cancel_what_it_asked() {
    let (bridge, _events, server) = start(&[]);
    assert_eq!(
        bridge
            .request(
                "ask",
                json!({ "method": "thread.hasPendingWake", "params": { "threadId": "t1" } })
            )
            .await,
        Ok(json!({ "ok": { "pending": true } }))
    );
    let unknown = bridge
        .request("ask", json!({ "method": "no.such", "params": {} }))
        .await
        .unwrap();
    assert_eq!(unknown["error"]["code"], json!(RpcError::METHOD_NOT_FOUND));

    bridge
        .request(
            "ask_cancel",
            json!({ "method": "server.wait", "after_ms": 50 }),
        )
        .await
        .unwrap();
    for _ in 0..100 {
        if server.wait_aborted.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(server.wait_aborted.load(Ordering::SeqCst));
    bridge.shutdown().await;
}

#[tokio::test]
async fn a_crash_loses_its_sessions_and_the_next_use_starts_again() {
    let starts = Arc::new(AtomicUsize::new(0));
    let settings = Arc::new(Mutex::new(json!({ "version": 1 })));
    let mut options = options(command(&[]), Arc::new(Server::default()));
    options.initialize = Box::new({
        let starts = starts.clone();
        let settings = settings.clone();
        move || {
            starts.fetch_add(1, Ordering::SeqCst);
            json!({ "settings": settings.lock().unwrap().clone() })
        }
    });
    let (bridge, mut events) = Bridge::new(options);

    let first = bridge.client().await.unwrap();
    let pending = tokio::spawn({
        let first = first.clone();
        async move { first.request("slow", json!({ "tag": "lost" })).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        bridge
            .request("crash", json!({ "code": 3 }))
            .await
            .is_err_and(|error| error == BridgeError::Call(CallError::Closed))
    );
    assert_eq!(pending.await.unwrap(), Err(CallError::Closed));
    match next(&mut events).await {
        Event::Exited { generation, status } => {
            assert_eq!(generation, 1);
            assert_eq!(status.and_then(|status| status.code()), Some(3));
        }
        other => panic!("expected the exit, got {other:?}"),
    }
    assert!(bridge.running().await.is_none());

    // The new start gets the settings as they are now.
    *settings.lock().unwrap() = json!({ "version": 2 });
    let second = bridge.client().await.unwrap();
    assert_eq!(second.generation, 2);
    assert_eq!(starts.load(Ordering::SeqCst), 2);
    let init = second.request("initialized", json!({})).await.unwrap();
    assert_eq!(init["settings"], json!({ "version": 2 }));
    assert_eq!(init["protocolVersion"], json!(PROTOCOL_VERSION));
    assert_eq!(init["baseline"], json!(BASELINE));
    // The old handle stays dead rather than reaching the new process.
    assert_eq!(
        first.request("echo", json!({})).await,
        Err(CallError::Closed)
    );
    bridge.shutdown().await;
}

#[tokio::test]
async fn a_bridge_from_another_baseline_or_protocol_is_refused_and_stopped() {
    for (env, expected) in [
        (
            ("FAKE_BASELINE", "0000000"),
            StartError::Incompatible {
                protocol_version: Some(PROTOCOL_VERSION),
                baseline: Some("0000000".into()),
                expected: (PROTOCOL_VERSION, Some(BASELINE.into())),
            },
        ),
        (
            ("FAKE_PROTOCOL", "99"),
            StartError::Incompatible {
                protocol_version: Some(99),
                baseline: Some(BASELINE.into()),
                expected: (PROTOCOL_VERSION, Some(BASELINE.into())),
            },
        ),
    ] {
        let (bridge, mut events, _) = start(&[env]);
        assert_eq!(bridge.client().await.err(), Some(expected));
        assert!(matches!(
            next(&mut events).await,
            Event::Exited { generation: 1, .. }
        ));
        assert!(bridge.running().await.is_none());
    }
}

#[tokio::test]
async fn a_bridge_that_does_not_initialize_in_time_is_stopped() {
    let mut options = options(
        command(&[("FAKE_INIT", "hang")]),
        Arc::new(Server::default()),
    );
    options.startup_timeout = Duration::from_millis(300);
    let (bridge, mut events) = Bridge::new(options);
    assert!(matches!(
        bridge.client().await,
        Err(StartError::Initialize(_))
    ));
    assert!(matches!(
        next(&mut events).await,
        Event::Exited { generation: 1, .. }
    ));
}

#[tokio::test]
async fn shutdown_lets_the_bridge_exit_and_kills_one_that_does_not() {
    for (env, clean) in [
        (("FAKE_SHUTDOWN", ""), true),
        (("FAKE_SHUTDOWN", "hang"), false),
    ] {
        let (bridge, mut events, _) = start(&[env]);
        bridge.client().await.unwrap();
        bridge.shutdown().await;
        match next(&mut events).await {
            Event::Exited { status, .. } => {
                let status = status.expect("an exit status");
                assert_eq!(status.success(), clean, "{env:?}: {status:?}");
            }
            other => panic!("expected the exit, got {other:?}"),
        }
        assert_eq!(bridge.client().await.err(), Some(StartError::ShutDown));
    }
}
