//! Which workers of a coordinator tell the user that they ask for something.
//!
//! - A worker with a place in the thread lists tells by itself, as any thread
//!   does ([`crate::Notifier`]). A delegated one has none, so what it asks is
//!   told here, and a click opens the worker, where the user answers.
//! - Nothing else of a delegated worker tells the user: how it ends is for the
//!   thread that gave it its task.

use tern_protocol::coordination::{CoordinationAskKind, CoordinationOrigin, CoordinationThread};

use crate::AlertKind;
use crate::asks::{Ask, Asks};
use crate::workflows::News;

/// Remembers what one server's delegated workers ask, to tell when one asks for
/// more.
#[derive(Debug, Default)]
pub struct WorkerNotifier(Asks);

impl WorkerNotifier {
    /// Takes in every thread of the server's coordinators, or `None` while it
    /// has not said, as when another one took its place.
    pub fn observe<'a>(
        &mut self,
        threads: Option<impl Iterator<Item = &'a CoordinationThread>>,
    ) -> News {
        let asks = threads.map(|threads| {
            let delegated =
                threads.filter(|thread| thread.origin == Some(CoordinationOrigin::Delegated));
            delegated.flat_map(|thread| {
                thread.asks.iter().map(|ask| Ask {
                    thread: &thread.thread_id,
                    request: &ask.id,
                    kind: match ask.kind {
                        CoordinationAskKind::Approval => AlertKind::Approval,
                        _ => AlertKind::Input,
                    },
                    body: &thread.title,
                    muted: false,
                })
            })
        });
        self.0.observe(asks)
    }
}

#[cfg(test)]
mod tests;
