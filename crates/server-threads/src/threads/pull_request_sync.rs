//! The pull request sync (`PullRequestSyncReactor.ts`): every minute, and at once when a link is
//! new or an agent's command merged, closed, opened or pushed to a pull request, Rust reads each
//! linked pull request's summary from its host and commits what changed as the link's snapshot
//! (`thread.pull-request-link.sync`). Settlement reads those snapshots, so a thread whose pull
//! request merged settles (`settlement`), and the watches read them too (`pull_request_watch`).
//!
//! The GitHub reads run in `tern-server-vcs`; what to read, when, and what to commit is decided
//! in `tern_server_threads_model::threads::pull_request_sync`. It also links the other
//! layers of a native stack, links a pull request an agent opened with `gh pr create`, and makes
//! a push forget whether a watch's checks were running (`thread.pull-request-watch.checks-reopen`).
//!
//! Left out: the state changes upstream's own pull request writes report (`subscribeStateChanges`
//! of `PullRequestService` and `GitManager`), which the minute's sweep stands in for, and the
//! read cache and its invalidation, which the bridge keeps off.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use jiff::Timestamp;
use serde_json::{Map, Value, json};
use tern_server_threads_model::threads::pull_request_snapshot::snapshot_fields;
use tern_server_threads_model::threads::pull_request_sync::{
    CloseCommands, CommandItem, FOLLOWED, Group, Reads, Scope, checks_answered, checks_reopen_id,
    created_link, groups, is_not_found, known_unstacked, link_update, native_stack, needs_stack,
    pause_key, settles_soon, stack_link, stale_siblings, synced_links, unlinked_layers,
    unmerged_keys, unsynced,
};
use tokio::sync::mpsc;

use super::command::{Command, Kind};
use super::thread::iso;
use super::watches::LinkSync;
use super::{Answer, Threads};
use crate::turns::intake::Message;
use tern_server_vcs::pull_requests::{Key, shell};
use tern_server_vcs::source_control::{ReadFailure, SourceControl};

/// How often the full sweep runs (`Schedule.spaced("1 minute")`).
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

pub use tern_server_threads_model::threads::pull_request_sync::{
    LinkedThread, reference, terminal_run,
};

