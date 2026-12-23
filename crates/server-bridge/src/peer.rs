//! One JSON-RPC connection with requests in both directions.
//!
//! Rust's requests get numeric ids. Dropping a request's future before its
//! answer cancels it: the peer forgets the id and sends `$/cancelRequest`. A
//! request from the other side runs in its own task until it is answered or
//! cancelled the same way.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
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
static NEXT_PEER_ID: AtomicU64 = AtomicU64::new(1);

struct Shared {
    peer_id: u64,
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
    fn with_state<T, R>(
        &self,
        state: &Mutex<T>,
        operation: impl FnOnce(&mut T) -> R,
    ) -> Result<R, CallError> {
        match state.lock() {
            Ok(mut state) => return Ok(operation(&mut state)),
            Err(poisoned) => drop(poisoned),
        }
        tracing::warn!("the bridge peer state is poisoned; closing the connection");
        self.close();
        Err(CallError::Closed)
    }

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
    /// ends when reading ends or writing fails.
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
        let peer_id = NEXT_PEER_ID.fetch_add(1, Ordering::Relaxed);
        let shared = Arc::new(Shared {
            peer_id,
            out,
            pending: Mutex::default(),
            incoming: Mutex::default(),
            next_id: AtomicI64::new(1),
            closed: AtomicBool::new(false),
            closed_tx,
        });
        let writing = tokio::spawn(async move {
            let result = write(writer, lines).await;
            if let Err(error) = &result {
                tracing::warn!(peer_id, kind = ?error.kind(), os_code = error.raw_os_error(),
                    "could not write to the bridge peer");
            }
            result
        });
        let reading = tokio::spawn({
            let shared = shared.clone();
            async move {
                let reading = read(reader, &shared, handler, notifications);
                tokio::pin!(reading);
                tokio::select! {
                    biased;
                    () = &mut reading => {}
                    result = writing => match result {
                        // An intentional half-close still lets the peer read replies.
                        Ok(Ok(())) => reading.await,
                        Ok(Err(_)) => {}
                        Err(error) => tracing::warn!(
                            peer_id,
                            panicked = error.is_panic(),
                            "the bridge writer task failed"
                        ),
                    }
                }
                shared.close();
            }
        });
        (Self { shared }, reading)
    }

    /// Sends a request and waits for its answer. Dropping the future cancels
    /// the request.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, CallError> {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let closed = |error| {
            tracing::info!(
                peer_id = self.shared.peer_id,
                request_id = id,
                "bridge request closed"
            );
            error
        };
        let (sender, answer) = oneshot::channel();
        self.shared
            .with_state(&self.shared.pending, |pending| pending.insert(id, sender))?;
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
            let _ = self
                .shared
                .with_state(&self.shared.pending, |pending| pending.remove(&id));
            return Err(closed(error));
        }
        let outcome = answer.await;
        guard.armed = false;
        match outcome {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(CallError::Failed(error)),
            Err(_) => Err(closed(CallError::Closed)),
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
            .with_state(&self.shared.pending, |pending| pending.remove(&self.id));
        if matches!(waiting, Ok(Some(_))) {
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
) -> std::io::Result<()> {
    while let Some(Some(line)) = lines.recv().await {
        writer.write_all(line.as_bytes()).await?;
        writer.flush().await?;
    }
    writer.shutdown().await
}

async fn read<R: AsyncRead + Unpin>(
    reader: R,
    shared: &Arc<Shared>,
    handler: Arc<dyn Handler>,
    notifications: mpsc::Sender<Notification>,
) {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) => break,
            Err(error) => {
                tracing::warn!(peer_id = shared.peer_id, kind = ?error.kind(),
                    os_code = error.raw_os_error(), "could not read from the bridge peer");
                break;
            }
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
        let Ok(message) = Message::decode(text) else {
            tracing::warn!(peer_id = shared.peer_id, "invalid bridge JSON-RPC frame");
            continue;
        };
        match message {
            Message::Response { id, outcome } => {
                let Id::Number(id) = id else { continue };
                let Ok(waiter) = shared.with_state(&shared.pending, |pending| pending.remove(&id))
                else {
                    break;
                };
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
                let Ok(task) = shared.with_state(&shared.incoming, |incoming| incoming.remove(&id))
                else {
                    break;
                };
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
                let answering = handler.request(method, params);
                let task_shared = shared.clone();
                let task_id = id.clone();
                let registered = shared.with_state(&shared.incoming, |incoming| {
                    if shared.closed.load(Ordering::Acquire) {
                        return false;
                    }
                    let task = tokio::spawn(async move {
                        let outcome = answering.await;
                        // Leaving the map first means a late cancel finds nothing
                        // and sends no second answer.
                        let mine = task_shared.with_state(&task_shared.incoming, |incoming| {
                            incoming.remove(&task_id)
                        });
                        if matches!(mine, Ok(Some(_))) {
                            task_shared.answer(task_id, outcome);
                        }
                    });
                    incoming.insert(id, task.abort_handle());
                    true
                });
                if !matches!(registered, Ok(true)) {
                    break;
                }
            }
        }
    }
}

