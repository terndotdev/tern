//! What the terminal feature asks of the server and hears from it, on the
//! backend's call and subscribe: the server's list of terminals, and the
//! terminals the UI follows, one stream per terminal, kept across
//! connections, with the writes and resizes sent to them in order.

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use tern_backend::{Backend, Sink};
use tern_core::{Connection, RpcError, Subscription};
use tern_protocol::ids::ThreadId;
use tern_protocol::terminal::{
    AttachEvent, AttachInput, ClearInput, CloseInput, MAX_HISTORY_BYTES, MetadataEvent,
    ResizeInput, SUBSCRIBE_TERMINAL_METADATA, TERMINAL_ATTACH, TERMINAL_CLEAR, TERMINAL_CLOSE,
    TERMINAL_FOLDER_MISSING, TERMINAL_RESIZE, TERMINAL_WRITE, WRITE_MAX_LENGTH, WriteInput,
};
use tokio::sync::{mpsc, oneshot};

use crate::batch::OutputBatch;

/// What the terminal feature hears from the server, sent to the [`Sink`]
/// that [`follow`] is given.
#[derive(Debug)]
// Each goes over the channel on its own; boxing a stream item would cost an
// allocation per batch of output.
#[allow(clippy::large_enum_variant)]
pub enum TerminalEvent {
    /// A change to the server's list of terminals.
    Metadata(MetadataEvent),
    /// A terminal could not start because `folder` is not there. Nothing more
    /// comes of its stream.
    FolderMissing {
        thread: ThreadId,
        terminal: String,
        folder: String,
        /// What the server says.
        message: String,
    },
    /// An item of a followed terminal's stream, its output gathered into a
    /// batch a frame.
    Attach {
        thread: ThreadId,
        terminal: String,
        event: AttachEvent,
        /// Dropped once the UI has taken a batch of output, which lets the
        /// backend read the stream on.
        read: Option<oneshot::Sender<()>>,
    },
}

/// Follows the server's list of terminals on every connection, as
/// [`TerminalEvent::Metadata`], and follows again on each new connection
/// every terminal the UI followed on the last one. Every [`TerminalEvent`]
/// goes to `events`. The app calls it as it starts a backend, before anything
/// else here.
pub fn follow(backend: &Backend, events: Sink<TerminalEvent>) {
    backend.on_connect(move |terminals: &mut Terminals, connection| {
        terminals.connect(connection, &events);
    });
}

/// Follows a terminal, opening it if it is new. Its stream arrives as
/// [`TerminalEvent::Attach`], starting with a snapshot, and is followed
/// again after a reconnect.
pub fn attach(backend: &Backend, input: AttachInput) {
    backend.with_connection(move |terminals: &mut Terminals, connection| {
        terminals.attach(connection, input);
    });
}

/// Lets go of a terminal that could not start, so that it can be attached
/// again, such as in another folder.
pub fn let_go(backend: &Backend, thread: ThreadId, terminal: String) {
    backend.with_connection(move |terminals: &mut Terminals, _| {
        let key = (thread, terminal);
        terminals.attached.remove(&key);
        terminals.streams.remove(&key);
    });
}

/// Types into a terminal.
pub fn write(backend: &Backend, input: WriteInput) {
    backend.with_connection(move |terminals: &mut Terminals, _| terminals.write(input));
}

pub fn resize(backend: &Backend, input: ResizeInput) {
    backend.with_connection(move |terminals: &mut Terminals, _| terminals.resize(input));
}

/// Empties a terminal's history and screen, after the keys typed before it.
pub fn clear(backend: &Backend, input: ClearInput) {
    backend.with_connection(move |terminals: &mut Terminals, _| terminals.clear(input));
}

/// Ends a terminal's shell and stops following it.
pub fn close(backend: &Backend, thread: ThreadId, terminal: String) {
    backend.with_connection(move |terminals: &mut Terminals, connection| {
        terminals.close(connection, thread, terminal);
    });
}

type Key = (ThreadId, String);

/// A write, a resize or a clear, sent one at a time so a terminal gets them
/// in the order they were made.
#[derive(Debug)]
enum Op {
    Write(WriteInput),
    Resize(ResizeInput),
    Clear(ClearInput),
}

/// The terminals the UI follows, kept on the backend's thread.
#[derive(Default)]
struct Terminals {
    /// Where the UI hears of the terminals, once [`follow`] said.
    events: Option<Sink<TerminalEvent>>,
    /// The server's list of terminals on this connection.
    _metadata: Option<AbortOnDrop>,
    /// Every terminal followed, kept across connections so a reconnect
    /// follows each again from the server's history.
    attached: HashMap<Key, AttachInput>,
    /// This connection's streams. Dropping one ends it on the server.
    streams: HashMap<Key, AbortOnDrop>,
    ops: Option<mpsc::UnboundedSender<Op>>,
    _writer: Option<AbortOnDrop>,
}