/// `getThreadsWithPullRequests`: the threads not deleted or archived with a link, oldest
/// update first; or one thread, whatever its links.
pub fn linked_threads(
    threads: &Threads,
    thread_id: Option<&str>,
) -> rusqlite::Result<Vec<LinkedThread>> {
    let thread_id = thread_id.map(str::to_owned);
    threads.db().snapshot(|snapshot| {
        let sql = match thread_id {
            Some(_) => {
                "SELECT payload_json FROM orchestration_v2_projection_threads \
                 WHERE deleted_at IS NULL AND thread_id = ?1 AND archived_at IS NULL \
                   AND (CASE WHEN json_valid(payload_json) THEN json_type(payload_json, '$.pullRequests[0]') END) IS NOT NULL \
                 ORDER BY updated_at ASC, thread_id ASC"
            }
            None => {
                "SELECT payload_json FROM orchestration_v2_projection_threads \
                 WHERE deleted_at IS NULL AND archived_at IS NULL AND ?1 IS NULL \
                   AND (CASE WHEN json_valid(payload_json) THEN json_type(payload_json, '$.pullRequests[0]') END) IS NOT NULL \
                 ORDER BY updated_at ASC, thread_id ASC"
            }
        };
        let rows: Vec<String> = snapshot
            .prepare(sql)?
            .query_map([thread_id.as_deref()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows
            .iter()
            .filter_map(|payload| serde_json::from_str::<Value>(payload).ok())
            .map(|thread| LinkedThread::read(&thread))
            .collect())
    })
}

#[derive(Default)]
struct State {
    reads: Reads,
    requested_sweep_queued: bool,
    close_commands: CloseCommands,
}

pub struct PullRequestSync {
    threads: Arc<Threads>,
    source_control: Arc<SourceControl>,
    state: Mutex<State>,
    reported_poison: AtomicBool,
    requests: mpsc::UnboundedSender<()>,
}

fn now_ms() -> f64 {
    Timestamp::now().as_millisecond() as f64
}

impl PullRequestSync {
    /// Starts the sweeps: a full one now and a minute after each ends, and a requested one as
    /// soon as a link asks, one sweep at a time.
    pub fn start(threads: Arc<Threads>, source_control: Arc<SourceControl>) -> Arc<Self> {
        let (requests, mut asked) = mpsc::unbounded_channel();
        let sync = Arc::new(Self {
            threads,
            source_control,
            state: Mutex::default(),
            reported_poison: AtomicBool::new(false),
            requests,
        });
        let worker = sync.clone();
        tokio::spawn(async move {
            let mut next_full = tokio::time::Instant::now();
            loop {
                tokio::select! {
                    () = tokio::time::sleep_until(next_full) => {
                        worker.sweep(Scope::All).await;
                        next_full = tokio::time::Instant::now() + SWEEP_INTERVAL;
                    }
                    request = asked.recv() => {
                        if request.is_none() {
                            return;
                        }
                        {
                            let Ok(mut state) = worker.state() else { return; };
                            state.requested_sweep_queued = false;
                        }
                        worker.sweep(Scope::Requested).await;
                    }
                }
            }
        });
        sync
    }

    /// `requestSync`: reads the pull request on the next requested sweep, past the cadence.
    pub fn request(&self, key: &Key) {
        let Ok(mut state) = self.state() else {
            return;
        };
        state.reads.request(key);
        if state.requested_sweep_queued {
            return;
        }
        state.requested_sweep_queued = true;
        let _ = self.requests.send(());
    }

    fn state(&self) -> Result<MutexGuard<'_, State>, ReadFailure> {
        self.state.lock().map_err(|_| {
            let message = "pull request sync state is poisoned; restart the server to resume sync";
            if !self.reported_poison.swap(true, Ordering::Relaxed) {
                tracing::error!("{message}");
            }
            ReadFailure {
                message: message.to_owned(),
                ..ReadFailure::default()
            }
        })
    }

    async fn read(&self, method: &str, input: Value, options: Value) -> Result<Value, ReadFailure> {
        match self
            .source_control
            .read_pull_request(self.threads.db(), method, input, options)
            .await
        {
            Some(answer) => answer,
            None => Err(ReadFailure {
                message: "tern-server has not started its GitHub client".to_owned(),
                ..ReadFailure::default()
            }),
        }
    }

    async fn sweep(self: &Arc<Self>, scope: Scope) {
        if let Err(error) = self.sweep_once(scope).await {
            tracing::warn!(%error, "pull request sync sweep failed");
        }
    }

    async fn sweep_once(self: &Arc<Self>, scope: Scope) -> Result<(), String> {
        let threads = self.threads.clone();
        let linked = tokio::task::spawn_blocking(move || linked_threads(&threads, None))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        let now = now_ms();
        let now_iso = iso(now as i64);
        let groups = groups(&linked);
        let due = self
            .state()
            .map_err(|failure| failure.message)?
            .reads
            .begin_sweep(&groups, scope, now);
        let mut linked_this_sweep: HashSet<String> = HashSet::new();
        let mut stacks_read: HashMap<String, Value> = HashMap::new();
        for (group_key, entries) in &due {
            let (thread, link) = &entries[0];
            let Some(key) = Key::of(link) else { continue };
            let pause_key = pause_key(&thread.project_id, &key);
            let ready = self
                .state()
                .map_err(|failure| failure.message)?
                .reads
                .ready(group_key, entries, &pause_key, now, now_ms());
            if !ready {
                continue;
            }
            match self
                .sync_group(
                    group_key,
                    entries,
                    &groups,
                    now,
                    &now_iso,
                    &mut linked_this_sweep,
                    &mut stacks_read,
                )
                .await
            {
                Ok(_) => {}
                Err(failure) => {
                    self.state()
                        .map_err(|failure| failure.message)?
                        .reads
                        .failed(group_key, &pause_key, failure.retry_at, now);
                    tracing::warn!(key = %key.text(), reason = %failure.message, "pull request sync skipped");
                }
            }
        }
        Ok(())
    }

    /// `syncGroup`: one summary read for the links to one pull request in one project; whether
    /// any link changed.
    #[allow(clippy::too_many_arguments)]
    async fn sync_group(
        &self,
        group_key: &str,
        entries: &Group,
        groups: &[(String, Group)],
        now: f64,
        now_iso: &str,
        linked_this_sweep: &mut HashSet<String>,
        stacks_read: &mut HashMap<String, Value>,
    ) -> Result<bool, ReadFailure> {
        let (first_thread, first_link) = &entries[0];
        let key = Key::of(first_link)
            .unwrap_or_else(|| tern_server_vcs::pull_requests::normalize_key("", "", 0));
        let reference = reference(&first_thread.project_id, &key, first_link);
        let memory = self.state()?.reads.memory(group_key);
        let summary = match self
            .read(
                "summary",
                reference.clone(),
                json!({ "recoverTransientFailure": false }),
            )
            .await
        {
            Ok(summary) => summary,
            Err(failure) => {
                if is_not_found(&failure.tag, failure.reason.as_deref()) {
                    self.state()?.reads.not_found(group_key, now);
                }
                return Err(failure);
            }
        };
        let provider = summary["provider"].as_str().unwrap_or_default().to_owned();
        let fields = snapshot_fields(&summary);
        let summary_stack = summary.get("stack");
        let needs_stack = needs_stack(&memory, entries, &fields, summary_stack, &provider);
        self.state()?.reads.found(group_key, needs_stack);
        // `None`: no stack read; `Some(stack)`: what the host answered.
        let fetched: Option<Value> = if !needs_stack {
            None
        } else if known_unstacked(entries, summary_stack) {
            Some(Value::Null)
        } else {
            match self
                .read(
                    "stack",
                    reference.clone(),
                    json!({ "includeDetails": false }),
                )
                .await
            {
                Ok(stack) => native_stack(stack),
                Err(failure) if failure.retry_at.is_some() => {
                    self.flag_stack(group_key)?;
                    return Err(failure);
                }
                Err(failure) => {
                    tracing::warn!(key = %key.text(), reason = %failure.message, "pull request stack lookup failed");
                    None
                }
            }
        };
        if needs_stack {
            let Some(fetched) = &fetched else {
                self.flag_stack(group_key)?;
                return Ok(false);
            };
            stacks_read.insert(group_key.to_owned(), fetched.clone());
            for sibling in stale_siblings(group_key, entries, fetched, groups, stacks_read) {
                self.flag_stack(sibling)?;
            }
        }
        self.state()?.reads.landed(group_key, now);
        let mut changed_any = false;
        for (thread, link) in entries {
            match self
                .sync_entry(
                    thread,
                    link,
                    &fields,
                    fetched.as_ref(),
                    &provider,
                    now_iso,
                    linked_this_sweep,
                )
                .await
            {
                Ok(changed) => changed_any |= changed,
                Err(error) => {
                    self.flag_stack(group_key)?;
                    tracing::warn!(thread = %thread.id, key = %key.text(), %error, "pull request sync skipped");
                }
            }
        }
        Ok(changed_any)
    }

    fn flag_stack(&self, group_key: &str) -> Result<(), ReadFailure> {
        self.state()?.reads.retry_stack(group_key);
        Ok(())
    }

    /// `syncEntry`: the stack's other layers linked first, then the snapshot if it changed.
    #[allow(clippy::too_many_arguments)]
    async fn sync_entry(
        &self,
        thread: &LinkedThread,
        link: &Value,
        host_fields: &Map<String, Value>,
        fetched: Option<&Value>,
        provider: &str,
        now_iso: &str,
        linked_this_sweep: &mut HashSet<String>,
    ) -> Result<bool, String> {
        drop(self.state().map_err(|failure| failure.message)?);
        let key = Key::of(link).ok_or("a link without a key")?;
        let update = link_update(link, host_fields, fetched, provider);
        let changed = update.changed;
        for layer in unlinked_layers(thread, link, &key, fetched, linked_this_sweep) {
            let Some(url) = link["url"]
                .as_str()
                .and_then(|url| shell::sibling_url(url, layer.key.number))
            else {
                continue;
            };
            let id = uuid::Uuid::new_v4().to_string();
            let command = stack_link(&thread.id, link, &layer.key, &url, &id);
            self.threads.link_pull_request(&command).await?;
            linked_this_sweep.insert(layer.dedupe);
        }
        if changed {
            let (snapshot, stack) = update.synced(now_iso);
            let command = Command {
                command_id: format!("server:pr-sync:{}:{}", thread.id, uuid::Uuid::new_v4()),
                thread_id: thread.id.clone(),
                kind: Kind::PullRequestLinkSync(Box::new(LinkSync {
                    key,
                    snapshot,
                    stack,
                })),
            };
            self.threads.dispatch_server(command).await?;
        }
        Ok(changed)
    }

    /// Reacts to a committed event as upstream's sync reactor follows the domain events.
    pub async fn react(self: &Arc<Self>, thread_id: &str, kind: &str, payload: &Value) {
        match kind {
            "thread.pull-request-link-updated" => {
                self.request_unsynced(thread_id, std::slice::from_ref(payload))
                    .await
            }
            "thread.pull-request-synced" => {
                self.request_unsynced(thread_id, &synced_links(payload))
                    .await;
            }
            "turn-item.updated" => {
                let Some(item) = CommandItem::read(payload) else {
                    return;
                };
                if item.active() {
                    if shell::is_close_command(item.input()) {
                        let Ok(mut state) = self.state() else {
                            return;
                        };
                        state.close_commands.started(thread_id);
                    }
                    return;
                }
                self.link_created(thread_id, item).await;
                self.reopen_checks(thread_id, item).await;
                if shell::is_close_command(item.input()) {
                    let first = {
                        let Ok(mut state) = self.state() else {
                            return;
                        };
                        state.close_commands.ended(thread_id, item.id())
                    };
                    if first {
                        self.refresh_unmerged(thread_id).await;
                    }
                }
            }
            // Settled threads are not swept, so their links are read once to settle fresh.
            "thread.settled" => self.refresh_unmerged(thread_id).await,
            "run.updated"
                if terminal_run(payload["status"].as_str())
                    && self
                        .state()
                        .is_ok_and(|mut state| state.close_commands.run_ended(thread_id)) =>
            {
                self.refresh_unmerged(thread_id).await;
            }
            _ => {}
        }
    }

    /// `refreshUnmergedLinks`.
    async fn refresh_unmerged(&self, thread_id: &str) {
        let threads = self.threads.clone();
        let id = thread_id.to_owned();
        let Ok(Ok(linked)) =
            tokio::task::spawn_blocking(move || linked_threads(&threads, Some(&id))).await
        else {
            return;
        };
        for key in unmerged_keys(&linked) {
            self.request(&key);
        }
    }

    /// `requestUnsyncedLinks`: a new link reads at once, unless its host could not find it.
    async fn request_unsynced(&self, thread_id: &str, links: &[Value]) {
        let unsynced = unsynced(links);
        if unsynced.is_empty() {
            return;
        }
        let missing_any = {
            let Ok(state) = self.state() else {
                return;
            };
            state.reads.any_missing()
        };
        let project = if missing_any {
            let threads = self.threads.clone();
            let id = thread_id.to_owned();
            tokio::task::spawn_blocking(move || linked_threads(&threads, Some(&id)))
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(|threads| threads.into_iter().next())
                .map(|thread| thread.project_id)
        } else {
            None
        };
        for link in unsynced {
            let Some(key) = Key::of(link) else { continue };
            let reads_at_once = {
                let Ok(state) = self.state() else {
                    return;
                };
                state.reads.reads_at_once(project.as_deref(), &key)
            };
            if reads_at_once {
                self.request(&key);
            }
        }
    }

    /// `linkCreatedChangeRequests`: a pull request an agent opened from a shell is linked as
    /// `link_pull_request` would link it.
    async fn link_created(&self, thread_id: &str, item: CommandItem<'_>) {
        for (key, url) in shell::created_by(item.input(), item.output()) {
            let command = created_link(thread_id, item.id(), &key, &url);
            if let Err(error) = self.threads.link_pull_request(&command).await {
                tracing::warn!(thread_id, %error, "linking a pull request a command created failed");
            }
        }
    }

    /// `reopenWatchedChecks`: a push can start new checks.
    async fn reopen_checks(&self, thread_id: &str, item: CommandItem<'_>) {
        if !shell::is_push_command(item.input()) {
            return;
        }
        let threads = self.threads.clone();
        let id = thread_id.to_owned();
        let Ok(Ok(linked)) =
            tokio::task::spawn_blocking(move || linked_threads(&threads, Some(&id))).await
        else {
            return;
        };
        if !checks_answered(&linked) {
            return;
        }
        let command = Command {
            command_id: checks_reopen_id(thread_id, item.id()),
            thread_id: thread_id.to_owned(),
            kind: Kind::PullRequestWatchChecksReopen,
        };
        if let Err(error) = self.threads.dispatch_server(command).await {
            tracing::warn!(thread_id, %error, "reopening a watch's checks after a push failed");
        }
    }
}

