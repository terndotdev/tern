//! The pull request sync (`PullRequestSyncReactor.ts`): every minute, and at once when a link is
//! new or an agent's command merged, closed, opened or pushed to a pull request, Rust reads each
//! linked pull request's summary from its host and commits what changed as the link's snapshot
//! (`thread.pull-request-link.sync`). Settlement reads those snapshots, so a thread whose pull
//! request merged settles (`settlement`), and the watches read them too (`pull_request_watch`).
//!
//! The reads run upstream's providers in the bridge (`pullRequests.read`); what to read, when, and
//! what to commit is decided here. It also links the other layers of a native stack, links a pull
//! request an agent opened with `gh pr create`, and makes a push forget whether a watch's checks
//! were running (`thread.pull-request-watch.checks-reopen`).
//!
//! Left out: the state changes upstream's own pull request writes report (`subscribeStateChanges`
//! of `PullRequestService` and `GitManager`), which the minute's sweep stands in for, and the
//! read cache and its invalidation, which the bridge keeps off.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::Timestamp;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::command::{Command, Kind};
use super::thread::iso;
use super::watches::LinkSync;
use super::{Answer, Threads};
use tern_server_vcs::pull_requests::sync::{
    Entry, Memory, is_due, next_backoff, same_layer_numbers, snapshot_fields,
    snapshot_fields_equal, stacks_equal, with_known_mergeability,
};
use tern_server_vcs::pull_requests::{Key, shell, visible};
use tern_server_vcs::source_control::{ReadFailure, SourceControl};

/// How often the full sweep runs (`Schedule.spaced("1 minute")`).
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// A thread with linked pull requests (`ProjectionThreadPullRequests`).
#[derive(Debug, Clone)]
pub struct LinkedThread {
    pub id: String,
    pub project_id: String,
    pub subagent: bool,
    pub settled: bool,
    pub pull_requests: Vec<Value>,
}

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
            .map(|thread| LinkedThread {
                id: thread["id"].as_str().unwrap_or_default().to_owned(),
                project_id: thread["projectId"].as_str().unwrap_or_default().to_owned(),
                subagent: thread["lineage"]["relationshipToParent"] == "subagent",
                settled: thread["settledOverride"] == "settled"
                    || !thread.get("settledAt").is_none_or(Value::is_null),
                pull_requests: thread["pullRequests"].as_array().cloned().unwrap_or_default(),
            })
            .collect())
    })
}

/// `isOrchestrationV2WorkActive`.
pub fn work_active(status: Option<&str>) -> bool {
    matches!(status, Some("pending" | "running" | "waiting"))
}

/// `isTerminalRunStatus`.
pub fn terminal_run(status: Option<&str>) -> bool {
    matches!(
        status,
        Some("completed" | "failed" | "cancelled" | "interrupted" | "rolled_back")
    )
}

