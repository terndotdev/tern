use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::Value;
use tern_server_bridge::codec::{Id, Message, RpcError, WireFormat};
use tern_server_process::Tree;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::methods::Request;

const MAX_FRAME: usize = 8 * 1024 * 1024;
const QUEUE_SIZE: usize = 128;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not start Codex app-server: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("Codex app-server no longer accepts requests")]
    Closed,
    #[error("Codex app-server did not answer {0} before the deadline")]
    Timeout(String),
    #[error("Codex app-server queue is full")]
    Busy,
    #[error("Codex app-server returned RPC error code {}", .0.code)]
    Rpc(RpcError),
    #[error("could not encode Codex request parameters")]
    Encode,
    #[error("invalid result for Codex method {0}")]
    Decode(&'static str),
    #[error("Codex app-server frame exceeds the size limit")]
    FrameTooLarge,
    #[error("Codex app-server did not finish closing a thread")]
    ThreadCloseTimeout,
    #[error("Codex app-server returned a different native thread")]
    ThreadMismatch,
    #[error("Codex app-server transport closed: {0}")]
    Transport(#[source] std::io::Error),
}

#[derive(Debug)]
pub enum Event {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Id,
        method: String,
        params: Value,
    },
}

pub type Incoming = mpsc::Receiver<Event>;
type Reply = oneshot::Sender<Result<Value, RpcError>>;

#[derive(Default)]
struct Pending {
    closed: bool,
    next_id: i64,
    replies: HashMap<Id, Reply>,
}

#[derive(Default)]
struct State(Mutex<Pending>);

impl State {
    fn lock(&self) -> Result<MutexGuard<'_, Pending>, Error> {
        match self.0.lock() {
            Ok(pending) => Ok(pending),
            Err(poisoned) => {
                drop(poisoned);
                tracing::warn!(
                    "Codex app-server request state is poisoned; closing pending requests"
                );
                self.close();
                Err(Error::Closed)
            }
        }
    }

    fn close(&self) {
        // A poisoned queue is only accessed here to reject and discard requests.
        let mut pending = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending.closed = true;
        pending.replies.clear();
    }
}

struct RemovePending {
    state: Arc<State>,
    id: Id,
}

impl Drop for RemovePending {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.state.lock() {
            pending.replies.remove(&self.id);
        }
    }
}

struct QueuedRequest {
    remove: RemovePending,
    reply: oneshot::Receiver<Result<Value, RpcError>>,
    deadline: Instant,
}

impl QueuedRequest {
    async fn receive(self) -> Result<Value, Error> {
        let Self {
            remove: _remove,
            reply,
            ..
        } = self;
        reply.await.map_err(|_| Error::Closed)?.map_err(Error::Rpc)
    }
}

pub struct Client {
    state: Arc<State>,
    pid: Option<u32>,
    tree: Tree,
    outgoing: mpsc::Sender<String>,
    shutdown: Mutex<Option<oneshot::Sender<()>>>,
}

impl Client {
    /// The caller provides the executable and its instance-specific environment.
    pub fn spawn(command: Command) -> Result<(Self, Incoming), Error> {
        Self::spawn_with_guard(command, None)
    }

    /// Keep the installation leased until the subprocess has stopped.
    pub(crate) fn spawn_with_guard(
        mut command: Command,
        guard: Option<Box<dyn Send>>,
    ) -> Result<(Self, Incoming), Error> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = tern_server_process::spawn(&mut command).map_err(Error::Spawn)?;
        let (pid, tree) = (child.id(), child.tree());
        let (Some(stdout), Some(stdin), Some(mut stderr)) =
            (child.stdout.take(), child.stdin.take(), child.stderr.take())
        else {
            return Err(Error::Spawn(std::io::Error::other(
                "Codex started without all three standard I/O pipes",
            )));
        };

