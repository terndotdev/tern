//! `orchestration.subscribeShell` (`subscribeOrchestrationV2Shell` in `ws.ts`): the snapshot or
//! a resume, the completion marker, then an update per committed event and each enrichment
//! refresh, one chunk at a time as the client acknowledges them.
//!
//! The stream reads a [`Feed`], own mode's database. Where Rust cannot answer exactly, the
//! stream [`Stop`]s, and its [`Link`] ends the call with upstream's error for the reason
//! (`own::shell::stream_end`). The payload it reads, whether a resume can be replayed, the
//! project shells it sends and why it stops are `tern-server-projection-model`'s `shell::stream`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{broadcast, mpsc};

use super::events::{self, Aggregate, Event};
use super::items::{self, Buffer, Dedupe, ProjectShell, Skip};
use super::project::{self, Project};
use super::rows::{self, Filter, Location};
use crate::enrich::{Available, Change, Enrichment};
use tern_server_projection_model::shell::stream::{
    can_resume, found_identities, known_shells, refreshed,
};
use tern_server_store::db::Database;
use tern_server_store::work::awaited;
use tern_server_store::{ReadError, Snapshot, Source};

pub use tern_server_projection_model::shell::stream::{Input, Stop};

/// `Stream.groupedWithin(64, Duration.millis(25))` over enrichment changes.
const REFRESH_GROUP: usize = 64;
const REFRESH_WINDOW: Duration = Duration::from_millis(25);

type Read<T> = Result<T, Stop>;

/// What the stream reads and follows.
pub trait Feed: Source + Clone {
    type Commits: Commits;

    /// Commits from now on.
    fn commits(&self) -> Self::Commits;
}

/// Learns of commits.
pub trait Commits: Send + 'static {
    /// Waits for the next commit: `false` once the feed stops reading.
    fn next(&mut self) -> impl Future<Output = bool> + Send;
}

impl Feed for Arc<Database> {
    type Commits = tokio::sync::watch::Receiver<u64>;

    fn commits(&self) -> Self::Commits {
        self.changes()
    }
}

impl Commits for tokio::sync::watch::Receiver<u64> {
    async fn next(&mut self) -> bool {
        self.changed().await.is_ok()
    }
}

/// How the stream begins.
#[derive(Debug)]
pub enum Start {
    /// The chunks to send before the live tail, which follows events after `cursor`.
    Items {
        chunks: Vec<Vec<Value>>,
        cursor: i64,
        subagents: HashSet<String>,
    },
    /// The resume cannot be replayed and the client asked for `snapshot-required`; the stream
    /// ends after it.
    Required,
}

/// Reads how the stream begins, in one transaction.
pub fn start(
    snapshot: &Snapshot<'_>,
    enrichment: &Enrichment,
    input: &Input,
) -> rusqlite::Result<Read<Start>> {
    let marker = || {
        input
            .request_completion_marker
            .then(|| vec![items::synchronized()])
    };
    if let Some(after) = input.after_sequence {
        let high = rows::application_sequence(snapshot)?;
        if can_resume(
            after,
            high,
            || events::pruned_through(snapshot),
            || events::replay_payload_bytes(snapshot, after, high),
        )? {
            return resume(snapshot, enrichment, input, after, high, marker());
        }
        if input.http_snapshot_fallback {
            return Ok(Ok(Start::Required));
        }
    }
    let threads = match super::threads(
        snapshot,
        &Filter {
            thread_id: None,
            location: Location::Active,
            thread_ids: None,
            include_deleted: false,
        },
    )? {
        Ok(threads) => threads.threads,
        Err(why) => return Ok(Err(why.into())),
    };
    let projects = match super::projects(snapshot)? {
        Ok(projects) => projects,
        Err(why) => return Ok(Err(why.into())),
    };
    let sequence = rows::application_sequence(snapshot)?;
    let (shells, resolved) = match enrich(enrichment, &projects) {
        Ok(enriched) => enriched,
        Err(why) => return Ok(Err(why)),
    };
    let subagents = items::subagents(&threads);
    let mut chunks = vec![items::initial(sequence, threads, &shells, &resolved)];
    chunks.extend(marker());
    Ok(Ok(Start::Items {
        chunks,
        cursor: sequence,
        subagents,
    }))
}

