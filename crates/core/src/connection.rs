//! One WebSocket to the server, carrying any number of RPC calls and streams.

use std::collections::{HashMap, VecDeque};
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tern_protocol::ORCHESTRATION_PROTOCOL_VERSION;
use tern_protocol::rpc::{Cause, ClientMessage, Exit, RequestId, ServerMessage, decode_frame};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

use crate::transport::{self, ReachError};

// The same cadence as upstream's client: ping every 5 seconds, and give up on
// a server that has sent nothing for 15.
const PING_INTERVAL: Duration = Duration::from_secs(5);
const PING_TIMEOUT: Duration = Duration::from_secs(15);

/// Why a request ended that did not go on after [`Connection::finish`].
const LET_GO: &str = "tern no longer follows the server";

/// Whether the server still answers, as upstream's `RpcClient` pinger tells:
/// any frame shows it is alive, and it is silent only when a ping went
/// unanswered past the timeout. A tick that comes late, as when the Mac
/// sleeps or App Nap holds the app's timers, pings before it can call the
/// server silent, so tern's own pause is not taken for the server's.
#[derive(Debug)]
struct Heartbeat {
    last_heard: Instant,
    awaiting: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Beat {
    Ping,
    Silent,
}

impl Heartbeat {
    fn new(now: Instant) -> Self {
        Self {
            last_heard: now,
            awaiting: false,
        }
    }

    fn heard(&mut self, now: Instant) {
        self.last_heard = now;
        self.awaiting = false;
    }