impl Terminals {
    /// Starts over on a new connection, following the server's list of
    /// terminals and again every terminal the UI followed on the last one.
    fn connect(&mut self, connection: &Connection, events: &Sink<TerminalEvent>) {
        self.events = Some(events.clone());
        // A server without terminals refuses the list; nothing else depends on it.
        self._metadata = connection
            .subscribe::<MetadataEvent>(SUBSCRIBE_TERMINAL_METADATA, serde_json::json!({}))
            .ok()
            .map(|stream| AbortOnDrop(tokio::spawn(follow_metadata(stream, events.clone()))));
        self.streams.clear();
        let (ops, receiver) = mpsc::unbounded_channel();
        self._writer = Some(AbortOnDrop(tokio::spawn(write_in_order(
            connection.clone(),
            receiver,
        ))));
        self.ops = Some(ops);
        let inputs: Vec<AttachInput> = self.attached.values().cloned().collect();
        for mut input in inputs {
            // A shell that stopped while tern was away stays stopped.
            input.resume = Some(true);
            self.stream(connection, input);
        }
    }

    /// Follows a terminal, opening it on the server if it is new.
    fn attach(&mut self, connection: &Connection, mut input: AttachInput) {
        input.max_history_bytes = Some(MAX_HISTORY_BYTES);
        let key = (input.thread_id.clone(), input.terminal_id.clone());
        if self.streams.contains_key(&key) {
            return;
        }
        self.attached.insert(key, input.clone());
        self.stream(connection, input);
    }

    fn stream(&mut self, connection: &Connection, input: AttachInput) {
        let Some(events) = self.events.clone() else {
            return;
        };
        let key = (input.thread_id.clone(), input.terminal_id.clone());
        let stream = match connection.subscribe_paced::<AttachEvent>(TERMINAL_ATTACH, &input) {
            Ok(stream) => stream,
            Err(error) => {
                let _ = events.send(failed(&key, error));
                return;
            }
        };
        let task = tokio::spawn(forward(stream, key.clone(), events));
        self.streams.insert(key, AbortOnDrop(task));
    }

    fn write(&self, input: WriteInput) {
        if let Some(ops) = &self.ops {
            let _ = ops.send(Op::Write(input));
        }
    }

    fn clear(&self, input: ClearInput) {
        if let Some(ops) = &self.ops {
            let _ = ops.send(Op::Clear(input));
        }
    }

    fn resize(&mut self, input: ResizeInput) {
        let key = (input.thread_id.clone(), input.terminal_id.clone());
        if let Some(attached) = self.attached.get_mut(&key) {
            // A reconnect opens it at the size it has now.
            attached.cols = Some(input.cols);
            attached.rows = Some(input.rows);
        }
        if let Some(ops) = &self.ops {
            let _ = ops.send(Op::Resize(input));
        }
    }

    /// Stops following a terminal and ends its shell, with its history.
    fn close(&mut self, connection: &Connection, thread: ThreadId, terminal: String) {
        let key = (thread, terminal);
        self.attached.remove(&key);
        self.streams.remove(&key);
        let connection = connection.clone();
        tokio::spawn(async move {
            let (thread_id, terminal_id) = key;
            let input = CloseInput {
                thread_id,
                terminal_id: Some(terminal_id),
                delete_history: Some(true),
            };
            if let Err(error) = connection
                .call::<serde_json::Value>(TERMINAL_CLOSE, input)
                .await
            {
                eprintln!("closing a terminal failed: {error}");
            }
        });
    }
}

/// How a terminal's stream ended, for the UI.
fn failed(key: &Key, error: RpcError) -> TerminalEvent {
    let message = error.to_string();
    if let RpcError::Failed(error) = &error
        && error["_tag"] == TERMINAL_FOLDER_MISSING
        && let Some(folder) = error["cwd"].as_str()
    {
        return TerminalEvent::FolderMissing {
            thread: key.0.clone(),
            terminal: key.1.clone(),
            folder: folder.to_owned(),
            message,
        };
    }
    terminal_event(key, AttachEvent::Error { message })
}

fn terminal_event(key: &Key, event: AttachEvent) -> TerminalEvent {
    TerminalEvent::Attach {
        thread: key.0.clone(),
        terminal: key.1.clone(),
        event,
        read: None,
    }
}

