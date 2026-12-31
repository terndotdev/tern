//! A program for the process and peer tests (`tests/it/bridge.rs`). It speaks
//! the framing and handshake of `tern-server-bridge` and nothing else; each
//! method exercises one thing the Rust side must handle.
//!
//! - `initialize` answers with `FAKE_PROTOCOL` (default the version it was
//!   sent). `FAKE_INIT=hang` never answers it, `FAKE_INIT=fail` fails it.
//! - `initialized` returns the params `initialize` came with.
//! - `echo` returns its params; `fail` fails with them as `data`.
//! - `slow {tag, ms}` answers `tag` after `ms` (default ten minutes);
//!   `started` lists the tags of the slow requests it began, and `cancelled`
//!   those of the ones cancelled before they were answered.
//! - `notify {method, count}` sends `count` notifications `{index}` before it
//!   answers.
//! - `ask {method, params}` sends that request to Rust and returns
//!   `{ok}` or `{error}`. `ask_cancel {method}` sends one and drops it on
//!   `cancel_asked`.
//! - `notifications` lists the notifications Rust sent, as `{method, params}`.
//! - `crash {code}` exits at once with `code`.
//! - `shutdown` answers, then the process exits when its input closes, or
//!   never with `FAKE_SHUTDOWN=hang`.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server::bridge::{CallError, Handler, Notification, Peer, RpcError};
use tokio::sync::{Notify, mpsc};

#[derive(Default)]
struct Fake {
    peer: OnceLock<Peer>,
    init: Mutex<Value>,
    cancel_asked: Notify,
    started: Mutex<Vec<Value>>,
    cancelled: Arc<Mutex<Vec<Value>>>,
    received: Mutex<Vec<Value>>,
}

impl Fake {
    fn peer(&self) -> Result<&Peer, RpcError> {
        self.peer
            .get()
            .ok_or_else(|| RpcError::new(RpcError::INTERNAL, "fake bridge peer is not initialized"))
    }

    async fn record_notifications(
        &self,
        mut notifications: mpsc::Receiver<Notification>,
    ) -> Result<(), RpcError> {
        while let Some(notification) = notifications.recv().await {
            lock_state(&self.received, "notification history")?.push(json!({
                "method": notification.method,
                "params": notification.params,
            }));
        }
        Ok(())
    }
}

fn lock_state<'a, T>(
    state: &'a Mutex<T>,
    description: &str,
) -> Result<MutexGuard<'a, T>, RpcError> {
    state.lock().map_err(|_| {
        RpcError::new(
            RpcError::INTERNAL,
            format!("fake bridge {description} lock is poisoned"),
        )
    })
}

