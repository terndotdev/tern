//! `tern.coordination.subscribe`: every graph, then each one that changed, one chunk at a time as
//! the client acknowledges them. It follows the threads' events, as the shell stream does, and
//! reads only the threads they are about.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::Value;
use tern_protocol::coordination::{CoordinationGraph, CoordinationItem};
use tern_protocol::ids::ThreadId;
use tern_server_store::{ReadError, Snapshot};
use tokio::sync::mpsc;

use super::forest::Forest;
use super::issues::{IssueStates, READ_EVERY};
use super::{Read, load, refresh};
use crate::shell::events::{self, Aggregate, Event};
use crate::shell::rows;
use crate::shell::stream::{Commits, Feed};

/// How long commits are gathered before they are read. An agent at work commits many a second,
/// and few of them change what a graph says.
const GATHER: Duration = Duration::from_millis(100);

/// Where the stream's messages go.
pub trait Link: Send + Sync + 'static {
    /// Sends a chunk of items to the client.
    fn chunk(&self, values: Vec<Value>) -> impl Future<Output = ()> + Send;
    /// Ends the call with `message`, which says what went wrong.
    fn fail(&self, message: &str) -> impl Future<Output = ()> + Send;
}

/// What the stream keeps between reads.
struct Follow {
    /// The last event read.
    cursor: i64,
    forest: Forest,
    /// The graphs the client has, by coordinator.
    sent: HashMap<ThreadId, CoordinationGraph>,
}

impl Follow {
    fn start(snapshot: &Snapshot<'_>) -> Read<Self> {
        let cursor = rows::application_sequence(snapshot)?;
        Ok(load(snapshot)?.map(|forest| Self {
            cursor,
            forest,
            sent: HashMap::new(),
        }))
    }

    /// Reads what was committed since. Whether anything a client sees changed.
    fn catch_up(&mut self, snapshot: &Snapshot<'_>) -> Read<bool> {
        let mut about = HashSet::new();
        loop {
            let page = events::read(snapshot, self.cursor, i64::MAX)?;
            let Some(last) = page.last() else { break };
            self.cursor = last.sequence;
            about.extend(page.iter().filter_map(|event| self.concerned(event)));
            if page.len() < events::PAGE {
                break;
            }
        }
        if about.is_empty() {
            return Ok(Ok(false));
        }
        refresh(snapshot, &mut self.forest, about)
    }

    /// The thread to read again for `event`, if it can change a graph.
    fn concerned(&self, event: &Event) -> Option<ThreadId> {
        let Aggregate::Thread(thread) = &event.aggregate else {
            return None;
        };
        let thread = ThreadId(thread.clone());
        let kind = event.event_type.as_str();
        let concerns = if self.forest.is_unknown(&thread) {
            // Its first message says which thread started it.
            kind.starts_with("thread.") || kind == "message.updated"
        } else {
            let said = matches!(
                event.item_type.as_deref(),
                Some("assistant_message" | "reasoning")
            );
            self.forest.takes_part(&thread)
                && !said
                && !matches!(
                    kind,
                    "message.updated" | "node.updated" | "provider-turn.updated"
                )
        };
        concerns.then_some(thread)
    }

    /// The graphs as they are now, with where their issues stand.
    fn graphs(&self, issues: &IssueStates) -> Vec<CoordinationGraph> {
        let mut graphs = self.forest.graphs();
        let threads = graphs.iter_mut().flat_map(|graph| &mut graph.threads);
        for issue in threads.flat_map(|thread| &mut thread.issues) {
            issue.state = issues.state(&issue.url);
        }
        graphs
    }

    fn sequence(&self) -> u64 {
        u64::try_from(self.cursor).unwrap_or_default()
    }

    fn snapshot(&mut self, issues: &IssueStates) -> CoordinationItem {
        let graphs = self.graphs(issues);
        let sent = graphs.iter().cloned();
        self.sent = sent
            .map(|graph| (graph.coordinator_id.clone(), graph))
            .collect();
        CoordinationItem::Snapshot {
            sequence: self.sequence(),
            graphs,
        }
    }

