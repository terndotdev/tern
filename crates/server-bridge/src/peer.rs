//! One JSON-RPC connection with requests in both directions.
//!
//! Rust's requests get numeric ids. Dropping a request's future before its
//! answer cancels it: the peer forgets the id and sends `$/cancelRequest`. A
//! request from the other side runs in its own task until it is answered or
//! cancelled the same way.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{AbortHandle, JoinHandle};

use super::codec::{CANCEL, Id, Message, RpcError};

/// Answers the requests the other side sends.
pub trait Handler: Send + Sync + 'static {
    fn request(&self, method: String, params: Value)
    -> BoxFuture<'static, Result<Value, RpcError>>;
}

/// Refuses every request.
pub struct NoRequests;

impl Handler for NoRequests {
    fn request(&self, method: String, _: Value) -> BoxFuture<'static, Result<Value, RpcError>> {
        Box::pin(async move { Err(RpcError::method_not_found(&method)) })
    }
}

/// A notification the other side sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    pub method: String,
    pub params: Value,
}

/// Why a request has no answer.
#[derive(Debug, Clone, PartialEq)]
pub enum CallError {
    /// The other side answered with an error.
    Failed(RpcError),
    /// The connection closed first.
    Closed,
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(error) => write!(f, "{} ({})", error.message, error.code),
            Self::Closed => f.write_str("the connection closed"),
        }
    }
}

impl std::error::Error for CallError {}

type Answer = Result<Value, RpcError>;

struct Shared {
    /// Lines to write; `None` closes the writing side.
    out: mpsc::UnboundedSender<Option<String>>,
    pending: Mutex<HashMap<i64, oneshot::Sender<Answer>>>,
    /// Requests from the other side still running here.
    incoming: Mutex<HashMap<Id, AbortHandle>>,
    next_id: AtomicI64,
    closed: AtomicBool,
    closed_tx: watch::Sender<bool>,
}

impl Shared {
    fn send(&self, message: &Message) -> Result<(), CallError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(CallError::Closed);
        }
        self.out
            .send(Some(message.encode()))
            .map_err(|_| CallError::Closed)
    }

    fn answer(&self, id: Id, outcome: Answer) {
        let _ = self.send(&Message::Response { id, outcome });
    }
}

/// A handle on the connection. Clones share it.
#[derive(Clone)]
pub struct Peer {
    shared: Arc<Shared>,
}

impl Peer {
    /// Starts reading and writing. Notifications go to `notifications` in
    /// order, and reading waits while that queue is full. The returned task
    /// ends once the reading side does.
    pub fn spawn<R, W>(
        reader: R,
        writer: W,
        handler: Arc<dyn Handler>,
        notifications: mpsc::Sender<Notification>,
    ) -> (Self, JoinHandle<()>)
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out, lines) = mpsc::unbounded_channel();
        let (closed_tx, _) = watch::channel(false);
        let shared = Arc::new(Shared {
            out,
            pending: Mutex::default(),
            incoming: Mutex::default(),
            next_id: AtomicI64::new(1),
            closed: AtomicBool::new(false),
            closed_tx,
        });
        tokio::spawn(write(writer, lines));
        let reading = tokio::spawn(read(reader, shared.clone(), handler, notifications));
        (Self { shared }, reading)
    }

    /// Sends a request and waits for its answer. Dropping the future cancels
    /// the request.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, CallError> {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, answer) = oneshot::channel();
        self.shared
            .pending
            .lock()
            .expect("pending lock")
            .insert(id, sender);
        let mut guard = CancelOnDrop {
            shared: &self.shared,
            id,
            armed: true,
        };
        if let Err(error) = self.shared.send(&Message::Request {
            id: Id::Number(id),
            method: method.to_owned(),
            params,
        }) {
            guard.armed = false;
            self.shared
                .pending
                .lock()
                .expect("pending lock")
                .remove(&id);
            return Err(error);
        }
        let outcome = answer.await;
        guard.armed = false;
        match outcome {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(CallError::Failed(error)),
            Err(_) => Err(CallError::Closed),
        }
    }

    pub fn notify(&self, method: &str, params: Value) -> Result<(), CallError> {
        self.shared.send(&Message::Notification {
            method: method.to_owned(),
            params,
        })
    }

    /// Closes the writing side once what is queued is written, which is
    /// end of input for the other side.
    pub fn close_input(&self) {
        let _ = self.shared.out.send(None);
    }

    /// Ends every pending request with `Closed` and refuses new ones, as
    /// when the reading side ends. For a process that exited while something
    /// it left behind holds its output open.
    pub fn close(&self) {
        self.shared.close();
    }

    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::Acquire)
    }

    /// Resolves once the reading side ended.
    pub async fn closed(&self) {
        let mut closed = self.shared.closed_tx.subscribe();
        let _ = closed.wait_for(|closed| *closed).await;
    }
}