/// A resume: the marked projects snapshot, the replayed updates, then the marker.
fn resume(
    snapshot: &Snapshot<'_>,
    enrichment: &Enrichment,
    input: &Input,
    after: i64,
    high: i64,
    marker: Option<Vec<Value>>,
) -> rusqlite::Result<Read<Start>> {
    let mut subagents: HashSet<String> = events::active_subagents(snapshot)?.into_iter().collect();
    let projects = match super::projects(snapshot)? {
        Ok(projects) => projects,
        Err(why) => return Ok(Err(why.into())),
    };
    let (shells, resolved) = match enrich(enrichment, &projects) {
        Ok(enriched) => enriched,
        Err(why) => return Ok(Err(why)),
    };
    let mut chunks = Vec::new();
    let initial = items::resumed(
        high,
        &shells,
        &resolved,
        input.known_project_identities.as_deref(),
    );
    if !initial.is_empty() {
        chunks.push(initial);
    }
    // The replay skips unchanged shells on its own, as its own `toShellStream` does.
    let mut skip = Skip::default();
    let mut cursor = after;
    while cursor < high {
        let page = events::read(snapshot, cursor, high)?;
        let Some(last) = page.last() else { break };
        cursor = last.sequence;
        let kept: Vec<Event> = page
            .into_iter()
            .filter(|event| items::publish(event, &mut subagents))
            .collect();
        match group(snapshot, enrichment, &kept)? {
            Ok(items) => {
                let now = Instant::now();
                let items: Vec<Value> = items
                    .into_iter()
                    .filter(|item| skip.keep(item, now))
                    .collect();
                if !items.is_empty() {
                    chunks.push(items);
                }
            }
            Err(why) => return Ok(Err(why)),
        }
    }
    chunks.extend(marker);
    Ok(Ok(Start::Items {
        chunks,
        cursor: high,
        subagents,
    }))
}

/// The project shells with what enrichment has for each (`known_shells`).
fn enrich(enrichment: &Enrichment, projects: &[Project]) -> Read<(Vec<ProjectShell>, Vec<String>)> {
    // Every root is asked for before any answer decides the read, as upstream asks for each.
    let available = projects
        .iter()
        .map(|project| enrichment.get_available(&project.workspace_root))
        .collect();
    known_shells(projects, available)
}

/// `projectShellItems`: the items of one group of events, each aggregate read once.
pub fn group(
    snapshot: &Snapshot<'_>,
    enrichment: &Enrichment,
    events: &[Event],
) -> rusqlite::Result<Read<Vec<Value>>> {
    let coalesced = items::coalesce(events);
    let thread_ids: Vec<String> = coalesced
        .iter()
        .filter_map(|event| match &event.aggregate {
            Aggregate::Thread(id) => Some(id.clone()),
            Aggregate::Project(_) => None,
        })
        .collect();
    let mut shells: HashMap<String, Value> = HashMap::new();
    if !thread_ids.is_empty() {
        let threads = match super::threads(
            snapshot,
            &Filter {
                thread_id: None,
                location: Location::Any,
                thread_ids: Some(&thread_ids),
                include_deleted: false,
            },
        )? {
            Ok(threads) => threads,
            Err(why) => return Ok(Err(why.into())),
        };
        for shell in threads.threads.into_iter().chain(threads.archived_threads) {
            if let Some(id) = shell["id"].as_str() {
                shells.insert(id.to_owned(), shell);
            }
        }
    }
    let mut out = Vec::with_capacity(coalesced.len());
    for event in coalesced {
        let item = match &event.aggregate {
            Aggregate::Thread(id) => items::thread_item(event.sequence, id, shells.remove(id)),
            Aggregate::Project(id) if event.event_type == "project.deleted" => {
                items::project_removed(event.sequence, id)
            }
            Aggregate::Project(id) => match project::row(snapshot, id)? {
                None => items::project_removed(event.sequence, id),
                Some(row) => {
                    let project = match project::read(&row) {
                        Ok(project) => project,
                        Err(why) => return Ok(Err(why.into())),
                    };
                    match enrichment.get_available(&project.workspace_root) {
                        Available::Known { identity, .. } => {
                            items::project_updated(event.sequence, project.shell(&identity))
                        }
                        Available::Unsure => return Ok(Err(Stop::Enrichment)),
                    }
                }
            },
        };
        out.push(item);
    }
    Ok(Ok(out))
}