        let (outgoing, writes) = mpsc::channel(QUEUE_SIZE);
        let (events, incoming) = mpsc::channel(QUEUE_SIZE);
        let (shutdown, stop) = oneshot::channel();
        let state = Arc::<State>::default();
        let task_state = state.clone();
        tokio::spawn(async move {
            let stderr =
                tokio::spawn(
                    async move { tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await },
                );
            // Read stdout through EOF so the last events from an exiting child
            // reach the consumer. A dropped client cancels a blocked writer or reader.
            let result = tokio::select! {
                result = read(stdout, &task_state, events) => result,
                result = write(stdin, writes) => result,
                _ = stop => Ok(()),
            };
            task_state.close();
            if let Err(error) = result {
                tracing::debug!(%error, "Codex app-server stopped");
            }
            let _ = child.kill().await;
            drop(guard);
            stderr.abort();
        });
        Ok((
            Self {
                state,
                pid,
                tree,
                outgoing,
                shutdown: Mutex::new(Some(shutdown)),
            },
            incoming,
        ))
    }

    /// The app-server's process id, while it was known at spawn.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// The app-server and what it started.
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    pub async fn call<R: Request>(&self, request: R) -> Result<R::Result, Error> {
        let (deadline, reply) = self.begin_call(request).await?;
        tokio::time::timeout_at(deadline, reply)
            .await
            .map_err(|_| Error::Timeout(R::METHOD.to_owned()))?
    }

    /// Enqueue a typed request and return its deadline separately from the
    /// reply future, which owns the response handler.
    pub(crate) async fn begin_call<R: Request>(
        &self,
        request: R,
    ) -> Result<
        (
            Instant,
            impl Future<Output = Result<R::Result, Error>> + use<R>,
        ),
        Error,
    > {
        let params = serde_json::to_value(request.params()).map_err(|_| Error::Encode)?;
        let queued = self.begin_request(R::METHOD, params).await?;
        Ok((queued.deadline, async move {
            let result = queued.receive().await?;
            serde_json::from_value(result).map_err(|_| Error::Decode(R::METHOD))
        }))
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value, Error> {
        let queued = self.begin_request(method, params).await?;
        tokio::time::timeout_at(queued.deadline, queued.receive())
            .await
            .map_err(|_| Error::Timeout(method.to_owned()))?
    }

    async fn begin_request(&self, method: &str, params: Value) -> Result<QueuedRequest, Error> {
        let (id, reply) = {
            let mut pending = self.state.lock()?;
            if pending.closed {
                return Err(Error::Closed);
            }
            if pending.replies.len() >= QUEUE_SIZE {
                return Err(Error::Busy);
            }
            pending.next_id += 1;
            let id = Id::Number(pending.next_id);
            let (send, receive) = oneshot::channel();
            pending.replies.insert(id.clone(), send);
            (id, receive)
        };
        let remove = RemovePending {
            state: self.state.clone(),
            id: id.clone(),
        };
        let message = Message::Request {
            id,
            method: method.to_owned(),
            params,
        };
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        tokio::time::timeout_at(deadline, self.send(message))
            .await
            .map_err(|_| Error::Timeout(method.to_owned()))??;
        Ok(QueuedRequest {
            remove,
            reply,
            deadline,
        })
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<(), Error> {
        self.send(Message::Notification {
            method: method.to_owned(),
            params,
        })
        .await
    }

    pub async fn respond(&self, id: Id, outcome: Result<Value, RpcError>) -> Result<(), Error> {
        self.send(Message::Response { id, outcome }).await
    }

    async fn send(&self, message: Message) -> Result<(), Error> {
        let frame = message.encode_as(WireFormat::Codex);
        if frame.len() > MAX_FRAME {
            return Err(Error::FrameTooLarge);
        }
        tokio::time::timeout(REQUEST_TIMEOUT, self.outgoing.send(frame))
            .await
            .map_err(|_| Error::Timeout("write".to_owned()))?
            .map_err(|_| Error::Closed)
    }

    pub(crate) fn stop(&self) {
        self.state.close();
        let shutdown = self
            .shutdown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(shutdown) = shutdown {
            let _ = shutdown.send(());
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn write(
    mut output: impl AsyncWrite + Unpin,
    mut writes: mpsc::Receiver<String>,
) -> Result<(), Error> {
    while let Some(frame) = writes.recv().await {
        output
            .write_all(frame.as_bytes())
            .await
            .map_err(Error::Transport)?;
    }
    Ok(())
}

async fn read(
    input: impl AsyncRead + Unpin,
    state: &State,
    events: mpsc::Sender<Event>,
) -> Result<(), Error> {
    let mut input = BufReader::new(input);
    let mut frame = Vec::new();
    loop {
        frame.clear();
        let bytes = (&mut input)
            .take((MAX_FRAME + 1) as u64)
            .read_until(b'\n', &mut frame)
            .await
            .map_err(Error::Transport)?;
        if bytes == 0 {
            return Ok(());
        }
        if bytes > MAX_FRAME {
            return Err(Error::FrameTooLarge);
        }
        let message = std::str::from_utf8(&frame)
            .ok()
            .and_then(|line| Message::decode_as(line, WireFormat::Codex).ok());
        let event = match message {
            Some(Message::Response { id, outcome }) => {
                if let Some(reply) = state.lock()?.replies.remove(&id) {
                    let _ = reply.send(outcome);
                }
                continue;
            }
            Some(Message::Request { id, method, params }) => Event::Request { id, method, params },
            Some(Message::Notification { method, params }) => {
                Event::Notification { method, params }
            }
            None => {
                tracing::warn!("ignored a malformed Codex app-server frame");
                continue;
            }
        };
        if events.send(event).await.is_err() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poisoned_queue_disconnects_pending_requests() {
        let state = State::default();
        let (reply, mut waiter) = oneshot::channel();
        state.lock().unwrap().replies.insert(Id::Number(1), reply);
        let queue = &state.0;
        let result = std::panic::catch_unwind(|| {
            let _guard = queue.lock().unwrap();
            panic!("poison the test queue");
        });
        assert!(result.is_err());

        assert!(matches!(state.lock(), Err(Error::Closed)));
        assert_eq!(waiter.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    }
}
