//! Which workers of a coordinator tell the user that they ask for something.
//!
//! - A worker with a place in the thread lists tells by itself, as any thread
//!   does ([`crate::Notifier`]). A delegated one has none, so what it asks is
//!   told here, and a click opens the worker, where the user answers.
//! - Each request tells once, whatever comes in between. What is open when tern
//!   first sees it is not news.
//! - Nothing else of a delegated worker tells the user: how it ends is for the
//!   thread that gave it its task.

use std::collections::HashSet;

use tern_protocol::coordination::{CoordinationAskKind, CoordinationOrigin, CoordinationThread};
use tern_protocol::ids::{RuntimeRequestId, ThreadId};

use crate::workflows::News;
use crate::{About, Alert, AlertKind};

type Ask = (ThreadId, RuntimeRequestId);

/// Remembers what one server's delegated workers ask, to tell when one asks for
/// more.
#[derive(Debug, Default)]
pub struct WorkerNotifier {
    /// What was open when they were seen last. `None` before the server said.
    open: Option<Vec<Ask>>,
    /// All they ever asked.
    seen: HashSet<Ask>,
}

impl WorkerNotifier {
    /// Takes in every thread of the server's coordinators, or `None` while it
    /// has not said, as when another one took its place.
    pub fn observe<'a>(
        &mut self,
        threads: Option<impl Iterator<Item = &'a CoordinationThread>>,
    ) -> News {
        let before = self.open.take();
        let said = threads.is_some();
        if !said {
            self.seen.clear();
        }
        let mut alerts = Vec::new();
        let mut open = Vec::new();
        for thread in threads.into_iter().flatten() {
            if thread.origin != Some(CoordinationOrigin::Delegated) {
                continue;
            }
            for ask in &thread.asks {
                let key = (thread.thread_id.clone(), ask.id.clone());
                if self.seen.insert(key.clone()) && before.is_some() {
                    alerts.push(Alert {
                        about: About::Thread(thread.thread_id.clone()),
                        kind: match ask.kind {
                            CoordinationAskKind::Approval => AlertKind::Approval,
                            _ => AlertKind::Input,
                        },
                        body: thread.title.clone(),
                    });
                }
                open.push(key);
            }
        }
        // The alert of a thread stands for all that it asks.
        let mut settled: Vec<ThreadId> = Vec::new();
        for (thread, _) in before.unwrap_or_default() {
            if !settled.contains(&thread) && !open.iter().any(|(asks, _)| *asks == thread) {
                settled.push(thread);
            }
        }
        self.open = said.then_some(open);
        News {
            settled: settled.into_iter().map(About::Thread).collect(),
            alerts,
        }
    }
}

#[cfg(test)]
mod tests;