    fn tick(&mut self, now: Instant) -> Beat {
        if self.awaiting && now.duration_since(self.last_heard) > PING_TIMEOUT {
            return Beat::Silent;
        }
        self.awaiting = true;
        Beat::Ping
    }
}

/// Where a server listens and how to authenticate to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// The server's WebSocket origin, such as `wss://server.example`, or
    /// `ws://127.0.0.1:3773` for one on this computer.
    pub origin: String,
    pub bearer_token: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("the bearer token is not a valid header value")]
    InvalidToken,
    /// The server answered the upgrade with an HTTP error: 401 for a bad token,
    /// 426 for an orchestration protocol it does not speak.
    #[error("the server refused the connection with HTTP {status}: {body}")]
    Refused { status: u16, body: String },
    /// The address or the server's TLS does not let tern talk to it.
    #[error(transparent)]
    Reach(#[from] ReachError),
    #[error(transparent)]
    WebSocket(WsError),
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum RpcError {
    /// An error the RPC declares, as the server encoded it. It shows as the
    /// server's own message when it has one.
    #[error("the server rejected the request: {}", reason(.0))]
    Failed(Value),
    /// An unexpected server failure. An unknown method or a payload the server
    /// cannot decode also ends this way.
    #[error("the server failed while handling the request: {}", reason(.0))]
    Defect(Value),
    #[error("the request was interrupted")]
    Interrupted,
    #[error("the connection closed: {0}")]
    Closed(String),
    #[error("the server's response did not have the expected shape: {0}")]
    Decode(String),
    #[error("the request payload could not be encoded: {0}")]
    Encode(String),
}

/// What a server error says, for people: its `message` when it has one, as
/// upstream's errors carry, or else the error as the server sent it. A launch
/// that failed during a step adds why, which its message leaves to the cause.
fn reason(error: &Value) -> String {
    let message = match error.get("message").and_then(Value::as_str) {
        Some(message) if !message.trim().is_empty() => message.to_owned(),
        _ => return error.to_string(),
    };
    match launch_failure(error) {
        Some(why) if why != message => format!("{message}: {why}"),
        _ => message,
    }
}

/// Why a launch failed: the cause of the `ThreadLaunchError` an
/// `OrchestrationV2ThreadLaunchError` wraps, as text or as an error's message.
fn launch_failure(error: &Value) -> Option<&str> {
    if error["_tag"] != "OrchestrationV2ThreadLaunchError"
        || error["cause"]["name"] != "ThreadLaunchError"
    {
        return None;
    }
    let cause = &error["cause"]["cause"];
    cause
        .as_str()
        .or_else(|| cause["message"].as_str())
        .map(str::trim)
        .filter(|why| !why.is_empty())
}

/// A handle to an open connection. Clones share the same socket, which closes
/// when the last handle and subscription are dropped.
#[derive(Debug, Clone)]
pub struct Connection {
    commands: mpsc::UnboundedSender<Command>,
    next_id: Arc<AtomicU64>,
}

impl Connection {
    /// Opens the socket and starts the task that drives it. Call from within a
    /// Tokio runtime.
    pub async fn connect(endpoint: &Endpoint) -> Result<Self, ConnectError> {
        let url = format!(
            "{}/ws?orchestrationProtocol={ORCHESTRATION_PROTOCOL_VERSION}",
            endpoint.origin.trim_end_matches('/'),
        );
        let mut request = url.into_client_request().map_err(ConnectError::WebSocket)?;
        let authorization = HeaderValue::from_str(&format!("Bearer {}", endpoint.bearer_token))
            .map_err(|_| ConnectError::InvalidToken)?;
        request.headers_mut().insert(AUTHORIZATION, authorization);

        // A shell snapshot is one message and grows with the thread count, so the
        // library's default size limits do not fit.
        let config = WebSocketConfig::default()
            .max_message_size(None)
            .max_frame_size(None);
        let socket = transport::websocket(request, Some(config)).await?;
        Ok(Self::from_socket(socket))
    }

    /// Drives an already-open socket. Call from within a Tokio runtime.
    pub fn from_socket<S>(socket: WebSocketStream<S>) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (commands, receiver) = mpsc::unbounded_channel();
        tokio::spawn(run(socket, receiver, serde_json::to_string));
        Self {
            commands,
            next_id: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Calls a method that returns one value. Dropping the call before it
    /// answers interrupts it on the server, as a newer search replaces an
    /// older one.
    pub async fn call<T: DeserializeOwned>(
        &self,
        tag: &str,
        payload: impl Serialize,
    ) -> Result<T, RpcError> {
        self.request(tag, payload, false).await
    }

    /// The same for a call that goes on to its answer after [`Self::finish`], such as one
    /// that writes what the user typed.
    pub async fn call_to_end<T: DeserializeOwned>(
        &self,
        tag: &str,
        payload: impl Serialize,
    ) -> Result<T, RpcError> {
        self.request(tag, payload, true).await
    }

    /// Ends every call and stream as if the connection closed, but those of
    /// [`Self::call_to_end`], and takes no others from now on. It counts for all clones.
    pub fn finish(&self) {
        // The task may be gone already, and all it carried with it.
        let _ = self.commands.send(Command::Finish);
    }

    async fn request<T: DeserializeOwned>(
        &self,
        tag: &str,
        payload: impl Serialize,
        to_end: bool,
    ) -> Result<T, RpcError> {
        let payload = encode(payload)?;
        let (reply, response) = oneshot::channel();
        let id = self.next_id();
        self.send(Command::Call {
            id,
            tag: tag.to_owned(),
            payload,
            reply,
            to_end,
        })?;
        let mut waiting = InterruptOnDrop {
            id,
            commands: &self.commands,
            armed: true,
        };
        let value = response.await;
        waiting.armed = false;
        decode(value.map_err(|_| closed("the connection task stopped"))??)
    }

    /// Calls a method that returns a stream. Dropping the subscription
    /// interrupts the stream on the server.
    pub fn subscribe<T: DeserializeOwned>(
        &self,
        tag: &str,
        payload: impl Serialize,
    ) -> Result<Subscription<T>, RpcError> {
        self.open_stream(tag, payload, false)
    }

    /// Calls a method that returns a stream, confirming each chunk only once
    /// every item of it has been read. A server that windows its chunks, as
    /// upstream's terminal output does, then waits for a reader that falls
    /// behind instead of piling items up in memory.
    pub fn subscribe_paced<T: DeserializeOwned>(
        &self,
        tag: &str,
        payload: impl Serialize,
    ) -> Result<Subscription<T>, RpcError> {
        self.open_stream(tag, payload, true)
    }

    fn open_stream<T: DeserializeOwned>(
        &self,
        tag: &str,
        payload: impl Serialize,
        paced: bool,
    ) -> Result<Subscription<T>, RpcError> {
        let payload = encode(payload)?;
        let (items, receiver) = mpsc::unbounded_channel();
        let id = self.next_id();
        self.send(Command::Subscribe {
            id,
            tag: tag.to_owned(),
            payload,
            items,
            paced,
        })?;
        Ok(Subscription {
            id,
            items: receiver,
            commands: self.commands.clone(),
            finished: false,
            paced,
            chunk: VecDeque::new(),
            owes_ack: false,
            item: PhantomData,
        })
    }

    fn next_id(&self) -> RequestId {
        RequestId(self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    fn send(&self, command: Command) -> Result<(), RpcError> {
        self.commands
            .send(command)
            .map_err(|_| closed("the connection task stopped"))
    }
}

/// The items of one streaming call.
#[derive(Debug)]
pub struct Subscription<T> {
    id: RequestId,
    items: mpsc::UnboundedReceiver<Result<Value, RpcError>>,
    commands: mpsc::UnboundedSender<Command>,
    finished: bool,
    /// Whether the reader confirms each chunk, as [`Connection::subscribe_paced`].
    paced: bool,
    /// The rest of a paced stream's chunk, not read yet.
    chunk: VecDeque<Value>,
    /// Whether a paced chunk was read through and is not confirmed yet.
    owes_ack: bool,
    item: PhantomData<fn() -> T>,
}

impl<T: DeserializeOwned> Subscription<T> {
    /// The next item, or `None` once the stream has ended. After an error the
    /// stream is over.
    pub async fn next(&mut self) -> Option<Result<T, RpcError>> {
        loop {
            if let Some(value) = self.chunk.pop_front() {
                return Some(decode(value));
            }
            if self.finished {
                return None;
            }
            if std::mem::take(&mut self.owes_ack) {
                // The task may be gone already, and then the stream ends below.
                let _ = self.commands.send(Command::Ack { id: self.id });
            }
            match self.items.recv().await {
                Some(Ok(Value::Array(values))) if self.paced => {
                    self.chunk = values.into();
                    self.owes_ack = true;
                }
                other => return self.take(other),
            }
        }
    }

    fn take(&mut self, item: Option<Result<Value, RpcError>>) -> Option<Result<T, RpcError>> {
        match item {
            Some(Ok(value)) => Some(decode(value)),
            Some(Err(error)) => {
                self.finished = true;
                Some(Err(error))
            }
            None => {
                self.finished = true;
                None
            }
        }
    }
}

impl<T> Drop for Subscription<T> {
    fn drop(&mut self) {
        if !self.finished {
            // The task may be gone already, and then there is nothing to cancel.
            let _ = self.commands.send(Command::Cancel { id: self.id });
        }
    }
}

/// Interrupts a call that is dropped while it waits for its answer.
struct InterruptOnDrop<'a> {
    id: RequestId,
    commands: &'a mpsc::UnboundedSender<Command>,
    armed: bool,
}

impl Drop for InterruptOnDrop<'_> {
    fn drop(&mut self) {
        if self.armed {
            // The task may be gone already, and then there is nothing to cancel.
            let _ = self.commands.send(Command::Cancel { id: self.id });
        }
    }
}

#[derive(Debug)]
enum Command {
    Call {
        id: RequestId,
        tag: String,
        payload: Value,
        reply: oneshot::Sender<Result<Value, RpcError>>,
        /// Whether it goes on after [`Command::Finish`].
        to_end: bool,
    },
    Subscribe {
        id: RequestId,
        tag: String,
        payload: Value,
        items: mpsc::UnboundedSender<Result<Value, RpcError>>,
        /// Each chunk goes to the reader whole, and the reader confirms it.
        paced: bool,
    },
    Cancel {
        id: RequestId,
    },
    /// Confirms a paced stream's chunk.
    Ack {
        id: RequestId,
    },
    /// Ends all but the calls that go on to their end, and takes no others.
    Finish,
}

enum Pending {
    Call(oneshot::Sender<Result<Value, RpcError>>),
    Stream(mpsc::UnboundedSender<Result<Value, RpcError>>),
    PacedStream(mpsc::UnboundedSender<Result<Value, RpcError>>),
    /// A call that goes on after [`Command::Finish`].
    CallToEnd(oneshot::Sender<Result<Value, RpcError>>),
}

impl Pending {
    fn goes_on(&self) -> bool {
        match self {
            Self::CallToEnd(_) => true,
            Self::Call(_) | Self::Stream(_) | Self::PacedStream(_) => false,
        }
    }

    fn fail(self, error: RpcError) {
        // A receiver that is gone no longer wants the outcome.
        match self {
            Self::Call(reply) | Self::CallToEnd(reply) => drop(reply.send(Err(error))),
            Self::Stream(items) | Self::PacedStream(items) => drop(items.send(Err(error))),
        }
    }
}

type EncodeMessage = fn(&ClientMessage) -> serde_json::Result<String>;

/// Owns the socket until it closes or every handle is dropped, then fails
/// whatever is still in flight.
async fn run<S>(
    socket: WebSocketStream<S>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    encode_message: EncodeMessage,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sink, mut stream) = socket.split();
    let mut pending = HashMap::new();
    let mut ping = tokio::time::interval(PING_INTERVAL);
    // Each ping waits a whole interval after the last, as upstream's do, so
    // the ticks missed in a pause do not fire at once and find the first
    // ping still unanswered.
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut heartbeat = Heartbeat::new(Instant::now());
    let mut finishing = false;

    let reason = loop {
        let outgoing = tokio::select! {
            // Frames that came while tern was busy are read before a tick
            // can count them as missing.
            biased;
            command = commands.recv() => match command {
                Some(Command::Finish) => {
                    finishing = true;
                    finish(&mut pending)
                }
                Some(command) => start(command, &mut pending, finishing).into_iter().collect(),
                None => {
                    // No handle is left to read a reply, so say goodbye and stop.
                    let _ = sink.send(Message::Close(None)).await;
                    break "every handle was dropped".to_owned();
                }
            },
            frame = stream.next() => match frame {
                Some(Ok(Message::Text(text))) => {
                    heartbeat.heard(Instant::now());
                    match decode_frame(text.as_str()) {
                        Ok(messages) => {
                            messages.into_iter().flat_map(|message| receive(message, &mut pending)).collect()
                        }
                        Err(error) => break format!("the server sent a frame tern cannot read: {error}"),
                    }
                }
                Some(Ok(Message::Close(_))) | None => break "the server closed the socket".to_owned(),
                // The library answers WebSocket pings itself. Any frame shows the server is alive.
                Some(Ok(_)) => {
                    heartbeat.heard(Instant::now());
                    Vec::new()
                }
                Some(Err(error)) => break error.to_string(),
            },
            _ = ping.tick() => match heartbeat.tick(Instant::now()) {
                Beat::Ping => vec![ClientMessage::Ping],
                Beat::Silent => {
                    break format!("the server sent nothing for {} seconds", PING_TIMEOUT.as_secs());
                }
            },
        };

        if let Err(error) = send_all(&mut sink, outgoing, encode_message).await {
            break error;
        }
    };

    // A subscription accepted while the write was in progress would otherwise
    // see its sender disappear as if the stream had ended successfully.
    commands.close();
    while let Some(command) = commands.recv().await {
        let _ = start(command, &mut pending, finishing);
    }
    for (_, request) in pending.drain() {
        request.fail(closed(&reason));
    }
}

async fn send_all<S>(
    sink: &mut S,
    messages: Vec<ClientMessage>,
    encode_message: EncodeMessage,
) -> Result<(), String>
where
    S: SinkExt<Message, Error = WsError> + Unpin,
{
    for message in messages {
        // A serializer error can include the payload. Only report the operation.
        let text = encode_message(&message)
            .map_err(|_| "tern could not encode a client message. Reconnect and check the request status before retrying.")?;
        sink.feed(Message::text(text))
            .await
            .map_err(|error| error.to_string())?;
    }
    sink.flush().await.map_err(|error| error.to_string())
}

/// Ends what does not go on once the connection is let go, and returns the messages that
/// tell the server.
fn finish(pending: &mut HashMap<RequestId, Pending>) -> Vec<ClientMessage> {
    pending
        .extract_if(|_, request| !request.goes_on())
        .map(|(request_id, request)| {
            request.fail(closed(LET_GO));
            ClientMessage::Interrupt { request_id }
        })
        .collect()
}

/// Registers a command and returns the message that puts it on the wire, if
/// it needs one. While the connection is `finishing`, only what goes on to its end is
/// taken.
fn start(
    command: Command,
    pending: &mut HashMap<RequestId, Pending>,
    finishing: bool,
) -> Option<ClientMessage> {
    let (id, tag, payload, request) = match command {
        Command::Call {
            id,
            tag,
            payload,
            reply,
            to_end: false,
        } => (id, tag, payload, Pending::Call(reply)),
        Command::Call {
            id,
            tag,
            payload,
            reply,
            to_end: true,
        } => (id, tag, payload, Pending::CallToEnd(reply)),
        Command::Subscribe {
            id,
            tag,
            payload,
            items,
            paced: false,
        } => (id, tag, payload, Pending::Stream(items)),
        Command::Subscribe {
            id,
            tag,
            payload,
            items,
            paced: true,
        } => (id, tag, payload, Pending::PacedStream(items)),
        Command::Ack { id } => {
            // A stream the server already ended takes no more confirmations.
            return pending
                .contains_key(&id)
                .then_some(ClientMessage::Ack { request_id: id });
        }
        Command::Cancel { id } => {
            // A call or stream the server already ended has nothing left to interrupt.
            return pending
                .remove(&id)
                .map(|_| ClientMessage::Interrupt { request_id: id });
        }
        // The task takes it itself, unless the connection is closed already.
        Command::Finish => return None,
    };
    if finishing && !request.goes_on() {
        request.fail(closed(LET_GO));
        return None;
    }
    pending.insert(id, request);
    Some(ClientMessage::Request {
        id,
        tag,
        payload,
        headers: Vec::new(),
    })
}

/// Routes one server message to the request it belongs to and returns what to
/// send back.
fn receive(
    message: ServerMessage,
    pending: &mut HashMap<RequestId, Pending>,
) -> Vec<ClientMessage> {
    match message {
        ServerMessage::Chunk { request_id, values } => {
            let delivered = match pending.get(&request_id) {
                Some(Pending::Stream(items)) => values
                    .into_iter()
                    .all(|value| items.send(Ok(value)).is_ok())
                    .then_some(vec![ClientMessage::Ack { request_id }]),
                // The reader confirms it once it has read it all.
                Some(Pending::PacedStream(items)) => items
                    .send(Ok(Value::Array(values)))
                    .is_ok()
                    .then_some(Vec::new()),
                // A cancelled stream can still have chunks on the way.
                _ => return Vec::new(),
            };
            if let Some(reply) = delivered {
                reply
            } else {
                // The subscription was dropped without its cancel reaching us yet.
                pending.remove(&request_id);
                vec![ClientMessage::Interrupt { request_id }]
            }
        }
        ServerMessage::Exit { request_id, exit } => {
            match (pending.remove(&request_id), outcome(exit)) {
                (Some(Pending::Call(reply) | Pending::CallToEnd(reply)), result) => {
                    drop(reply.send(result))
                }
                // Dropping the sender ends the stream.
                (Some(Pending::Stream(_) | Pending::PacedStream(_)), Ok(_)) | (None, _) => {}
                (Some(request), Err(error)) => request.fail(error),
            }
            Vec::new()
        }
        ServerMessage::Defect { defect } => {
            for (_, request) in pending.drain() {
                request.fail(RpcError::Defect(defect.clone()));
            }
            Vec::new()
        }
        ServerMessage::ClientProtocolError { error, request_ids } => {
            let ids = request_ids.unwrap_or_else(|| pending.keys().copied().collect());
            for id in ids {
                if let Some(request) = pending.remove(&id) {
                    request.fail(RpcError::Defect(error.clone()));
                }
            }
            Vec::new()
        }
        ServerMessage::Pong | ServerMessage::Unknown => Vec::new(),
    }
}

fn outcome(exit: Exit) -> Result<Value, RpcError> {
    match exit {
        Exit::Success { value } => Ok(value),
        // A declared error says more than a defect or an interrupt beside it.
        Exit::Failure { cause } => Err(cause
            .into_iter()
            .map(|cause| match cause {
                Cause::Fail { error } => RpcError::Failed(error),
                Cause::Die { defect } => RpcError::Defect(defect),
                Cause::Interrupt | Cause::Unknown => RpcError::Interrupted,
            })
            .min_by_key(|error| match error {
                RpcError::Failed(_) => 0,
                RpcError::Defect(_) => 1,
                _ => 2,
            })
            .unwrap_or(RpcError::Interrupted)),
    }
}

fn encode(payload: impl Serialize) -> Result<Value, RpcError> {
    serde_json::to_value(payload).map_err(|error| RpcError::Encode(error.to_string()))
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, RpcError> {
    serde_json::from_value(value).map_err(|error| RpcError::Decode(error.to_string()))
}

fn closed(reason: &str) -> RpcError {
    RpcError::Closed(reason.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn an_encoding_failure_closes_pending_and_queued_requests() {
        use tokio_tungstenite::tungstenite::protocol::Role;

        let (client, _peer) = tokio::io::duplex(4096);
        let socket = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let (commands, receiver) = mpsc::unbounded_channel();
        let connection = Connection {
            commands,
            next_id: Arc::new(AtomicU64::new(1)),
        };
        let mut stream = connection.subscribe::<Value>("first", json!({})).unwrap();
        let (reply, response) = oneshot::channel();
        connection
            .send(Command::Call {
                id: connection.next_id(),
                tag: "second".into(),
                payload: json!("private test payload"),
                reply,
                to_end: false,
            })
            .unwrap();
        let mut queued = connection
            .subscribe_paced::<Value>("third", json!({}))
            .unwrap();

        let task = run(socket, receiver, |message| {
            if let ClientMessage::Request { tag, payload, .. } = message
                && tag == "second"
            {
                return Err(serde::ser::Error::custom(payload));
            }
            serde_json::to_string(message)
        });
        tokio::time::timeout(crate::PATIENCE, task).await.unwrap();

        let expected = closed(
            "tern could not encode a client message. Reconnect and check the request status before retrying.",
        );
        assert_eq!(response.await.unwrap(), Err(expected.clone()));
        for subscription in [&mut stream, &mut queued] {
            assert_eq!(subscription.next().await, Some(Err(expected.clone())));
            assert_eq!(subscription.next().await, None);
        }
        assert!(connection.commands.is_closed());
    }

    #[test]
    fn a_late_tick_pings_before_it_calls_the_server_silent() {
        let start = Instant::now();
        let mut heartbeat = Heartbeat::new(start);
        // The app slept through every tick: the first one after only pings.
        let late = start + PING_TIMEOUT * 4;
        assert_eq!(heartbeat.tick(late), Beat::Ping);
        heartbeat.heard(late + Duration::from_millis(20));
        assert_eq!(heartbeat.tick(late + PING_INTERVAL), Beat::Ping);
    }

    #[test]
    fn an_unanswered_ping_past_the_timeout_is_silence() {
        let start = Instant::now();
        let mut heartbeat = Heartbeat::new(start);
        assert_eq!(heartbeat.tick(start + PING_INTERVAL), Beat::Ping);
        assert_eq!(heartbeat.tick(start + PING_INTERVAL * 2), Beat::Ping);
        assert_eq!(heartbeat.tick(start + PING_TIMEOUT), Beat::Ping);
        assert_eq!(
            heartbeat.tick(start + PING_TIMEOUT + PING_INTERVAL),
            Beat::Silent
        );
    }

    #[test]
    fn a_server_error_shows_its_message() {
        let error = RpcError::Failed(json!({
            "_tag": "OrchestrationV2DispatchCommandError",
            "commandType": "thread.settle",
            "message": "Thread t has a queued message.",
            "cause": { "message": "Failed to dispatch" },
        }));
        assert_eq!(
            error.to_string(),
            "the server rejected the request: Thread t has a queued message."
        );
    }

    #[test]
    fn a_failed_launch_shows_why() {
        let launch = |cause: Value| {
            RpcError::Failed(json!({
                "_tag": "OrchestrationV2ThreadLaunchError",
                "commandId": "c",
                "projectId": "p",
                "message": "Failed to launch thread",
                "cause": {
                    "name": "ThreadLaunchError",
                    "message": "Thread launch c failed during create-thread.",
                    "cause": cause,
                },
            }))
            .to_string()
        };
        assert_eq!(
            launch(json!("Project not found.")),
            "the server rejected the request: Failed to launch thread: Project not found."
        );
        assert_eq!(
            launch(json!({ "name": "GitCommandError", "message": "git failed" })),
            "the server rejected the request: Failed to launch thread: git failed"
        );
        // Nothing to add: the message alone.
        assert_eq!(
            launch(json!({ "name": "Defect" })),
            "the server rejected the request: Failed to launch thread"
        );
    }

    #[test]
    fn an_error_without_a_message_shows_whole() {
        let error = RpcError::Defect(json!({ "_tag": "Oops", "message": " " }));
        assert_eq!(
            error.to_string(),
            r#"the server failed while handling the request: {"_tag":"Oops","message":" "}"#
        );
    }

    #[test]
    fn a_cancelled_call_is_interrupted_once() {
        let mut pending = HashMap::new();
        let (reply, _response) = oneshot::channel();
        let id = RequestId(7);
        start(
            Command::Call {
                id,
                tag: "projects.searchContents".to_owned(),
                payload: json!({}),
                reply,
                to_end: false,
            },
            &mut pending,
            false,
        );
        let first = start(Command::Cancel { id }, &mut pending, false);
        assert!(matches!(first, Some(ClientMessage::Interrupt { request_id }) if request_id == id));
        // An answer that came first leaves nothing to interrupt.
        assert!(start(Command::Cancel { id }, &mut pending, false).is_none());
    }
}