/// The enrichment refresh for a group of finished lookups.
pub fn refresh(snapshot: &Snapshot<'_>, changes: &[Change]) -> rusqlite::Result<Read<Value>> {
    let identities = match found_identities(changes) {
        Ok(identities) => identities,
        Err(why) => return Ok(Err(why)),
    };
    let sequence = rows::application_sequence(snapshot)?;
    let projects = match super::projects(snapshot)? {
        Ok(projects) => projects,
        Err(why) => return Ok(Err(why.into())),
    };
    Ok(Ok(refreshed(sequence, &projects, changes, &identities)))
}

/// What the live tail keeps between reads.
pub struct Follow {
    /// The last event read.
    pub cursor: i64,
    pub subagents: HashSet<String>,
    skip: Skip,
}

impl Follow {
    pub fn new(cursor: i64, subagents: HashSet<String>) -> Self {
        Self {
            cursor,
            subagents,
            skip: Skip::default(),
        }
    }

    /// The items of the next page of events, read at `now`, and whether a full page leaves more
    /// to read. A thread is left out while it is as it was sent a moment before `now` ([`Skip`]).
    pub fn next(
        &mut self,
        snapshot: &Snapshot<'_>,
        enrichment: &Enrichment,
        now: Instant,
    ) -> rusqlite::Result<Read<(Vec<Value>, bool)>> {
        let page = events::read(snapshot, self.cursor, i64::MAX)?;
        let Some(last) = page.last() else {
            return Ok(Ok((Vec::new(), false)));
        };
        let cursor = last.sequence;
        let more = page.len() == events::PAGE;
        let kept: Vec<Event> = page
            .into_iter()
            .filter(|event| items::publish(event, &mut self.subagents))
            .collect();
        let items = match group(snapshot, enrichment, &kept)? {
            Ok(items) => items,
            Err(why) => return Ok(Err(why)),
        };
        self.cursor = cursor;
        let items = items
            .into_iter()
            .filter(|item| self.skip.keep(item, now))
            .collect();
        Ok(Ok((items, more)))
    }
}

/// Where the stream's messages go.
pub trait Link: Send + Sync + 'static {
    /// Sends a chunk of items to the client.
    fn chunk(&self, values: Vec<Value>) -> impl Future<Output = ()> + Send;
    /// Ends the call with success.
    fn finish(&self) -> impl Future<Output = ()> + Send;
    /// Ends the call for `why`, once chunks were sent (`streaming`) or before. Rust sends
    /// nothing more for it.
    fn stop(&self, why: Stop, streaming: bool) -> impl Future<Output = ()> + Send;
}

fn interrupted(error: tokio::task::JoinError) -> Stop {
    tracing::warn!(
        cancelled = error.is_cancelled(),
        "Shell read interrupted. Reconnect to reload the shell."
    );
    Stop::Store
}