struct CancelOnDrop<'a> {
    shared: &'a Shared,
    id: i64,
    armed: bool,
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let waiting = self
            .shared
            .pending
            .lock()
            .expect("pending lock")
            .remove(&self.id)
            .is_some();
        if waiting {
            let _ = self.shared.send(&Message::Notification {
                method: CANCEL.to_owned(),
                params: json!({ "id": self.id }),
            });
        }
    }
}

async fn write<W: AsyncWrite + Unpin>(
    mut writer: W,
    mut lines: mpsc::UnboundedReceiver<Option<String>>,
) {
    while let Some(Some(line)) = lines.recv().await {
        if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
            return;
        }
    }
    let _ = writer.shutdown().await;
}

async fn read<R: AsyncRead + Unpin>(
    reader: R,
    shared: Arc<Shared>,
    handler: Arc<dyn Handler>,
    notifications: mpsc::Sender<Notification>,
) {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(text) = std::str::from_utf8(&line) else {
            tracing::warn!("the program wrote a line that is not UTF-8");
            continue;
        };
        let text = text.trim_end_matches(['\n', '\r']);
        if text.is_empty() {
            continue;
        }
        let message = match Message::decode(text) {
            Ok(message) => message,
            Err(error) => {
                tracing::warn!(%error, "the program wrote a line that is not JSON-RPC");
                continue;
            }
        };
        match message {
            Message::Response { id, outcome } => {
                let Id::Number(id) = id else { continue };
                let waiter = shared.pending.lock().expect("pending lock").remove(&id);
                if let Some(waiter) = waiter {
                    let _ = waiter.send(outcome);
                }
            }
            Message::Notification { method, params } if method == CANCEL => {
                let Some(id) = params
                    .get("id")
                    .and_then(|id| serde_json::from_value::<Id>(id.clone()).ok())
                else {
                    continue;
                };
                let task = shared.incoming.lock().expect("incoming lock").remove(&id);
                if let Some(task) = task {
                    task.abort();
                    shared.answer(id, Err(RpcError::new(RpcError::CANCELLED, "cancelled")));
                }
            }
            Message::Notification { method, params } => {
                if notifications
                    .send(Notification { method, params })
                    .await
                    .is_err()
                {
                    // Nobody reads them any more; keep answering requests.
                }
            }
            Message::Request { id, method, params } => {
                let mut incoming = shared.incoming.lock().expect("incoming lock");
                let answering = handler.request(method, params);
                let task_shared = shared.clone();
                let task_id = id.clone();
                let task = tokio::spawn(async move {
                    let outcome = answering.await;
                    // Leaving the map first means a late cancel finds nothing
                    // and sends no second answer.
                    let mine = task_shared
                        .incoming
                        .lock()
                        .expect("incoming lock")
                        .remove(&task_id)
                        .is_some();
                    if mine {
                        task_shared.answer(task_id, outcome);
                    }
                });
                incoming.insert(id, task.abort_handle());
            }
        }
    }
    shared.close();
}

impl Shared {
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        // Dropping the waiters ends their requests with `Closed`.
        self.pending.lock().expect("pending lock").clear();
        for (_, task) in self.incoming.lock().expect("incoming lock").drain() {
            task.abort();
        }
        self.closed_tx.send_replace(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use tokio::sync::Notify;

    /// How long a test waits for what the other side does.
    const DEADLINE: Duration = Duration::from_secs(5);

    /// Echoes `echo`, and never answers `wait`.
    #[derive(Default)]
    struct Echo {
        /// A `wait` request started.
        waiting: Arc<Notify>,
        /// A `wait` request was dropped.
        stopped: Arc<Notify>,
    }

    /// Notifies when dropped.
    struct OnDrop(Arc<Notify>);

    impl Drop for OnDrop {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }

    impl Handler for Echo {
        fn request(
            &self,
            method: String,
            params: Value,
        ) -> BoxFuture<'static, Result<Value, RpcError>> {
            let (waiting, stopped) = (self.waiting.clone(), self.stopped.clone());
            Box::pin(async move {
                match method.as_str() {
                    "echo" => Ok(params),
                    "wait" => {
                        let _stopped = OnDrop(stopped);
                        waiting.notify_one();
                        std::future::pending().await
                    }
                    _ => Err(RpcError::method_not_found(&method)),
                }
            })
        }
    }

