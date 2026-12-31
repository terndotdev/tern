//! What the preview asks of the server and hears from it, on the backend's
//! call and subscribe: the local servers listening on its machine, while a
//! tab offers them, and stopping one.
//!
//! The server scans for listeners every few seconds while anyone follows
//! the list, so the list is followed only while a tab shows it: each tab
//! that does calls [`watch`] and, when it stops, [`unwatch`].

use tern_backend::{Backend, Sink};
use tern_core::{Connection, RpcError, Subscription};
use tern_protocol::preview::{
    DiscoverInput, DiscoveredLocalServer, DiscoveredLocalServerList, PREVIEW_STOP_LOCAL_SERVER,
    SUBSCRIBE_DISCOVERED_LOCAL_SERVERS, StopLocalServerError, StopLocalServerInput,
};
use tokio::sync::oneshot;

/// What the preview hears from the server, sent to the [`Sink`] that
/// [`follow`] is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewEvent {
    /// The local servers listening now. Empty when the list stopped, as
    /// when the server cannot scan.
    Servers(Vec<DiscoveredLocalServer>),
}

/// Why a server did not stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopFailure {
    /// The server said why.
    Refused(StopLocalServerError),
    /// The call failed some other way, with what it said.
    Failed(String),
}

/// Follows the list again on each new connection while a tab shows it. The
/// list goes to `events`. The app calls it as it starts a backend, before
/// anything else here.
pub fn follow(backend: &Backend, events: Sink<PreviewEvent>) {
    backend.on_connect(move |discovery: &mut Discovery, connection| {
        discovery.connect(connection, &events);
    });
}

/// A tab started showing the list.
pub fn watch(backend: &Backend) {
    backend.with_connection(|discovery: &mut Discovery, connection| {
        discovery.watch(connection);
    });
}

/// A tab stopped showing the list.
pub fn unwatch(backend: &Backend) {
    backend.with_connection(|discovery: &mut Discovery, _| discovery.unwatch());
}

/// Stops the server listening at `port` with process `pid`, and the
/// process group it leads.
pub fn stop(backend: &Backend, pid: u32, port: u16) -> oneshot::Receiver<Result<(), StopFailure>> {
    let (reply, answer) = oneshot::channel();
    backend.with_connection(move |_: &mut Discovery, connection| {
        let connection = connection.clone();
        tokio::spawn(async move {
            let input = StopLocalServerInput { pid, port };
            let result = connection
                .call::<serde_json::Value>(PREVIEW_STOP_LOCAL_SERVER, input)
                .await
                .map(drop)
                .map_err(|error| match &error {
                    RpcError::Failed(value) => match StopLocalServerError::from_error(value) {
                        Some(reason) => StopFailure::Refused(reason),
                        None => StopFailure::Failed(error.to_string()),
                    },
                    _ => StopFailure::Failed(error.to_string()),
                });
            let _ = reply.send(result);
        });
    });
    answer
}

/// The list's stream on the backend's thread.
#[derive(Default)]
struct Discovery {
    /// Where the UI hears of the list, once [`follow`] said.
    events: Option<Sink<PreviewEvent>>,
    /// How many tabs show the list.
    watchers: usize,
    /// This connection's stream. Dropping it ends it on the server.
    stream: Option<AbortOnDrop>,
}

impl Discovery {
    fn connect(&mut self, connection: &Connection, events: &Sink<PreviewEvent>) {
        self.events = Some(events.clone());
        self.stream = None;
        if self.watchers > 0 {
            self.open(connection);
        }
    }

    fn watch(&mut self, connection: &Connection) {
        self.watchers += 1;
        if self.stream.is_none() {
            self.open(connection);
        }
    }

    fn unwatch(&mut self) {
        self.watchers = self.watchers.saturating_sub(1);
        if self.watchers == 0 {
            self.stream = None;
            if let Some(events) = &self.events {
                let _ = events.send(PreviewEvent::Servers(Vec::new()));
            }
        }
    }

    fn open(&mut self, connection: &Connection) {
        let Some(events) = self.events.clone() else {
            return;
        };
        // A server without port discovery refuses it; the tab lists none.
        self.stream = connection
            .subscribe::<DiscoveredLocalServerList>(
                SUBSCRIBE_DISCOVERED_LOCAL_SERVERS,
                DiscoverInput::default(),
            )
            .ok()
            .map(|stream| AbortOnDrop(tokio::spawn(forward(stream, events))));
    }
}

async fn forward(mut stream: Subscription<DiscoveredLocalServerList>, events: Sink<PreviewEvent>) {
    while let Some(Ok(list)) = stream.next().await {
        if events.send(PreviewEvent::Servers(list.servers)).is_err() {
            return;
        }
    }
    let _ = events.send(PreviewEvent::Servers(Vec::new()));
}

/// Ends the task when dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