/// The reference a read names (`PullRequestRef`).
pub fn reference(project_id: &str, key: &Key, link: &Value) -> Value {
    json!({
        "projectId": project_id,
        "host": key.host,
        "repository": link["repository"],
        "number": key.number,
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
    /// Threads that ran a close command this run, with the commands already read for.
    close_commands: HashMap<String, HashSet<String>>,
}

pub struct PullRequestSync {
    threads: Arc<Threads>,
    source_control: Arc<SourceControl>,
    state: Mutex<State>,
    requests: mpsc::UnboundedSender<()>,
}

/// A group's links: the thread and the link of each.
type Group = Vec<(LinkedThread, Value)>;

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
                        worker.state.lock().expect("sync state").requested_sweep_queued = false;
                        worker.sweep(Scope::Requested).await;
                    }
                }
            }
        });
        sync
    }

    /// `requestSync`: reads the pull request on the next requested sweep, past the cadence.
    pub fn request(&self, key: &Key) {
        let mut state = self.state.lock().expect("sync state");
        state.pending.insert(key.text());
        if state.requested_sweep_queued {
            return;
        }
        state.requested_sweep_queued = true;
        let _ = self.requests.send(());
    }

    async fn read(&self, method: &str, input: Value, options: Value) -> Result<Value, ReadFailure> {
        match self
            .source_control
            .read_pull_request(self.threads.db(), method, input, options)
            .await
        {
            Some(answer) => answer,
            None => Err(ReadFailure {
                message: "the provider bridge is not running".to_owned(),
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
        let mut groups: Vec<(String, Group)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        for thread in &linked {
            for link in thread.pull_requests.iter().filter(|link| visible(link)) {
                let Some(key) = Key::of(link) else { continue };
                let group_key = format!("{}\0{}", thread.project_id, key.text());
                let at = *index.entry(group_key.clone()).or_insert_with(|| {
                    groups.push((group_key, Vec::new()));
                    groups.len() - 1
                });
                groups[at].1.push((thread.clone(), link.clone()));
            }
        }
        let due: Vec<(String, Group)> = {
            let mut state = self.state.lock().expect("sync state");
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
            let pause_key = format!("{}\0{}", thread.project_id, key.host);
            let ready = {
                let state = self.state.lock().expect("sync state");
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
                    let mut state = self.state.lock().expect("sync state");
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
            .state
            .lock()
            .expect("sync state")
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
                    let mut state = self.state.lock().expect("sync state");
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
            let mut state = self.state.lock().expect("sync state");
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
                Ok(stack) if stack.is_null() => Some(Value::Null),
                Ok(Value::Object(stack)) => {
                    let mut native = Map::new();
                    native.insert("kind".into(), json!("native"));
                    native.extend(stack);
                    Some(Value::Object(native))
                }
                Ok(_) => None,
                Err(failure) if failure.retry_at.is_some() => {
                    self.flag_stack(group_key);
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
                self.flag_stack(group_key);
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
                        self.flag_stack(sibling_key);
                    }
                }
            }
        }
        {
            let mut state = self.state.lock().expect("sync state");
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
                    self.flag_stack(group_key);
                    tracing::warn!(thread = %thread.id, key = %key.text(), %error, "pull request sync skipped");
                }
            }
        }
        Ok(changed_any)
    }

    fn flag_stack(&self, group_key: &str) {
        self.state
            .lock()
            .expect("sync state")
            .memory
            .entry(group_key.to_owned())
            .or_default()
            .retry_stack = true;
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
        let key = Key::of(link).ok_or("a link without a key")?;
        let snapshot = &link["snapshot"];
        let previous = (!snapshot.is_null()).then_some(snapshot);
        let fields = with_known_mergeability(previous, host_fields.clone(), provider);
        let next_stack = fetched.cloned().unwrap_or_else(|| link["stack"].clone());
        let changed = snapshot.is_null()
            || !snapshot_fields_equal(snapshot, &Value::Object(fields.clone()))
            || !stacks_equal(&link["stack"], &next_stack);
        // Settled threads get snapshots, not new links; a dismissed layer is never added again.
        if !thread.settled
            && let Some(layers) = fetched.and_then(|stack| stack["layers"].as_array())
        {
            for layer in layers {
                let Some(number) = layer["number"].as_u64() else {
                    continue;
                };
                let layer_key = Key {
                    host: key.host.clone(),
                    repository: link["repository"]
                        .as_str()
                        .unwrap_or_default()
                        .to_lowercase(),
                    number,
                };
                let dedupe = format!("{}:{}", thread.id, layer_key.text());
                if linked_this_sweep.contains(&dedupe)
                    || thread
                        .pull_requests
                        .iter()
                        .any(|existing| Key::of(existing).as_ref() == Some(&layer_key))
                {
                    continue;
                }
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
                    "host": layer_key.host,
                    "repository": link["repository"],
                    "number": number,
                    "url": url,
                    "source": "stack",
                });
                self.threads
                    .link_pull_request(&self.source_control, &command)
                    .await?;
                linked_this_sweep.insert(dedupe);
            }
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
                let links: Vec<Value> = payload["pullRequests"]
                    .as_array()
                    .map(|links| links.iter().filter(|link| visible(link)).cloned().collect())
                    .unwrap_or_default();
                self.request_unsynced(thread_id, &links).await;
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
                        self.state
                            .lock()
                            .expect("sync state")
                            .close_commands
                            .entry(thread_id.to_owned())
                            .or_default();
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
                        let mut state = self.state.lock().expect("sync state");
                        let ended = state
                            .close_commands
                            .entry(thread_id.to_owned())
                            .or_default();
                        ended.insert(
                            item.get("id")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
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
                        .state
                        .lock()
                        .expect("sync state")
                        .close_commands
                        .remove(thread_id)
                        .is_some() =>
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
        for thread in linked {
            for link in thread.pull_requests.iter().filter(|link| visible(link)) {
                let state = link["snapshot"]["state"].as_str();
                if (state == Some("open") || state == Some("closed"))
                    && let Some(key) = Key::of(link)
                {
                    self.request(&key);
                }
            }
        }
    }

    /// `requestUnsyncedLinks`: a new link reads at once, unless its host could not find it.
    async fn request_unsynced(&self, thread_id: &str, links: &[Value]) {
        let unsynced: Vec<&Value> = links
            .iter()
            .filter(|link| link["snapshot"].is_null())
            .collect();
        if unsynced.is_empty() {
            return;
        }
        let missing_any = self
            .state
            .lock()
            .expect("sync state")
            .memory
            .values()
            .any(|memory| memory.missing);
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
                let group_key = format!("{project}\0{}", key.text());
                if self
                    .state
                    .lock()
                    .expect("sync state")
                    .memory
                    .get(&group_key)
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
            let command = json!({
                "type": "thread.pull-request.link",
                // Stable per command, so a repeated settlement cannot relink one the user unlinked.
                "commandId": format!("server:pr-created-link:{thread_id}:{item_id}:{}", key.text()),
                "threadId": thread_id,
                "host": key.host,
                "repository": key.repository,
                "number": key.number,
                "url": url,
                "source": "created",
            });
            if let Err(error) = self
                .threads
                .link_pull_request(&self.source_control, &command)
                .await
            {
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
        let answered = linked.iter().any(|thread| {
            thread
                .pull_requests
                .iter()
                .any(|link| link["watch"].get("checksPending").is_some())
        });
        if !answered {
            return;
        }
        let item_id = item.get("id").and_then(Value::as_str).unwrap_or_default();
        let command = Command {
            // Stable per command, so a repeated settlement clears an answer read since only once.
            command_id: format!("server:pr-push-checks:{thread_id}:{item_id}"),
            thread_id: thread_id.to_owned(),
            kind: Kind::PullRequestWatchChecksReopen,
        };
        if let Err(error) = self.threads.dispatch_server(command).await {
            tracing::warn!(thread_id, %error, "reopening a watch's checks after a push failed");
        }
    }
}

