//! The threads agents started, with the threads that started them, followed on
//! every connection to a server that has them. What the UI makes of them is the
//! scheduled feature's (`tern_scheduled::coordination`).

use super::*;
use tern_protocol::coordination::{CoordinationItem, SUBSCRIBE};

/// What a server that says it has them ([`ServerConfig::supports_coordination`])
/// sends of the threads agents started. Another is not asked.
#[derive(Debug)]
pub enum CoordinationEvent {
    /// All of them first on each connection, then what changed.
    Item(CoordinationItem),
    /// The connection is up, but the server refused or ended the stream, or sent
    /// a change tern cannot read, so what came before is out of date.
    /// [`Backend::follow_coordination`] asks again.
    Failed(RpcError),
}

impl Backend {
    /// Asks for all of them again, as after [`CoordinationEvent::Failed`]. Each
    /// connection asks on its own.
    pub fn follow_coordination(&self) {
        let _ = self.requests.send(Request::FollowCoordination);
    }
}

/// The stream of one connection. Dropping it ends it on the server.
#[derive(Default)]
pub(super) struct CoordinationStream {
    /// Whether the server said it has it.
    supported: bool,
    items: Option<Subscription<CoordinationItem>>,
}

impl CoordinationStream {
    /// Follows it when `config` says that the server has it. One the server
    /// sends again changes nothing.
    pub(super) fn start(&mut self, connection: &Connection, config: &ServerConfig) {
        if !self.supported && config.supports_coordination() {
            self.supported = true;
            self.follow(connection);
        }
    }

    /// Follows it in place of the stream followed so far.
    pub(super) fn follow(&mut self, connection: &Connection) {
        if self.supported {
            // It fails only once the connection is gone, which the session says
            // itself.
            self.items = connection.subscribe(SUBSCRIBE, serde_json::json!({})).ok();
        }
    }

    /// What the server sends next. Waits forever while nothing is followed.
    pub(super) async fn next(&mut self) -> CoordinationEvent {
        loop {
            let item = match &mut self.items {
                Some(items) => items.next().await,
                None => std::future::pending().await,
            };
            let error = match item {
                Some(Ok(item)) => return CoordinationEvent::Item(item),
                Some(Err(error)) => error,
                None => RpcError::Interrupted,
            };
            // A change is only of use after all those before it, so one that is
            // missed ends the stream too.
            self.items = None;
            if !matches!(error, RpcError::Closed(_)) {
                return CoordinationEvent::Failed(error);
            }
        }
    }
}

#[cfg(test)]
mod tests;
