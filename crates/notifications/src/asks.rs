//! What the agents ask that work in threads no thread list has, which
//! [`crate::Notifier`] passes over: a delegated worker's
//! ([`crate::coordination`]) and a workflow step's ([`crate::workflows::steps`]).
//! Nobody would know that they wait for an answer.
//!
//! - Each request tells once, whatever comes in between. What is open when tern
//!   first sees it is not news.
//! - The alert of a thread stands for all that it asks, and goes once it asks
//!   for nothing any more.

use std::collections::HashSet;

use tern_protocol::ids::{RuntimeRequestId, ThreadId};

use crate::workflows::News;
use crate::{About, Alert, AlertKind};

/// A request that is open.
pub(crate) struct Ask<'a> {
    pub thread: &'a ThreadId,
    pub request: &'a RuntimeRequestId,
    pub kind: AlertKind,
    /// What the alert names. Never what is asked: others can read a banner.
    pub body: &'a str,
    /// Whether the user wants to hear nothing of it, now or later.
    pub muted: bool,
}

/// Remembers what one server's agents ask, to tell when one asks for more.
#[derive(Debug, Default)]
pub(crate) struct Asks {
    /// What was open when they were seen last. `None` before the server said.
    open: Option<Vec<(ThreadId, RuntimeRequestId)>>,
    /// All they ever asked.
    seen: HashSet<(ThreadId, RuntimeRequestId)>,
}

impl Asks {
    /// Whether the server said what is open, so that what comes now is news.
    pub fn has_begun(&self) -> bool {
        self.open.is_some()
    }

    /// Takes in every request that is open, or `None` while the server has not
    /// said, as when another one took its place.
    pub fn observe<'a>(&mut self, asks: Option<impl Iterator<Item = Ask<'a>>>) -> News {
        let before = self.open.take();
        let said = asks.is_some();
        if !said {
            self.seen.clear();
        }
        let mut alerts = Vec::new();
        let mut open = Vec::new();
        for ask in asks.into_iter().flatten() {
            let key = (ask.thread.clone(), ask.request.clone());
            let is_new = self.seen.insert(key.clone());
            if ask.muted {
                continue;
            }
            if is_new && before.is_some() {
                alerts.push(Alert {
                    about: About::Thread(ask.thread.clone()),
                    kind: ask.kind,
                    body: ask.body.to_owned(),
                });
            }
            open.push(key);
        }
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