/// Passes a terminal's stream to the UI, its output gathered into a batch
/// a frame, until the stream or the connection ends.
///
/// A batch on its way to the UI holds the stream: nothing more is read, so
/// nothing more is confirmed to the server, until the UI has taken it. A
/// screen that cannot keep up with a program printing fast then makes the
/// server send a fresh snapshot instead of an ever longer backlog.
async fn forward(mut stream: Subscription<AttachEvent>, key: Key, events: Sink<TerminalEvent>) {
    let mut batch = OutputBatch::default();
    let mut in_flight: Option<oneshot::Receiver<()>> = None;
    loop {
        let waiting = in_flight.is_some();
        let deadline = batch.deadline().filter(|_| !waiting);
        let wait = async {
            match deadline {
                Some(deadline) => {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await
                }
                None => std::future::pending().await,
            }
        };
        let taken = async {
            match in_flight.as_mut() {
                // A dropped sender means the UI is done with it too.
                Some(read) => drop(read.await),
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = taken => in_flight = None,
            item = stream.next(), if !waiting => {
                let mut failure = None;
                let event = match item {
                    Some(Ok(AttachEvent::Output { data })) => {
                        if let Some(data) = batch.push(&data, Instant::now()) {
                            match send_output(&events, &key, data) {
                                Some(read) => in_flight = Some(read),
                                None => return,
                            }
                        }
                        continue;
                    }
                    Some(Ok(event)) => Some(event),
                    Some(Err(RpcError::Decode(error))) => {
                        eprintln!("skipped a terminal item: {error}");
                        continue;
                    }
                    // The connection went down; the next one follows the terminal again.
                    Some(Err(RpcError::Closed(_))) | None => None,
                    Some(Err(error)) => {
                        failure = Some(failed(&key, error));
                        None
                    }
                };
                // What came before goes first, so the screen sees them in order.
                if let Some(data) = batch.take() {
                    match send_output(&events, &key, data) {
                        Some(read) => in_flight = Some(read),
                        None => return,
                    }
                }
                if let Some(failure) = failure {
                    let _ = events.send(failure);
                }
                let Some(event) = event else { return };
                let last = matches!(event, AttachEvent::Error { .. } | AttachEvent::Closed);
                if events.send(terminal_event(&key, event)).is_err() || last {
                    return;
                }
            }
            () = wait => {
                if let Some(data) = batch.take() {
                    match send_output(&events, &key, data) {
                        Some(read) => in_flight = Some(read),
                        None => return,
                    }
                }
            }
        }
    }
}

/// Sends a batch of output and returns what tells when the UI took it, or
/// `None` once the UI is gone.
fn send_output(
    events: &Sink<TerminalEvent>,
    key: &Key,
    data: String,
) -> Option<oneshot::Receiver<()>> {
    let (read, taken) = oneshot::channel();
    let event = TerminalEvent::Attach {
        thread: key.0.clone(),
        terminal: key.1.clone(),
        event: AttachEvent::Output { data },
        read: Some(read),
    };
    events.send(event).is_ok().then_some(taken)
}

/// Passes the server's list of terminals to the UI until the stream or
/// the connection ends. One item tern cannot read is skipped.
async fn follow_metadata(mut stream: Subscription<MetadataEvent>, events: Sink<TerminalEvent>) {
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => {
                if events.send(TerminalEvent::Metadata(event)).is_err() {
                    return;
                }
            }
            Err(RpcError::Decode(error)) => eprintln!("skipped a terminal list item: {error}"),
            Err(_) => return,
        }
    }
}

/// Sends writes and resizes one at a time. Keys typed while one write is
/// on its way go out together in the next, and only the latest of several
/// waiting resizes of a terminal goes out.
async fn write_in_order(connection: Connection, mut ops: mpsc::UnboundedReceiver<Op>) {
    let mut queue = VecDeque::new();
    loop {
        if queue.is_empty() {
            match ops.recv().await {
                Some(op) => queue.push_back(op),
                None => return,
            }
        }
        while let Ok(op) = ops.try_recv() {
            queue.push_back(op);
        }
        let Some(op) = queue.pop_front() else {
            continue;
        };
        let result = match op {
            Op::Write(mut input) => {
                let mut units = input.data.encode_utf16().count();
                while let Some(Op::Write(next)) = queue.front() {
                    let next_units = next.data.encode_utf16().count();
                    if next.thread_id != input.thread_id
                        || next.terminal_id != input.terminal_id
                        || next.reply != input.reply
                        || units + next_units > WRITE_MAX_LENGTH
                    {
                        break;
                    }
                    units += next_units;
                    input.data.push_str(&next.data);
                    queue.pop_front();
                }
                connection
                    .call::<serde_json::Value>(TERMINAL_WRITE, input)
                    .await
            }
            Op::Resize(input) => {
                let superseded = queue.iter().any(|op| {
                    matches!(op, Op::Resize(later)
                        if later.thread_id == input.thread_id && later.terminal_id == input.terminal_id)
                });
                if superseded {
                    continue;
                }
                connection
                    .call::<serde_json::Value>(TERMINAL_RESIZE, input)
                    .await
            }
            Op::Clear(input) => {
                connection
                    .call::<serde_json::Value>(TERMINAL_CLEAR, input)
                    .await
            }
        };
        if let Err(error) = result {
            // A terminal that just exited refuses input; its stream says so.
            eprintln!("a terminal refused input: {error}");
        }
    }
}

/// A task that stops when its handle goes, so a stream it reads closes too.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_without_its_folder_is_told_from_other_failures() {
        let key = (ThreadId("a".into()), "t".to_owned());
        let refused = |tag: &str| {
            let error = serde_json::json!({ "_tag": tag, "cwd": "/w", "message": "No folder." });
            failed(&key, RpcError::Failed(error))
        };
        let missing = refused("TerminalCwdNotFoundError");
        assert!(matches!(missing, TerminalEvent::FolderMissing { folder, .. } if folder == "/w"));
        let other = refused("TerminalCwdStatError");
        assert!(matches!(other, TerminalEvent::Attach { .. }));
    }
}
