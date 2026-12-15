//! One ACP connection: JSON-RPC 2.0 over the agent's stdio, one message per line, as
//! `effect-acp`'s patched protocol (`packages/effect-acp/src/protocol.ts`) runs it.
//!
//! - Notifications are handled one at a time, in the order they arrive, and the next line is
//!   read only once the handler finished, so a request the agent sends after a notification
//!   finds that notification applied.
//! - A request from the agent runs in its own task; its answer is written, and
//!   [`Handler::responded`] then hears whether the write reached the agent's input.
//! - Requests to the agent are numbered from [`REQUEST_ID_START`]; a request whose caller stops
//!   waiting is forgotten without telling the agent, as upstream drops Effect's interrupts.
//! - When the agent's output ends, or a write to its input fails, every request waiting for an
//!   answer fails with the connection's [`AcpError`], the requests the agent asked that are still
//!   being answered are stopped, and [`Handler::terminated`] hears it once.
//! - A [`LineFilter`] (`transformStdout`, as Antigravity's splits it into lines) sees each line
//!   of the agent's output first: it drops a line, or ends the connection with its own error.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use futures_util::future::BoxFuture;
use serde_json::Value;
use tern_server_bridge::codec::{Id, Message, RpcError};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

use super::error::AcpError;

/// The first id of tern's requests (`RPC_REQUEST_ID_START`): within a signed 32-bit integer for
/// agents that read ids as one, and far above the ids extension requests count from.
pub const REQUEST_ID_START: i64 = 1 << 30;

/// What the agent asks and tells.
pub trait Handler: Send + Sync + 'static {
    /// A notification, handled before the next line is read.
    fn notification(&self, method: String, params: Value) -> BoxFuture<'static, ()>;

    /// A request, answered with what the future returns. `request_id` is the request's identity
    /// as [`request_identity`] writes it.
    fn request(
        &self,
        request_id: String,
        method: String,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, RpcError>>;

    /// The answer to `request_id` was written (`Ok`) or could not be (`Err`).
    fn responded(&self, request_id: String, written: Result<(), AcpError>) {
        let _ = (request_id, written);
    }

    /// The connection ended, with why.
    fn terminated(&self, error: AcpError) -> BoxFuture<'static, ()>;
}

/// A request id as upstream keys its tables by it (`acpRequestIdentity`).
pub fn request_identity(id: &Id) -> String {
    match id {
        Id::Number(number) => format!("$tern:jsonrpc:number:{number}"),
        Id::String(text) => format!("$tern:jsonrpc:string:{text}"),
    }
}

type Waiter = oneshot::Sender<Result<Value, AcpError>>;

/// What a [`LineFilter`] makes of one line.
pub type LineCheck = Arc<dyn Fn(&[u8]) -> Result<bool, AcpError> + Send + Sync>;

/// `transformStdout` for a transform that works line by line.
#[derive(Clone)]
pub struct LineFilter {
    /// The most bytes a line may hold, its newline included; a longer one ends the connection
    /// with `too_long` as soon as it passes the bound.
    pub max_line_bytes: usize,
    pub too_long: AcpError,
    /// A whole line, with its newline when it had one: kept (`Ok(true)`), dropped
    /// (`Ok(false)`), or the end of the connection with the error.
    pub line: LineCheck,
}

impl std::fmt::Debug for LineFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LineFilter")
            .field("max_line_bytes", &self.max_line_bytes)
            .finish_non_exhaustive()
    }
}

/// One line to write, with who waits for it to be written.
struct Line {
    text: String,
    written: Option<oneshot::Sender<Result<(), AcpError>>>,
}

struct Shared {
    out: mpsc::UnboundedSender<Line>,
    handler: Arc<dyn Handler>,
    pending: Mutex<HashMap<i64, (String, Waiter)>>,
    next_id: AtomicI64,
    terminated: Mutex<Option<AcpError>>,
    closed: AtomicBool,
    closed_tx: watch::Sender<bool>,
}

