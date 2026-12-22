//! The pull request sync (`PullRequestSyncReactor.ts`): every minute, and at once when a link is
//! new or an agent's command merged, closed, opened or pushed to a pull request, Rust reads each
//! linked pull request's summary from its host and commits what changed as the link's snapshot
//! (`thread.pull-request-link.sync`). Settlement reads those snapshots, so a thread whose pull
//! request merged settles (`settlement`), and the watches read them too (`pull_request_watch`).
//!
//! The GitHub reads run in `tern-server-vcs`; what to read, when, and what to commit is decided
//! here and in `tern_server_threads_model::threads::pull_request_sync`. It also links the other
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
use tern_server_threads_model::threads::pull_request_snapshot::{
    Entry, Memory, is_due, next_backoff, same_layer_numbers, snapshot_fields,
    snapshot_fields_equal, stacks_equal, with_known_mergeability,
};
use tern_server_threads_model::threads::pull_request_sync::{
    CloseCommands, FOLLOWED, Group, checks_answered, checks_reopen_id, created_link, group_key,
    groups, native_stack, native_stack_key, pause_key, settles_soon, synced_links, unlinked_layers,
    unmerged_keys, unsynced,
};
use tokio::sync::mpsc;

use super::command::{Command, Kind};
use super::thread::iso;
use super::watches::LinkSync;
use super::{Answer, Threads};
use tern_server_vcs::pull_requests::{Key, shell};
use tern_server_vcs::source_control::{ReadFailure, SourceControl};

/// How often the full sweep runs (`Schedule.spaced("1 minute")`).
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

