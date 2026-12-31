//! The process and peer handling (`tern-server-bridge`) against a fake program
//! (`src/bin/tern-fake-bridge.rs`): requests both ways, notifications,
//! cancellation, the handshake, a crash and the start after it, and shutdown.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server::bridge::{
    Bridge, BridgeError, CallError, Client, Command, Event, Handler, Options, RpcError, StartError,
};
use tokio::sync::{Notify, mpsc};

use crate::common::PATIENCE;

/// Answers the fake's requests to Rust.
#[derive(Default)]
struct Server {
    /// Told when a `server.wait` request has come.
    waiting: Arc<Notify>,
    /// Told when a `server.wait` request was dropped before it finished.
    wait_aborted: Arc<Notify>,
}

struct TellOnDrop(Arc<Notify>);

impl Drop for TellOnDrop {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

impl Handler for Server {
    fn request(
        &self,
        method: String,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, RpcError>> {
        let (waiting, aborted) = (self.waiting.clone(), self.wait_aborted.clone());
        Box::pin(async move {
            match method.as_str() {
                "thread.hasPendingWake" => Ok(json!({ "pending": params["threadId"] == "t1" })),
                "server.wait" => {
                    let _guard = TellOnDrop(aborted);
                    waiting.notify_one();
                    std::future::pending::<()>().await;
                    Ok(Value::Null)
                }
                _ => Err(RpcError::method_not_found(&method)),
            }
        })
    }
}

/// The protocol the tests speak, which the fake answers with unless `FAKE_PROTOCOL` says otherwise.
const PROTOCOL_VERSION: u64 = 7;

fn command(env: &[(&str, &str)]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tern-fake-bridge"));
    for (key, value) in env {
        command = command.env(key, value);
    }
    command
}

fn options(command: Command, server: Arc<Server>) -> Options {
    let mut options = Options::new(command, server, PROTOCOL_VERSION);
    options.startup_timeout = PATIENCE;
    options.shutdown_timeout = PATIENCE;
    options.restart_delay = Duration::from_millis(10);
    options
}

fn start(env: &[(&str, &str)]) -> (Arc<Bridge>, mpsc::Receiver<Event>, Arc<Server>) {
    let server = Arc::new(Server::default());
    let (bridge, events) = Bridge::new(options(command(env), server.clone()));
    (bridge, events, server)
}

async fn next(events: &mut mpsc::Receiver<Event>) -> Result<Event, &'static str> {
    tokio::time::timeout(PATIENCE, events.recv())
        .await
        .map_err(|_| "timed out waiting for a bridge event")?
        .ok_or("the bridge stopped reporting events")
}

/// Asks the fake for its list `method` until the list has `tag`, and returns it.
async fn listed(client: &Client, method: &str, tag: &str) -> Result<Value, String> {
    let listed = async {
        loop {
            let list = client.request(method, json!({})).await;
            let list = list.map_err(|error| format!("{method}: {error:?}"))?;
            if list
                .as_array()
                .is_some_and(|list| list.contains(&json!(tag)))
            {
                return Ok(list);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(PATIENCE, listed)
        .await
        .map_err(|_| format!("{tag} is not among the {method}"))?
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
async fn notifications_arrive_in_order_before_the_answer() -> Result<(), &'static str> {
    let (bridge, mut events, _) = start(&[]);
    let count = bridge
        .request("notify", json!({ "method": "session.event", "count": 3 }))
        .await;
    assert_eq!(count, Ok(json!(3)));
    for index in 0..3 {
        match next(&mut events).await? {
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
    Ok(())
}

#[tokio::test]
async fn a_dropped_request_is_cancelled_in_the_bridge() {
    let (bridge, _events, _) = start(&[]);
    let client = bridge.client().await.unwrap();
    // Dropped once the fake works on it.
    tokio::select! {
        answer = client.request("slow", json!({ "tag": "turn-1" })) => panic!("{answer:?}"),
        started = listed(&client, "started", "turn-1") => { started.unwrap(); }
    }
    assert_eq!(
        listed(&client, "cancelled", "turn-1").await,
        Ok(json!(["turn-1"]))
    );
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

    let cancel = async {
        tokio::time::timeout(PATIENCE, server.waiting.notified())
            .await
            .expect("the request came");
        bridge.request("cancel_asked", json!({})).await
    };
    let ask = bridge.request("ask_cancel", json!({ "method": "server.wait" }));
    let (asked, cancelled) = tokio::join!(ask, cancel);
    asked.unwrap();
    cancelled.unwrap();
    tokio::time::timeout(PATIENCE, server.wait_aborted.notified())
        .await
        .expect("the cancel dropped the request");
    bridge.shutdown().await;
}

#[tokio::test]
async fn a_crash_loses_its_sessions_and_the_next_use_starts_again() -> Result<(), &'static str> {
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
    listed(&first, "started", "lost").await.unwrap();
    assert!(
        bridge
            .request("crash", json!({ "code": 3 }))
            .await
            .is_err_and(|error| error == BridgeError::Call(CallError::Closed))
    );
    assert_eq!(pending.await.unwrap(), Err(CallError::Closed));
    match next(&mut events).await? {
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
    // The old handle stays dead rather than reaching the new process.
    assert_eq!(
        first.request("echo", json!({})).await,
        Err(CallError::Closed)
    );
    bridge.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_program_speaking_another_protocol_is_refused_and_stopped() -> Result<(), &'static str> {
    let (bridge, mut events, _) = start(&[("FAKE_PROTOCOL", "99")]);
    assert_eq!(
        bridge.client().await.err(),
        Some(StartError::Incompatible {
            protocol_version: Some(99),
            expected: PROTOCOL_VERSION,
        })
    );
    assert!(matches!(
        next(&mut events).await?,
        Event::Exited { generation: 1, .. }
    ));
    assert!(bridge.running().await.is_none());
    Ok(())
}

#[tokio::test]
async fn a_bridge_that_does_not_initialize_in_time_is_stopped() -> Result<(), &'static str> {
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
        next(&mut events).await?,
        Event::Exited { generation: 1, .. }
    ));
    Ok(())
}

#[tokio::test]
async fn shutdown_lets_the_bridge_exit_and_kills_one_that_does_not() -> Result<(), &'static str> {
    // Only the one that hangs is killed, so only it gets a short time.
    for (env, clean, shutdown_timeout) in [
        (("FAKE_SHUTDOWN", ""), true, PATIENCE),
        (("FAKE_SHUTDOWN", "hang"), false, Duration::from_millis(500)),
    ] {
        let mut options = options(command(&[env]), Arc::new(Server::default()));
        options.shutdown_timeout = shutdown_timeout;
        let (bridge, mut events) = Bridge::new(options);
        bridge.client().await.unwrap();
        bridge.shutdown().await;
        match next(&mut events).await? {
            Event::Exited { status, .. } => {
                let status = status.expect("an exit status");
                assert_eq!(status.success(), clean, "{env:?}: {status:?}");
            }
            other => panic!("expected the exit, got {other:?}"),
        }
        assert_eq!(bridge.client().await.err(), Some(StartError::ShutDown));
    }
    Ok(())
}