impl Shared {
    fn termination(&self) -> Option<AcpError> {
        self.terminated
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Ends the connection with `error`, once: what waits for an answer fails with it, and the
    /// handler hears it. Whether this call ended it.
    fn terminate(&self, error: AcpError) -> bool {
        {
            let mut terminated = self
                .terminated
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if terminated.is_some() {
                return false;
            }
            *terminated = Some(error.clone());
        }
        let waiting: Vec<_> = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .collect();
        for (_, (_, waiter)) in waiting {
            let _ = waiter.send(Err(error.clone()));
        }
        true
    }

    fn send(&self, message: &Message) -> Result<oneshot::Receiver<Result<(), AcpError>>, AcpError> {
        if let Some(error) = self.termination() {
            return Err(error);
        }
        let (written, receiver) = oneshot::channel();
        self.out
            .send(Line {
                text: message.encode(),
                written: Some(written),
            })
            .map_err(|_| {
                AcpError::transport("The ACP output queue was closed before accepting a message")
            })?;
        Ok(receiver)
    }
}

/// A handle on the connection. Clones share it.
#[derive(Clone)]
pub struct Connection {
    shared: Arc<Shared>,
}

impl Connection {
    /// Starts reading `reader` and writing `writer`.
    pub fn spawn<R, W>(reader: R, writer: W, handler: Arc<dyn Handler>) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::spawn_filtered(reader, writer, handler, None)
    }

    /// [`Connection::spawn`], with the agent's output lines through `filter` first.
    pub fn spawn_filtered<R, W>(
        reader: R,
        writer: W,
        handler: Arc<dyn Handler>,
        filter: Option<LineFilter>,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out, lines) = mpsc::unbounded_channel();
        let (closed_tx, _) = watch::channel(false);
        let shared = Arc::new(Shared {
            out,
            handler: handler.clone(),
            pending: Mutex::default(),
            next_id: AtomicI64::new(REQUEST_ID_START),
            terminated: Mutex::default(),
            closed: AtomicBool::new(false),
            closed_tx,
        });
        tokio::spawn(write(writer, lines, Arc::downgrade(&shared)));
        tokio::spawn(read(reader, shared.clone(), filter));
        Self { shared }
    }

    /// Sends a request and waits for its answer. `queued` hears when the request was written.
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        queued: Option<oneshot::Sender<()>>,
    ) -> Result<Value, AcpError> {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, answer) = oneshot::channel();
        self.lock_pending().insert(id, (method.to_owned(), sender));
        let forget = Forget {
            shared: &self.shared,
            id,
        };
        let written = match self.shared.send(&Message::Request {
            id: Id::Number(id),
            method: method.to_owned(),
            params,
        }) {
            Ok(written) => written,
            Err(error) => {
                drop(forget);
                return Err(error);
            }
        };
        tokio::spawn(async move {
            // A failed write already ended the connection, which fails this request.
            if let Ok(Ok(())) = written.await
                && let Some(queued) = queued
            {
                let _ = queued.send(());
            }
        });
        let outcome = answer.await;
        std::mem::forget(forget);
        match outcome {
            Ok(outcome) => outcome,
            Err(_) => Err(self
                .shared
                .termination()
                .unwrap_or_else(|| AcpError::transport("The ACP connection closed"))),
        }
    }

    /// Sends a notification once what is queued before it is written.
    pub fn notify(&self, method: &str, params: Value) -> Result<(), AcpError> {
        self.shared
            .send(&Message::Notification {
                method: method.to_owned(),
                params,
            })
            .map(drop)
    }

    /// Why the connection ended, once it did.
    pub fn termination(&self) -> Option<AcpError> {
        self.shared.termination()
    }

    /// Resolves once the connection ended: the agent's output ended or its input closed.
    pub async fn closed(&self) {
        let mut closed = self.shared.closed_tx.subscribe();
        let _ = closed.wait_for(|closed| *closed).await;
    }

    fn lock_pending(&self) -> std::sync::MutexGuard<'_, HashMap<i64, (String, Waiter)>> {
        self.shared
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Forgets a request whose caller stopped waiting.
struct Forget<'a> {
    shared: &'a Shared,
    id: i64,
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.shared
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}