    /// Two peers joined by in-memory pipes.
    fn pair() -> (
        (Peer, mpsc::Receiver<Notification>),
        (Peer, mpsc::Receiver<Notification>),
    ) {
        pair_with(Arc::default())
    }

    /// [`pair`], with `handler` answering on the second one.
    fn pair_with(
        handler: Arc<Echo>,
    ) -> (
        (Peer, mpsc::Receiver<Notification>),
        (Peer, mpsc::Receiver<Notification>),
    ) {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (a_read, a_write) = tokio::io::split(a);
        let (b_read, b_write) = tokio::io::split(b);
        let (a_tx, a_rx) = mpsc::channel(16);
        let (b_tx, b_rx) = mpsc::channel(16);
        let (a, _) = Peer::spawn(a_read, a_write, Arc::new(Echo::default()), a_tx);
        let (b, _) = Peer::spawn(b_read, b_write, handler, b_tx);
        ((a, a_rx), (b, b_rx))
    }

    #[tokio::test]
    async fn requests_go_both_ways() {
        let ((a, _), (b, _)) = pair();
        assert_eq!(a.request("echo", json!([1])).await, Ok(json!([1])));
        assert_eq!(b.request("echo", json!("x")).await, Ok(json!("x")));
        assert_eq!(
            a.request("nope", Value::Null).await,
            Err(CallError::Failed(RpcError::method_not_found("nope")))
        );
    }

    #[tokio::test]
    async fn notifications_arrive_in_order() {
        let ((a, _), (_b, mut b_rx)) = pair();
        for index in 0..5 {
            a.notify("tick", json!(index)).unwrap();
        }
        for index in 0..5 {
            assert_eq!(
                b_rx.recv().await.unwrap(),
                Notification {
                    method: "tick".into(),
                    params: json!(index)
                }
            );
        }
    }

    #[tokio::test]
    async fn a_dropped_request_is_cancelled_on_the_other_side() {
        let handler = Arc::new(Echo::default());
        let ((a, _), (b, _)) = pair_with(handler.clone());
        let mut request = Box::pin(a.request("wait", json!({})));
        tokio::select! {
            answer = &mut request => panic!("answered {answer:?}"),
            waiting = tokio::time::timeout(DEADLINE, handler.waiting.notified()) => {
                waiting.expect("the request reached the other side");
            }
        }
        assert_eq!(a.shared.pending.lock().unwrap().len(), 1);
        assert_eq!(b.shared.incoming.lock().unwrap().len(), 1);
        drop(request);
        assert!(a.shared.pending.lock().unwrap().is_empty());
        // The other side forgets it and stops its work once the cancel arrives.
        tokio::time::timeout(DEADLINE, handler.stopped.notified())
            .await
            .expect("the cancel reached the other side");
        assert!(b.shared.incoming.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn closing_ends_pending_requests() {
        let handler = Arc::new(Echo::default());
        let ((a, _), (b, _)) = pair_with(handler.clone());
        let request = tokio::spawn({
            let a = a.clone();
            async move { a.request("wait", Value::Null).await }
        });
        tokio::time::timeout(DEADLINE, handler.waiting.notified())
            .await
            .expect("the request reached the other side");
        b.close_input();
        // `b` stops writing, so `a` reads end of input.
        tokio::time::timeout(DEADLINE, a.closed())
            .await
            .expect("the end of input reached this side");
        let outcome = tokio::time::timeout(DEADLINE, request)
            .await
            .expect("the pending request ends")
            .unwrap();
        assert_eq!(outcome, Err(CallError::Closed));
        assert_eq!(a.request("echo", Value::Null).await, Err(CallError::Closed));
        assert!(a.is_closed());
    }
}