struct Unfinished {
    tag: Value,
    cancelled: Arc<Mutex<Vec<Value>>>,
    done: bool,
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        match lock_state(&self.cancelled, "cancellation history") {
            Ok(mut cancelled) => cancelled.push(self.tag.clone()),
            Err(error) => eprintln!("{}", error.message),
        }
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

struct Answers(Arc<Fake>);

impl Handler for Answers {
    fn request(
        &self,
        method: String,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, RpcError>> {
        let fake = self.0.clone();
        Box::pin(async move {
            match method.as_str() {
                "initialize" => {
                    match env("FAKE_INIT").as_deref() {
                        Some("hang") => std::future::pending::<()>().await,
                        Some("fail") => return Err(RpcError::new(RpcError::FAILED, "no")),
                        _ => {}
                    }
                    *lock_state(&fake.init, "initialization state")? = params.clone();
                    let protocol = env("FAKE_PROTOCOL")
                        .and_then(|value| value.parse::<u64>().ok())
                        .map_or_else(|| params["protocolVersion"].clone(), Value::from);
                    Ok(json!({
                        "protocolVersion": protocol,
                        "pid": std::process::id(),
                    }))
                }
                "initialized" => Ok(lock_state(&fake.init, "initialization state")?.clone()),
                "echo" => Ok(params),
                "fail" => Err(RpcError {
                    code: RpcError::FAILED,
                    message: "failed".into(),
                    data: Some(params),
                }),
                "slow" => {
                    let mut unfinished = Unfinished {
                        tag: params["tag"].clone(),
                        cancelled: fake.cancelled.clone(),
                        done: false,
                    };
                    lock_state(&fake.started, "start history")?.push(unfinished.tag.clone());
                    let ms = params["ms"].as_u64().unwrap_or(600_000);
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    unfinished.done = true;
                    Ok(unfinished.tag.clone())
                }
                "started" => Ok(Value::Array(
                    lock_state(&fake.started, "start history")?.clone(),
                )),
                "cancelled" => Ok(Value::Array(
                    lock_state(&fake.cancelled, "cancellation history")?.clone(),
                )),
                "notifications" => Ok(Value::Array(
                    lock_state(&fake.received, "notification history")?.clone(),
                )),
                "notify" => {
                    let peer = fake.peer()?;
                    let method = params["method"].as_str().unwrap_or("tick");
                    let count = params["count"].as_u64().unwrap_or(1);
                    for index in 0..count {
                        let _ = peer.notify(method, json!({ "index": index }));
                    }
                    Ok(json!(count))
                }
                "ask" => {
                    let method = params["method"].as_str().unwrap_or_default();
                    Ok(
                        match fake.peer()?.request(method, params["params"].clone()).await {
                            Ok(value) => json!({ "ok": value }),
                            Err(CallError::Failed(error)) => json!({ "error": error }),
                            Err(CallError::Closed) => json!({ "error": "closed" }),
                        },
                    )
                }
                "ask_cancel" => {
                    let method = params["method"].as_str().unwrap_or_default();
                    tokio::select! {
                        _ = fake.peer()?.request(method, Value::Null) => {}
                        () = fake.cancel_asked.notified() => {}
                    }
                    Ok(Value::Null)
                }
                "cancel_asked" => {
                    fake.cancel_asked.notify_one();
                    Ok(Value::Null)
                }
                "crash" => {
                    let code = params["code"].as_i64().unwrap_or(1);
                    std::process::exit(code as i32)
                }
                "shutdown" => Ok(Value::Null),
                other => Err(RpcError::method_not_found(other)),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    eprintln!("fake bridge {} started", std::process::id());
    let fake = Arc::new(Fake::default());
    let (notifications, received) = mpsc::channel(16);
    let (peer, reading) = Peer::spawn(
        tokio::io::stdin(),
        tokio::io::stdout(),
        Arc::new(Answers(fake.clone())),
        notifications,
    );
    let _ = fake.peer.set(peer);
    tokio::spawn({
        let fake = fake.clone();
        async move {
            if let Err(error) = fake.record_notifications(received).await {
                eprintln!("{}", error.message);
            }
        }
    });
    let _ = reading.await;
    if env("FAKE_SHUTDOWN").as_deref() == Some("hang") {
        std::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poison<T>(lock: &Mutex<T>) {
        assert!(
            std::panic::catch_unwind(|| {
                let _guard = lock.lock().unwrap();
                panic!("poison fixture");
            })
            .is_err()
        );
        assert!(lock.is_poisoned());
    }

    #[tokio::test]
    async fn a_missing_peer_only_fails_requests_that_need_it() {
        let answers = Answers(Arc::new(Fake::default()));
        let params = json!({"fixture": true});
        assert_eq!(
            answers.request("echo".into(), params.clone()).await,
            Ok(params)
        );
        for method in ["notify", "ask", "ask_cancel"] {
            assert_eq!(
                answers.request(method.into(), Value::Null).await,
                Err(RpcError::new(
                    RpcError::INTERNAL,
                    "fake bridge peer is not initialized"
                ))
            );
        }
    }

    #[tokio::test]
    async fn a_poisoned_history_fails_reads_and_stops_notification_recording() {
        let fake = Arc::new(Fake::default());
        let answers = Answers(fake.clone());
        for (method, label) in [
            ("initialized", "initialization state"),
            ("cancelled", "cancellation history"),
            ("notifications", "notification history"),
        ] {
            match method {
                "initialized" => poison(&fake.init),
                "cancelled" => poison(&fake.cancelled),
                _ => poison(&fake.received),
            }
            assert_eq!(
                answers.request(method.into(), Value::Null).await,
                Err(RpcError::new(
                    RpcError::INTERNAL,
                    format!("fake bridge {label} lock is poisoned")
                ))
            );
        }

        let (send, received) = mpsc::channel(1);
        assert!(
            send.try_send(Notification {
                method: "fixture".into(),
                params: Value::Null,
            })
            .is_ok()
        );
        drop(send);
        assert_eq!(
            fake.record_notifications(received).await,
            Err(RpcError::new(
                RpcError::INTERNAL,
                "fake bridge notification history lock is poisoned"
            ))
        );
    }

    #[test]
    fn dropping_an_unfinished_request_with_poisoned_cancellation_history_does_not_panic() {
        let cancelled = Arc::new(Mutex::new(Vec::new()));
        poison(&cancelled);
        drop(Unfinished {
            tag: json!("fixture"),
            cancelled,
            done: false,
        });
    }
}