impl Shared {
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        // Discard even poisoned state. Dropping waiters ends requests with `Closed`.
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        for (_, task) in self
            .incoming
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
        {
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

    #[tokio::test]
    async fn write_fault_is_logged_whether_it_or_eof_closes_the_peer() {
        use tracing::{Event, Metadata, Subscriber, field, span};

        struct Capture(Arc<Mutex<Vec<String>>>, Arc<Notify>);
        impl Subscriber for Capture {
            fn enabled(&self, _: &Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
                span::Id::from_u64(1)
            }
            fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
            fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
            fn enter(&self, _: &span::Id) {}
            fn exit(&self, _: &span::Id) {}
            fn event(&self, event: &Event<'_>) {
                struct Fields(String);
                impl field::Visit for Fields {
                    fn record_debug(&mut self, field: &field::Field, value: &dyn std::fmt::Debug) {
                        self.0.push_str(&format!("{}={value:?} ", field.name()));
                    }
                }
                let mut fields = Fields(String::new());
                event.record(&mut fields);
                self.0.lock().unwrap().push(fields.0);
                if *event.metadata().level() == tracing::Level::WARN {
                    self.1.notify_one();
                }
            }
        }

        let logs = Arc::new(Mutex::new(Vec::new()));
        let warned = Arc::new(Notify::new());
        let _capture = tracing::subscriber::set_default(Capture(logs.clone(), warned.clone()));
        // With a single subscriber, a test on another thread, which has none, could turn an event
        // off for every thread by reaching it first.
        let _second = tracing::Dispatch::new(Capture(Arc::default(), Arc::default()));
        for concurrent_eof in [false, true] {
            logs.lock().unwrap().clear();
            let (reader, input) = tokio::io::duplex(1);
            let (writer, output) = tokio::io::duplex(1);
            let input = (!concurrent_eof).then_some(input);
            let (notifications, _) = mpsc::channel(1);
            let (peer, reading) = Peer::spawn(reader, writer, Arc::new(NoRequests), notifications);
            tokio::time::timeout(DEADLINE, async {
                let mut call =
                    std::pin::pin!(peer.request("private method", json!("private payload")));
                let mut context = std::task::Context::from_waker(std::task::Waker::noop());
                assert!(call.as_mut().poll(&mut context).is_pending());
                // Both sides are ready before either task runs on this thread.
                drop(output);
                reading.await.unwrap();
                assert_eq!(call.await, Err(CallError::Closed));
                assert!(peer.is_closed());
                assert_eq!(peer.notify("tick", Value::Null), Err(CallError::Closed));
                drop(input);
                warned.notified().await;
            })
            .await
            .unwrap();
            let logs = logs.lock().unwrap();
            assert_eq!(logs.len(), 2);
            let peer = format!("peer_id={} ", peer.shared.peer_id);
            assert!(
                logs.iter()
                    .all(|line| line.contains(&peer) && !line.contains("private"))
            );
            assert!(logs.iter().any(|line| line.contains("request_id=1 ")));
            assert!(logs.iter().any(|line| line.contains("kind=BrokenPipe ")));
        }
    }

    #[tokio::test]
    async fn poisoned_pending_state_closes_the_peer() {
        let ((peer, _), (_remote, _)) = pair();
        let pending = &peer.shared.pending;
        let panicked = std::panic::catch_unwind(|| {
            let _guard = pending.lock().unwrap();
            panic!("poison the test peer");
        });
        assert!(panicked.is_err());

        assert_eq!(
            peer.request("echo", Value::Null).await,
            Err(CallError::Closed)
        );
        assert!(peer.is_closed());
    }

    #[tokio::test]
    async fn malformed_frame_does_not_hide_a_valid_reply() {
        let (stream, remote) = tokio::io::duplex(256);
        let (reader, writer) = tokio::io::split(stream);
        let (remote_reader, mut remote_writer) = tokio::io::split(remote);
        let (notifications, _received) = mpsc::channel(1);
        let (peer, _) = Peer::spawn(reader, writer, Arc::new(NoRequests), notifications);

        tokio::time::timeout(DEADLINE, async {
            let scripted = async {
                let mut lines = BufReader::new(remote_reader).lines();
                let request = lines.next_line().await.unwrap().unwrap();
                assert_eq!(
                    request,
                    r#"{"jsonrpc":"2.0","id":1,"method":"echo","params":null}"#
                );
                peer.close_input();
                assert_eq!(lines.next_line().await.unwrap(), None);
                remote_writer
                    .write_all(b"not JSON\n{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":null}\n")
                    .await
                    .unwrap();
            };
            let (result, ()) = tokio::join!(peer.request("echo", Value::Null), scripted);
            assert_eq!(result, Ok(Value::Null));
        })
        .await
        .expect("the valid reply reaches the requester");
    }
}
