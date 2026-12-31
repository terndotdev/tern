//! Which workers of a coordinator tell the user that they ask for something.
//!
//! - A worker with a place in the thread lists tells by itself, as any thread
//!   does ([`crate::Notifier`]). A delegated one has none, so what it asks is
//!   told here, and a click opens the worker, where the user answers.
//! - Nothing else of a delegated worker tells the user: how it ends is for the
//!   thread that gave it its task.

use tern_protocol::coordination::{CoordinationAskKind, CoordinationOrigin, CoordinationThread};

use crate::asks::Asks;
use crate::workflows::News;
use crate::{AlertKind, Ask};

/// Remembers what one server's delegated workers ask, to tell when one asks for
/// more.
#[derive(Debug, Default)]
pub struct WorkerNotifier(Asks);

impl WorkerNotifier {
    /// Takes in what the workers ask ([`asks`]), or `None` while the server has
    /// not said, as when another one took its place.
    pub fn observe(&mut self, asks: Option<Vec<Ask>>) -> News {
        self.0.observe(asks)
    }
}

/// What the delegated ones among `threads`, those of a server's coordinators, ask.
pub fn asks<'a>(threads: impl Iterator<Item = &'a CoordinationThread>) -> Vec<Ask> {
    let delegated = threads.filter(|thread| thread.origin == Some(CoordinationOrigin::Delegated));
    let asks = delegated.flat_map(|thread| {
        thread.asks.iter().map(|ask| Ask {
            thread: thread.thread_id.clone(),
            request: ask.id.clone(),
            kind: match ask.kind {
                CoordinationAskKind::Approval => AlertKind::Approval,
                _ => AlertKind::Input,
            },
            body: thread.title.clone(),
            muted: false,
        })
    });
    asks.collect()
}

#[cfg(test)]
mod tests;