    /// What the client lacks.
    fn changed(&mut self, issues: &IssueStates) -> Vec<CoordinationItem> {
        let sequence = self.sequence();
        let mut before = std::mem::take(&mut self.sent);
        let mut items = Vec::new();
        for graph in self.graphs(issues) {
            let id = graph.coordinator_id.clone();
            if before.remove(&id).as_ref() != Some(&graph) {
                items.push(CoordinationItem::GraphUpdated {
                    sequence,
                    graph: Box::new(graph.clone()),
                });
            }
            self.sent.insert(id, graph);
        }
        items.extend(
            before
                .into_keys()
                .map(|coordinator_id| CoordinationItem::GraphRemoved {
                    sequence,
                    coordinator_id,
                }),
        );
        items
    }

    fn follow(&self, issues: &IssueStates) {
        let threads = self.sent.values().flat_map(|graph| &graph.threads);
        let linked = threads.flat_map(|thread| &thread.issues);
        issues.follow(linked.map(|issue| (&issue.project_id, issue.url.as_str())));
    }
}

/// Runs `read` in one read transaction off the async threads. `Err` says why there is no answer.
async fn blocking<F: Feed, T: Send + 'static>(
    store: &F,
    read: impl FnOnce(&Snapshot<'_>) -> Read<T> + Send + 'static,
) -> Result<T, &'static str> {
    let store = store.clone();
    let read = tokio::task::spawn_blocking(move || store.view(read)).await;
    match read {
        Ok(Ok(Ok(read))) => Ok(read),
        Ok(Ok(Err(why))) => {
            tracing::warn!(?why, "a thread of a coordinator was not read");
            Err("tern-server could not read one of the threads agents started.")
        }
        Ok(Err(ReadError::Sqlite(error))) => {
            tracing::warn!(%error, "the threads agents started were not read");
            Err("The database could not be read.")
        }
        Err(error) => {
            tracing::warn!(%error, "reading the threads agents started was interrupted");
            Err("Reading the threads agents started was interrupted. Reconnect to try again.")
        }
    }
}

/// Runs the stream until the client interrupts it, the socket closes, or a read fails.
pub async fn run<F: Feed>(
    link: impl Link,
    mut acks: mpsc::UnboundedReceiver<()>,
    store: F,
    issues: IssueStates,
) {
    // Both before the first read, so nothing that changes meanwhile is missed.
    let mut commits = store.commits();
    let mut states = issues.changes();
    let mut follow = match blocking(&store, Follow::start).await {
        Ok(follow) => follow,
        Err(why) => return link.fail(why).await,
    };
    let mut items = vec![follow.snapshot(&issues)];
    let mut awaiting = false;
    let mut read_again = tokio::time::interval(READ_EVERY);
    loop {
        if !awaiting && !items.is_empty() {
            let values: Result<Vec<Value>, _> = items.drain(..).map(serde_json::to_value).collect();
            match values {
                Ok(values) => link.chunk(values).await,
                Err(error) => return link.fail(&error.to_string()).await,
            }
            awaiting = true;
            follow.follow(&issues);
        }
        let changed = tokio::select! {
            ack = acks.recv(), if awaiting => {
                if ack.is_none() {
                    return;
                }
                awaiting = false;
                // What changed since the last chunk was sent.
                true
            }
            open = commits.next() => {
                if !open {
                    return link.fail("The database was closed.").await;
                }
                tokio::time::sleep(GATHER).await;
                let read = blocking(&store, move |snapshot| {
                    Ok(follow.catch_up(snapshot)?.map(|changed| (follow, changed)))
                });
                match read.await {
                    Ok((read, changed)) => {
                        follow = read;
                        changed
                    }
                    Err(why) => return link.fail(why).await,
                }
            }
            read = states.changed() => read.is_ok(),
            _ = read_again.tick() => {
                follow.follow(&issues);
                false
            }
        };
        if changed && !awaiting {
            items = follow.changed(&issues);
        }
    }
}