/// `nativeStackKeyOf`: a stack's id is unique only within its repository.
fn native_stack_key(link: &Value, stack: &Value) -> String {
    let key = Key::of(link);
    format!(
        "{}/{}#stack:{}",
        key.as_ref().map_or("", |key| key.host.as_str()),
        key.as_ref().map_or("", |key| key.repository.as_str()),
        stack["id"].as_str().unwrap_or_default()
    )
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

    /// `thread.pull-request.link`, decided with the bridge's source control definitions as the
    /// agents' link is (`pull_requests`).
    pub(crate) async fn link_pull_request(
        self: &Arc<Self>,
        source_control: &Arc<SourceControl>,
        command: &Value,
    ) -> Result<(), String> {
        let Some(link) = super::pull_requests::Link::read(command) else {
            return Err("a link command that does not decode".to_owned());
        };
        let (db, source_control) = (self.db().clone(), source_control.clone());
        let committed = tokio::task::spawn_blocking(move || {
            let ask = |request: Value| match source_control
                .request_blocking("threadPullRequests.link", request)
            {
                Some(Ok(answer)) => Ok(answer),
                Some(Err(error)) => Err(error.to_string()),
                None => Err("the provider bridge is not running".to_owned()),
            };
            db.write(|transaction| super::pull_requests::commit(transaction, &link, &ask))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        committed?;
        Ok(())
    }
}

/// The events the pull request reactors follow.
const FOLLOWED: [&str; 5] = [
    "turn-item.updated",
    "run.updated",
    "thread.pull-request-link-updated",
    "thread.pull-request-synced",
    "thread.settled",
];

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
                    // Upstream's settlement checks a thread again when its pull requests or a
                    // run of it changed, so a merge settles it without waiting out the sweep.
                    let ended_run =
                        kind == "run.updated" && terminal_run(payload["status"].as_str());
                    if ended_run
                        || matches!(
                            kind.as_str(),
                            "thread.pull-request-link-updated" | "thread.pull-request-synced"
                        )
                    {
                        threads.settle_soon();
                    }
                }
            }
        });
    }
}