async fn write<W: AsyncWrite + Unpin>(
    mut writer: W,
    mut lines: mpsc::UnboundedReceiver<Line>,
    shared: Weak<Shared>,
) {
    while let Some(line) = lines.recv().await {
        let outcome = match writer.write_all(line.text.as_bytes()).await {
            Ok(()) => writer.flush().await,
            Err(error) => Err(error),
        };
        let outcome = outcome.map_err(|error| {
            AcpError::transport(format!("Failed to write to the ACP agent: {error}"))
        });
        let failure = outcome.as_ref().err().cloned();
        if let Some(written) = line.written {
            let _ = written.send(outcome);
        }
        if let Some(error) = failure {
            // An agent whose input closed cannot hear the requests that wait on it.
            if let Some(shared) = shared.upgrade()
                && shared.terminate(error.clone())
            {
                shared.closed.store(true, Ordering::Release);
                shared.closed_tx.send_replace(true);
                shared.handler.terminated(error).await;
            }
            // Everything queued after a failed write fails the same way.
            while let Some(line) = lines.recv().await {
                if let Some(written) = line.written {
                    let _ = written.send(Err(AcpError::transport(
                        "The ACP agent's input closed before the message was written",
                    )));
                }
            }
            return;
        }
    }
}

/// Reads one line as `read_until(b'\n')` does, up to `max` bytes: `Ok(None)` once it would
/// pass them.
async fn read_bounded_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    line: &mut Vec<u8>,
    max: usize,
) -> std::io::Result<Option<usize>> {
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(Some(line.len()));
        }
        let (used, done) = match available.iter().position(|byte| *byte == b'\n') {
            Some(newline) => (newline + 1, true),
            None => (available.len(), false),
        };
        if line.len() + used > max {
            return Ok(None);
        }
        line.extend_from_slice(&available[..used]);
        reader.consume(used);
        if done {
            return Ok(Some(line.len()));
        }
    }
}

async fn read<R: AsyncRead + Unpin>(reader: R, shared: Arc<Shared>, filter: Option<LineFilter>) {
    let handler = shared.handler.clone();
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    // The answers being worked out, stopped when the connection ends.
    let mut answering = JoinSet::new();
    let mut error = AcpError::process_exited();
    loop {
        while answering.try_join_next().is_some() {}
        line.clear();
        let read = match &filter {
            Some(filter) => read_bounded_line(&mut reader, &mut line, filter.max_line_bytes).await,
            None => reader.read_until(b'\n', &mut line).await.map(Some),
        };
        match read {
            Ok(Some(0)) | Err(_) => break,
            Ok(Some(_)) => {}
            Ok(None) => {
                error = filter
                    .as_ref()
                    .map_or(error, |filter| filter.too_long.clone());
                break;
            }
        }
        if let Some(filter) = &filter {
            match (filter.line)(&line) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(failure) => {
                    error = failure;
                    break;
                }
            }
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\n', '\r']);
        if text.trim().is_empty() {
            continue;
        }
        let message = match Message::decode(text) {
            Ok(message) => message,
            Err(error) => {
                tracing::debug!(%error, "an ACP agent wrote a line that is not JSON-RPC");
                continue;
            }
        };
        match message {
            Message::Response { id, outcome } => {
                let Id::Number(id) = id else { continue };
                let waiter = shared
                    .pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&id);
                if let Some((method, waiter)) = waiter {
                    let _ = waiter.send(outcome.map_err(|error| AcpError::request(error, &method)));
                }
            }
            Message::Notification { method, params } => {
                handler.notification(method, params).await;
            }
            Message::Request { id, method, params } => {
                let answer = handler.request(request_identity(&id), method, params);
                let shared = shared.clone();
                let handler = handler.clone();
                answering.spawn(async move {
                    let outcome = answer.await;
                    let identity = request_identity(&id);
                    let written = match shared.send(&Message::Response { id, outcome }) {
                        Ok(written) => written
                            .await
                            .unwrap_or_else(|_| Err(AcpError::transport("The ACP output closed"))),
                        Err(error) => Err(error),
                    };
                    handler.responded(identity, written);
                });
            }
        }
    }
    answering.abort_all();
    let first = shared.terminate(error.clone());
    shared.closed.store(true, Ordering::Release);
    shared.closed_tx.send_replace(true);
    if first {
        handler.terminated(error).await;
    }
}