/// Runs the stream until the client interrupts it, the socket closes, or it stops.
pub async fn run<F: Feed>(
    link: impl Link,
    mut acks: mpsc::UnboundedReceiver<()>,
    store: F,
    enrichment: Enrichment,
    payload: Value,
) {
    let Some(input) = Input::read(&payload) else {
        return link.stop(Stop::Input, false).await;
    };
    // Subscribed before the snapshot is read, so no lookup that finishes meanwhile is missed.
    let mut changes = enrichment.changes();
    let mut commits = store.commits();
    let begun = {
        let (store, enrichment, input) = (store.clone(), enrichment.clone(), input.clone());
        tokio::task::spawn_blocking(move || {
            match awaited(|| store.view(|snapshot| start(snapshot, &enrichment, &input))) {
                Ok(read) => read,
                Err(ReadError::Sqlite(_)) => Err(Stop::Store),
            }
        })
        .await
    };
    let (chunks, cursor, subagents) = match begun {
        Ok(Ok(Start::Items {
            chunks,
            cursor,
            subagents,
        })) => (chunks, cursor, subagents),
        Ok(Ok(Start::Required)) => {
            link.chunk(vec![items::snapshot_required()]).await;
            if acks.recv().await.is_some() {
                link.finish().await;
            }
            return;
        }
        Ok(Err(why)) => {
            tracing::debug!(?why, "shell stream stopped before its first chunk");
            return link.stop(why, false).await;
        }
        Err(error) => return link.stop(interrupted(error), false).await,
    };

    let mut dedupe = Dedupe::default();
    let mut send = async |values: Vec<Value>, link: &_| -> bool {
        let values: Vec<Value> = values
            .into_iter()
            .filter(|item| dedupe.keep(item))
            .collect();
        if values.is_empty() {
            return false;
        }
        Link::chunk(link, values).await;
        true
    };
    for chunk in chunks {
        if send(chunk, &link).await && acks.recv().await.is_none() {
            return;
        }
    }

    let mut follow = Some(Follow::new(cursor, subagents));
    let mut buffer = Buffer::default();
    let mut refreshes: Vec<Value> = Vec::new();
    // Every event through here is in a chunk the client has.
    let mut delivered = cursor;
    let mut awaiting = false;
    let mut stop: Option<Stop> = None;
    let mut catch_up = true;
    loop {
        if !awaiting {
            if let Some(why) = stop.take() {
                tracing::debug!(?why, after = delivered, "shell stream stopped");
                return link.stop(why, true).await;
            }
            if !buffer.is_empty() {
                delivered = follow.as_ref().map_or(delivered, |follow| follow.cursor);
                awaiting = send(buffer.take(), &link).await;
                continue;
            }
            if !refreshes.is_empty() {
                awaiting = send(std::mem::take(&mut refreshes), &link).await;
                continue;
            }
        }
        if catch_up && stop.is_none() {
            // Read until caught up, a page at a time so no read transaction runs long.
            let Some(mut current) = follow.take() else {
                stop = Some(Stop::Store);
                continue;
            };
            let (store, enrichment) = (store.clone(), enrichment.clone());
            let result = tokio::task::spawn_blocking(move || {
                let read =
                    store.view(|snapshot| current.next(snapshot, &enrichment, Instant::now()));
                (current, read)
            })
            .await;
            let (current, read) = match result {
                Ok(result) => result,
                Err(error) => {
                    // End after any outstanding ack, just like a failed store read.
                    stop = Some(interrupted(error));
                    continue;
                }
            };
            follow = Some(current);
            match read {
                Ok(Ok((items, more))) => {
                    catch_up = more;
                    for item in items {
                        if buffer.push(item).is_err() {
                            stop = Some(Stop::Overflow);
                            break;
                        }
                    }
                }
                Ok(Err(why)) => stop = Some(why),
                Err(ReadError::Sqlite(_)) => stop = Some(Stop::Store),
            }
            if stop.is_some() {
                buffer = Buffer::default();
            }
            continue;
        }
        tokio::select! {
            ack = acks.recv(), if awaiting => {
                if ack.is_none() {
                    return;
                }
                awaiting = false;
                buffer.acknowledged();
            }
            open = commits.next(), if stop.is_none() => {
                if open {
                    catch_up = true;
                } else {
                    stop = Some(Stop::Store);
                    buffer = Buffer::default();
                }
            }
            change = changes.recv(), if stop.is_none() => {
                let mut group = match change {
                    Ok(change) => vec![change],
                    // Upstream's own subscription drops missed lookups unseen.
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                let window = tokio::time::sleep(REFRESH_WINDOW);
                tokio::pin!(window);
                while group.len() < REFRESH_GROUP {
                    tokio::select! {
                        () = &mut window => break,
                        next = changes.recv() => match next {
                            Ok(change) => group.push(change),
                            Err(_) => break,
                        },
                    }
                }
                let store = store.clone();
                let read = tokio::task::spawn_blocking(move || {
                    store.view(|snapshot| refresh(snapshot, &group))
                })
                .await;
                match read {
                    Ok(Ok(Ok(item))) => refreshes.push(item),
                    Ok(Ok(Err(why))) => stop = Some(why),
                    Ok(Err(ReadError::Sqlite(_))) => stop = Some(Stop::Store),
                    Err(error) => stop = Some(interrupted(error)),
                }
                if stop.is_some() {
                    buffer = Buffer::default();
                }
            }
        }
    }
}