pub use tern_server_threads_model::threads::pull_request_sync::{
    LinkedThread, reference, terminal_run, work_active,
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scope {
    All,
    Requested,
}

#[derive(Default)]
struct State {
    memory: HashMap<String, Memory>,
    /// By project and host, since credentials belong to a project's host.
    paused_until: HashMap<String, f64>,
    /// Keys asked for since the last sweep began.
    pending: HashSet<String>,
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
        state.pending.insert(key.text());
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
        let due: Vec<(String, Group)> = {
            let mut state = self.state().map_err(|failure| failure.message)?;
            let pending = std::mem::take(&mut state.pending);
            for (group_key, entries) in &groups {
                let Some(key) = Key::of(&entries[0].1) else {
                    continue;
                };
                if !pending.contains(&key.text()) {
                    continue;
                }
                let memory = state.memory.entry(group_key.clone()).or_default();
                memory.requested = true;
                // A new request reads at once; a failure after it backs off further.
                if let Some((_, backoff)) = memory.failed {
                    memory.failed = Some((now, backoff));
                }
            }
            let present: HashSet<&String> = groups.iter().map(|(key, _)| key).collect();
            state.memory.retain(|key, _| present.contains(key));
            groups
                .iter()
                .filter(|(group_key, _)| {
                    scope == Scope::All
                        || state
                            .memory
                            .get(group_key)
                            .is_some_and(|memory| memory.requested)
                })
                .cloned()
                .collect()
        };
        let mut linked_this_sweep: HashSet<String> = HashSet::new();
        let mut stacks_read: HashMap<String, Value> = HashMap::new();
        for (group_key, entries) in &due {
            let (thread, link) = &entries[0];
            let Some(key) = Key::of(link) else { continue };
            let pause_key = pause_key(&thread.project_id, &key);
            let ready = {
                let state = self.state().map_err(|failure| failure.message)?;
                let memory = state.memory.get(group_key).cloned().unwrap_or_default();
                let flagged: Vec<Entry<'_>> = entries
                    .iter()
                    .map(|(thread, link)| Entry {
                        snapshot: &link["snapshot"],
                        unsettled: !thread.settled,
                    })
                    .collect();
                is_due(&memory, &flagged, now)
                    && state.paused_until.get(&pause_key).copied().unwrap_or(0.0) <= now_ms()
            };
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
                    let mut state = self.state().map_err(|failure| failure.message)?;
                    if let Some(retry_at) = failure.retry_at {
                        let paused = state.paused_until.entry(pause_key).or_insert(0.0);
                        *paused = paused.max(retry_at);
                    } else {
                        let memory = state.memory.entry(group_key.clone()).or_default();
                        let backoff = next_backoff(memory.failed.map(|(_, backoff)| backoff));
                        memory.failed = Some((now + backoff, backoff));
                    }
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
        let memory = self
            .state()?
            .memory
            .get(group_key)
            .cloned()
            .unwrap_or_default();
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
                if failure.reason.as_deref() == Some("not-found")
                    || failure.tag == "PullRequestUnavailableError"
                {
                    // Asking again next sweep will not change it: the slow cadence reads it.
                    let mut state = self.state()?;
                    let memory = state.memory.entry(group_key.to_owned()).or_default();
                    memory.missing = true;
                    memory.last_synced_at = Some(now);
                    memory.requested = false;
                }
                return Err(failure);
            }
        };
        let provider = summary["provider"].as_str().unwrap_or_default().to_owned();
        let fields = snapshot_fields(&summary);
        let summary_stack = summary.get("stack");
        let needs_stack = memory.requested
            || memory.retry_stack
            || entries.iter().any(|(_, link)| {
                let snapshot = &link["snapshot"];
                snapshot.is_null()
                    || !snapshot_fields_equal(
                        snapshot,
                        &Value::Object(with_known_mergeability(
                            Some(snapshot),
                            fields.clone(),
                            &provider,
                        )),
                    )
                    || summary_stack.is_some_and(|stack| {
                        link["stack"].get("number").unwrap_or(&Value::Null)
                            != stack.get("number").unwrap_or(&Value::Null)
                    })
            });
        let known_unstacked = summary_stack == Some(&Value::Null)
            && entries.iter().all(|(_, link)| link["stack"].is_null());
        {
            let mut state = self.state()?;
            let memory = state.memory.entry(group_key.to_owned()).or_default();
            memory.missing = false;
            if needs_stack {
                memory.retry_stack = false;
            }
        }
        // `None`: no stack read; `Some(stack)`: what the host answered.
        let fetched: Option<Value> = if !needs_stack {
            None
        } else if known_unstacked {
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
            // Only siblings in the same project: other credentials may never agree.
            if !fetched.is_null() {
                let fetched_key = native_stack_key(first_link, fetched);
                for (sibling_key, sibling) in groups {
                    if sibling_key == group_key
                        || sibling[0].0.project_id != first_thread.project_id
                    {
                        continue;
                    }
                    let read_now = stacks_read.get(sibling_key);
                    let stale = sibling.iter().any(|(_, link)| {
                        let stack = read_now.unwrap_or(&link["stack"]);
                        !stack.is_null()
                            && native_stack_key(link, stack) == fetched_key
                            && !same_layer_numbers(stack, fetched)
                    });
                    if stale {
                        self.flag_stack(sibling_key)?;
                    }
                }
            }
        }
        {
            let mut state = self.state()?;
            let memory = state.memory.entry(group_key.to_owned()).or_default();
            memory.last_synced_at = Some(now);
            memory.failed = None;
            memory.requested = false;
        }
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
        self.state()?
            .memory
            .entry(group_key.to_owned())
            .or_default()
            .retry_stack = true;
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
        let snapshot = &link["snapshot"];
        let previous = (!snapshot.is_null()).then_some(snapshot);
        let fields = with_known_mergeability(previous, host_fields.clone(), provider);
        let next_stack = fetched.cloned().unwrap_or_else(|| link["stack"].clone());
        let changed = snapshot.is_null()
            || !snapshot_fields_equal(snapshot, &Value::Object(fields.clone()))
            || !stacks_equal(&link["stack"], &next_stack);
        for layer in unlinked_layers(thread, link, &key, fetched, linked_this_sweep) {
            let number = layer.key.number;
            let Some(url) = link["url"]
                .as_str()
                .and_then(|url| shell::sibling_url(url, number))
            else {
                continue;
            };
            let command = json!({
                "type": "thread.pull-request.link",
                "commandId": format!("server:pr-stack-link:{}:{}", thread.id, uuid::Uuid::new_v4()),
                "threadId": thread.id,
                "host": layer.key.host,
                "repository": link["repository"],
                "number": number,
                "url": url,
                "source": "stack",
            });
            self.threads.link_pull_request(&command).await?;
            linked_this_sweep.insert(layer.dedupe);
        }
        if changed {
            let mut snapshot = fields;
            snapshot.insert("syncedAt".into(), json!(now_iso));
            let command = Command {
                command_id: format!("server:pr-sync:{}:{}", thread.id, uuid::Uuid::new_v4()),
                thread_id: thread.id.clone(),
                kind: Kind::PullRequestLinkSync(Box::new(LinkSync {
                    key,
                    snapshot: Value::Object(snapshot),
                    stack: next_stack,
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
                let Some(item) = payload.as_object() else {
                    return;
                };
                if item.get("type").and_then(Value::as_str) != Some("command_execution") {
                    return;
                }
                let active = work_active(item.get("status").and_then(Value::as_str));
                if active {
                    if shell::is_close_command(
                        item.get("input")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    ) {
                        let Ok(mut state) = self.state() else {
                            return;
                        };
                        state.close_commands.started(thread_id);
                    }
                    return;
                }
                self.link_created(thread_id, item).await;
                self.reopen_checks(thread_id, item).await;
                let input = item
                    .get("input")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if shell::is_close_command(input) {
                    let first = {
                        let Ok(mut state) = self.state() else {
                            return;
                        };
                        state.close_commands.ended(
                            thread_id,
                            item.get("id").and_then(Value::as_str).unwrap_or_default(),
                        )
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
            state.memory.values().any(|memory| memory.missing)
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
            if let Some(project) = &project {
                let Ok(state) = self.state() else {
                    return;
                };
                if state
                    .memory
                    .get(&group_key(project, &key))
                    .is_some_and(|memory| memory.missing)
                {
                    continue;
                }
            }
            self.request(&key);
        }
    }

    /// `linkCreatedChangeRequests`: a pull request an agent opened from a shell is linked as
    /// `link_pull_request` would link it.
    async fn link_created(&self, thread_id: &str, item: &Map<String, Value>) {
        let input = item
            .get("input")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let output = item
            .get("output")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let item_id = item.get("id").and_then(Value::as_str).unwrap_or_default();
        for (key, url) in shell::created_by(input, output) {
            let command = created_link(thread_id, item_id, &key, &url);
            if let Err(error) = self.threads.link_pull_request(&command).await {
                tracing::warn!(thread_id, %error, "linking a pull request a command created failed");
            }
        }
    }

    /// `reopenWatchedChecks`: a push can start new checks.
    async fn reopen_checks(&self, thread_id: &str, item: &Map<String, Value>) {
        let input = item
            .get("input")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !shell::is_push_command(input) {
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
        let item_id = item.get("id").and_then(Value::as_str).unwrap_or_default();
        let command = Command {
            command_id: checks_reopen_id(thread_id, item_id),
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