impl Threads {
    /// A command the server sends itself through the dispatch a client's takes, so a wake it
    /// carries is prepared as a message is. `Err` holds the refusal.
    pub(crate) async fn dispatch_server(self: &Arc<Self>, command: Command) -> Result<(), String> {
        match self.dispatch_command(command, None).await {
            Answer::Exit(Ok(_)) => Ok(()),
            Answer::Exit(Err(error)) => Err(error.to_string()),
            Answer::Defect(defect) => Err(defect),
        }
    }

    /// Tells the thread's agent the `notice` ([`super::watches::notice`]), once however often the
    /// same `command_id` is sent. `Err` holds the refusal.
    pub async fn tell(
        self: &Arc<Self>,
        command_id: String,
        thread_id: &str,
        notice: Message,
    ) -> Result<(), String> {
        self.dispatch_server(Command {
            command_id,
            thread_id: thread_id.to_owned(),
            kind: Kind::Message(Box::new(notice)),
        })
        .await
    }
}

/// The followed events committed after `cursor`: their sequence, thread, type and payload.
fn events_after(
    threads: &Threads,
    cursor: i64,
) -> rusqlite::Result<Vec<(i64, String, String, Value)>> {
    threads.db().snapshot(|snapshot| {
        let rows: Vec<(i64, String, String, String)> = snapshot
            .prepare(
                "SELECT sequence, stream_id, event_type, payload_json FROM orchestration_events \
                 WHERE sequence > ?1 AND event_type IN (?2, ?3, ?4, ?5, ?6) ORDER BY sequence",
            )?
            .query_map(
                rusqlite::params![
                    cursor,
                    FOLLOWED[0],
                    FOLLOWED[1],
                    FOLLOWED[2],
                    FOLLOWED[3],
                    FOLLOWED[4]
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows
            .into_iter()
            .map(|(sequence, thread, kind, payload)| {
                let payload = serde_json::from_str(&payload).unwrap_or(Value::Null);
                (sequence, thread, kind, payload)
            })
            .collect())
    })
}

fn last_sequence(threads: &Threads) -> rusqlite::Result<i64> {
    threads.db().snapshot(|snapshot| {
        snapshot.query_row(
            "SELECT COALESCE(MAX(sequence), 0) FROM orchestration_events",
            [],
            |row| row.get(0),
        )
    })
}

impl Threads {
    /// Starts the pull request sync and watches, and feeds them the events committed from now
    /// on, as upstream's reactors follow the domain events.
    pub fn follow_pull_requests(self: &Arc<Self>, source_control: Arc<SourceControl>) {
        let sync = PullRequestSync::start(self.clone(), source_control.clone());
        let watches =
            super::pull_request_watch::PullRequestWatches::start(self.clone(), source_control);
        let threads = self.clone();
        let mut changes = self.db().changes();
        tokio::spawn(async move {
            let reader = threads.clone();
            let Ok(Ok(mut cursor)) =
                tokio::task::spawn_blocking(move || last_sequence(&reader)).await
            else {
                return;
            };
            while changes.changed().await.is_ok() {
                let reader = threads.clone();
                let events = match tokio::task::spawn_blocking(move || {
                    events_after(&reader, cursor)
                })
                .await
                {
                    Ok(Ok(events)) => events,
                    Ok(Err(error)) => {
                        tracing::warn!(%error, "reading events for the pull request reactors failed");
                        continue;
                    }
                    Err(_) => return,
                };
                for (sequence, thread_id, kind, payload) in events {
                    cursor = sequence;
                    watches.react(&thread_id, &kind, &payload);
                    let sync = sync.clone();
                    sync.react(&thread_id, &kind, &payload).await;
                    if settles_soon(&kind, &payload) {
                        threads.settle_soon();
                    }
                }
            }
        });
    }
}
