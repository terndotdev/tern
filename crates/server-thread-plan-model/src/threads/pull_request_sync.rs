//! What the pull request sync (`PullRequestSyncReactor.ts`) decides from the links
//! `tern-server-threads`' `pull_request_sync` reads and the events it follows: which threads a
//! row is and which links they share, the reference a read names, which groups a sweep reads and
//! what a failed, missing or landed read leaves for the next one (`Reads`), whether a read needs
//! the stack too and which siblings a stack makes stale, which layers of a native stack a link
//! still lacks, what a read changes of a link, which links a new link or a thread that settled
//! reads at once, whether a push has a watch's checks answer to clear, when a close command reads
//! its thread's links again, and which events settle a thread sooner. How a snapshot follows its
//! host and how often a group is due are in `pull_request_snapshot`.
//!
//! What reads or writes stays there: the rows, the host's summary and stack, and the commands it
//! dispatches.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use tern_server_projection_model::pull_requests::Key;
use tern_server_projection_model::tool_output::command_indicates_failure;

use super::pull_request_snapshot::{
    Entry, Memory, is_due, next_backoff, same_layer_numbers, snapshot_fields_equal, stacks_equal,
    with_known_mergeability,
};

/// A thread with linked pull requests (`ProjectionThreadPullRequests`).
#[derive(Debug, Clone, PartialEq)]
pub struct LinkedThread {
    pub id: String,
    pub project_id: String,
    pub subagent: bool,
    pub settled: bool,
    pub pull_requests: Vec<Value>,
}

impl LinkedThread {
    /// The thread a projection row's payload holds.
    pub fn read(thread: &Value) -> Self {
        Self {
            id: thread["id"].as_str().unwrap_or_default().to_owned(),
            project_id: thread["projectId"].as_str().unwrap_or_default().to_owned(),
            subagent: thread["lineage"]["relationshipToParent"] == "subagent",
            settled: thread["settledOverride"] == "settled"
                || !thread.get("settledAt").is_none_or(Value::is_null),
            pull_requests: thread["pullRequests"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        }
    }
}

/// `visibleThreadPullRequests` of one link: a dismissed stack layer is a tombstone, not a link.
pub fn visible(link: &Value) -> bool {
    link.get("source").and_then(Value::as_str) != Some("stack-dismissed")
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

/// A group's links: the thread and the link of each.
pub type Group = Vec<(LinkedThread, Value)>;

/// The group of a pull request in a project: one read serves every thread linking it there.
pub fn group_key(project_id: &str, key: &Key) -> String {
    format!("{project_id}\0{}", key.text())
}

/// Where a host's rate limit pauses reads: credentials belong to a project's host.
pub fn pause_key(project_id: &str, key: &Key) -> String {
    format!("{project_id}\0{}", key.host)
}

/// The visible links of `linked` grouped by project and pull request, in the order each group
/// first appears, each group's links in the order of the threads.
pub fn groups(linked: &[LinkedThread]) -> Vec<(String, Group)> {
    let mut groups: Vec<(String, Group)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for thread in linked {
        for link in thread.pull_requests.iter().filter(|link| visible(link)) {
            let Some(key) = Key::of(link) else { continue };
            let group_key = group_key(&thread.project_id, &key);
            let at = *index.entry(group_key.clone()).or_insert_with(|| {
                groups.push((group_key, Vec::new()));
                groups.len() - 1
            });
            groups[at].1.push((thread.clone(), link.clone()));
        }
    }
    groups
}

/// Which groups a sweep reads: every group, or only those asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    All,
    Requested,
}

/// What the sync remembers of its reads between sweeps.
#[derive(Debug, Default, Clone)]
pub struct Reads {
    /// By `group_key`.
    memory: HashMap<String, Memory>,
    /// By `pause_key`: until when the host's rate limit holds.
    paused_until: HashMap<String, f64>,
    /// The keys asked for since the last sweep began.
    pending: HashSet<String>,
}

impl Reads {
    /// `requestSync`: the next sweep reads the pull request, past the cadence.
    pub fn request(&mut self, key: &Key) {
        self.pending.insert(key.text());
    }

    /// Starts a sweep over `groups`: those `scope` names, with every pending request handed to
    /// its groups and the groups no thread links anymore forgotten.
    pub fn begin_sweep(
        &mut self,
        groups: &[(String, Group)],
        scope: Scope,
        now: f64,
    ) -> Vec<(String, Group)> {
        let pending = std::mem::take(&mut self.pending);
        for (group_key, entries) in groups {
            let Some(key) = Key::of(&entries[0].1) else {
                continue;
            };
            if !pending.contains(&key.text()) {
                continue;
            }
            let memory = self.of(group_key);
            memory.requested = true;
            // A new request reads at once; a failure after it backs off further.
            if let Some((_, backoff)) = memory.failed {
                memory.failed = Some((now, backoff));
            }
        }
        let present: HashSet<&String> = groups.iter().map(|(key, _)| key).collect();
        self.memory.retain(|key, _| present.contains(key));
        groups
            .iter()
            .filter(|(group_key, _)| {
                scope == Scope::All
                    || self
                        .memory
                        .get(group_key)
                        .is_some_and(|memory| memory.requested)
            })
            .cloned()
            .collect()
    }

    fn of(&mut self, group_key: &str) -> &mut Memory {
        self.memory.entry(group_key.to_owned()).or_default()
    }

    /// What is remembered of a group, nothing for one never read.
    pub fn memory(&self, group_key: &str) -> Memory {
        self.memory.get(group_key).cloned().unwrap_or_default()
    }

    /// Whether a group is read now: it is due in the sweep that began at `now`, and at `clock` no
    /// rate limit holds for its `pause_key`.
    pub fn ready(
        &self,
        group_key: &str,
        entries: &Group,
        pause_key: &str,
        now: f64,
        clock: f64,
    ) -> bool {
        let flagged: Vec<Entry<'_>> = entries
            .iter()
            .map(|(thread, link)| Entry {
                snapshot: &link["snapshot"],
                unsettled: !thread.settled,
            })
            .collect();
        is_due(&self.memory(group_key), &flagged, now)
            && self.paused_until.get(pause_key).copied().unwrap_or(0.0) <= clock
    }

    /// A group's read failed: a rate limit pauses every read of its `pause_key` until `retry_at`,
    /// never sooner than one already holding; any other failure backs the group off.
    pub fn failed(&mut self, group_key: &str, pause_key: &str, retry_at: Option<f64>, now: f64) {
        if let Some(retry_at) = retry_at {
            let paused = self.paused_until.entry(pause_key.to_owned()).or_insert(0.0);
            *paused = paused.max(retry_at);
        } else {
            let memory = self.of(group_key);
            let backoff = next_backoff(memory.failed.map(|(_, backoff)| backoff));
            memory.failed = Some((now + backoff, backoff));
        }
    }

    /// The host has no such pull request: asking again next sweep will not change it, so the slow
    /// cadence reads it.
    pub fn not_found(&mut self, group_key: &str, now: f64) {
        let memory = self.of(group_key);
        memory.missing = true;
        memory.last_synced_at = Some(now);
        memory.requested = false;
    }

    /// The summary was read; with `needs_stack` the stack is read next.
    pub fn found(&mut self, group_key: &str, needs_stack: bool) {
        let memory = self.of(group_key);
        memory.missing = false;
        if needs_stack {
            memory.retry_stack = false;
        }
    }

    /// The next sweep reads the group with its stack.
    pub fn retry_stack(&mut self, group_key: &str) {
        self.of(group_key).retry_stack = true;
    }

    /// The group's summary, and its stack when it needed one, were read.
    pub fn landed(&mut self, group_key: &str, now: f64) {
        let memory = self.of(group_key);
        memory.last_synced_at = Some(now);
        memory.failed = None;
        memory.requested = false;
    }

    /// Whether any group's host could not find its pull request.
    pub fn any_missing(&self) -> bool {
        self.memory.values().any(|memory| memory.missing)
    }

    /// `requestUnsyncedLinks`: whether a new link of a thread in `project` reads at once, which
    /// it does unless its host could not find it. `None` for a project that was not read.
    pub fn reads_at_once(&self, project: Option<&str>, key: &Key) -> bool {
        !project.is_some_and(|project| {
            self.memory
                .get(&group_key(project, key))
                .is_some_and(|memory| memory.missing)
        })
    }
}

/// Whether a failed summary read says the host has no such pull request.
pub fn is_not_found(tag: &str, reason: Option<&str>) -> bool {
    reason == Some("not-found") || tag == "PullRequestUnavailableError"
}

/// Whether a group's read needs the stack too: it was asked for or still owes one, a link was
/// never synced, or the summary's `fields` or stack number are not the ones a link holds.
pub fn needs_stack(
    memory: &Memory,
    entries: &Group,
    fields: &Map<String, Value>,
    summary_stack: Option<&Value>,
    provider: &str,
) -> bool {
    memory.requested
        || memory.retry_stack
        || entries.iter().any(|(_, link)| {
            let snapshot = &link["snapshot"];
            snapshot.is_null()
                || !snapshot_fields_equal(
                    snapshot,
                    &Value::Object(with_known_mergeability(
                        Some(snapshot),
                        fields.clone(),
                        provider,
                    )),
                )
                || summary_stack.is_some_and(|stack| {
                    link["stack"].get("number").unwrap_or(&Value::Null)
                        != stack.get("number").unwrap_or(&Value::Null)
                })
        })
}

/// Whether the summary alone says there is no stack: it answered none and no link holds one.
pub fn known_unstacked(entries: &Group, summary_stack: Option<&Value>) -> bool {
    summary_stack == Some(&Value::Null) && entries.iter().all(|(_, link)| link["stack"].is_null())
}

/// The other groups whose links hold `fetched`, the stack just read for `group_key`, with other
/// layers, so they read theirs again. Only siblings in the same project: other credentials may
/// never agree. `stacks_read` holds the stacks this sweep read, by group.
pub fn stale_siblings<'a>(
    group_key: &str,
    entries: &Group,
    fetched: &Value,
    groups: &'a [(String, Group)],
    stacks_read: &HashMap<String, Value>,
) -> Vec<&'a str> {
    if fetched.is_null() {
        return Vec::new();
    }
    let (thread, link) = &entries[0];
    let fetched_key = native_stack_key(link, fetched);
    groups
        .iter()
        .filter(|(sibling_key, sibling)| {
            sibling_key != group_key
                && sibling[0].0.project_id == thread.project_id
                && sibling.iter().any(|(_, link)| {
                    let stack = stacks_read.get(sibling_key).unwrap_or(&link["stack"]);
                    !stack.is_null()
                        && native_stack_key(link, stack) == fetched_key
                        && !same_layer_numbers(stack, fetched)
                })
        })
        .map(|(sibling_key, _)| sibling_key.as_str())
        .collect()
}

/// What a read makes of one link: its snapshot's fields and its stack.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkUpdate {
    fields: Map<String, Value>,
    stack: Value,
    /// Whether either differs from what the link holds.
    pub changed: bool,
}

impl LinkUpdate {
    /// The snapshot to commit, read at `synced_at`, and the stack.
    pub fn synced(mut self, synced_at: &str) -> (Value, Value) {
        self.fields.insert("syncedAt".into(), json!(synced_at));
        (Value::Object(self.fields), self.stack)
    }
}

/// `syncEntry`'s update of `link` from the summary's fields and the stack read, `None` when none
/// was, which keeps the link's.
pub fn link_update(
    link: &Value,
    host_fields: &Map<String, Value>,
    fetched: Option<&Value>,
    provider: &str,
) -> LinkUpdate {
    let snapshot = &link["snapshot"];
    let previous = (!snapshot.is_null()).then_some(snapshot);
    let fields = with_known_mergeability(previous, host_fields.clone(), provider);
    let stack = fetched.cloned().unwrap_or_else(|| link["stack"].clone());
    let changed = snapshot.is_null()
        || !snapshot_fields_equal(snapshot, &Value::Object(fields.clone()))
        || !stacks_equal(&link["stack"], &stack);
    LinkUpdate {
        fields,
        stack,
        changed,
    }
}

/// The stack a stack read answered: `None` for an answer that is neither a stack nor none, a
/// native stack otherwise.
pub fn native_stack(answer: Value) -> Option<Value> {
    match answer {
        Value::Null => Some(Value::Null),
        Value::Object(stack) => {
            let mut native = Map::new();
            native.insert("kind".into(), json!("native"));
            native.extend(stack);
            Some(Value::Object(native))
        }
        _ => None,
    }
}

/// `nativeStackKeyOf`: a stack's id is unique only within its repository.
pub fn native_stack_key(link: &Value, stack: &Value) -> String {
    let key = Key::of(link);
    format!(
        "{}/{}#stack:{}",
        key.as_ref().map_or("", |key| key.host.as_str()),
        key.as_ref().map_or("", |key| key.repository.as_str()),
        stack["id"].as_str().unwrap_or_default()
    )
}

/// A layer of a native stack a link's thread does not link yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub key: Key,
    /// What marks the layer linked in this sweep.
    pub dedupe: String,
}

/// `syncEntry`'s layers: those of the stack read for `link` that `thread` neither links nor
/// linked this sweep, each once, in the stack's order. A settled thread gets snapshots, not new
/// links; a dismissed layer is a link, so it is never added again.
pub fn unlinked_layers(
    thread: &LinkedThread,
    link: &Value,
    key: &Key,
    fetched: Option<&Value>,
    linked_this_sweep: &HashSet<String>,
) -> Vec<Layer> {
    if thread.settled {
        return Vec::new();
    }
    let Some(layers) = fetched.and_then(|stack| stack["layers"].as_array()) else {
        return Vec::new();
    };
    let mut unlinked: Vec<Layer> = Vec::new();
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
            || unlinked.iter().any(|layer| layer.dedupe == dedupe)
            || thread
                .pull_requests
                .iter()
                .any(|existing| Key::of(existing).as_ref() == Some(&layer_key))
        {
            continue;
        }
        unlinked.push(Layer {
            key: layer_key,
            dedupe,
        });
    }
    unlinked
}

/// The command that links a stack's `layer`, at `url`, to the thread that links `link`. `id` keeps
/// each sweep's command its own.
pub fn stack_link(thread_id: &str, link: &Value, layer: &Key, url: &str, id: &str) -> Value {
    json!({
        "type": "thread.pull-request.link",
        "commandId": format!("server:pr-stack-link:{thread_id}:{id}"),
        "threadId": thread_id,
        "host": layer.host,
        "repository": link["repository"],
        "number": layer.number,
        "url": url,
        "source": "stack",
    })
}

/// `linkCreatedChangeRequests`' command for a pull request a shell command opened, with an id
/// stable per command, so a repeated settlement cannot relink one the user unlinked.
pub fn created_link(thread_id: &str, item_id: &str, key: &Key, url: &str) -> Value {
    json!({
        "type": "thread.pull-request.link",
        "commandId": format!("server:pr-created-link:{thread_id}:{item_id}:{}", key.text()),
        "threadId": thread_id,
        "host": key.host,
        "repository": key.repository,
        "number": key.number,
        "url": url,
        "source": "created",
    })
}

/// `reopenWatchedChecks`' command id: stable per push, so a repeated settlement clears an answer
/// read since only once.
pub fn checks_reopen_id(thread_id: &str, item_id: &str) -> String {
    format!("server:pr-push-checks:{thread_id}:{item_id}")
}

/// Whether a push has something to clear: a watch of `linked` holds whether its checks run.
pub fn checks_answered(linked: &[LinkedThread]) -> bool {
    linked.iter().any(|thread| {
        thread
            .pull_requests
            .iter()
            .any(|link| link["watch"].get("checksPending").is_some())
    })
}

/// `refreshUnmergedLinks`: the visible links of `linked` whose snapshot is open or closed.
pub fn unmerged_keys(linked: &[LinkedThread]) -> Vec<Key> {
    linked
        .iter()
        .flat_map(|thread| thread.pull_requests.iter().filter(|link| visible(link)))
        .filter(|link| matches!(link["snapshot"]["state"].as_str(), Some("open" | "closed")))
        .filter_map(Key::of)
        .collect()
}

/// `requestUnsyncedLinks`' links: those never synced.
pub fn unsynced(links: &[Value]) -> Vec<&Value> {
    links
        .iter()
        .filter(|link| link["snapshot"].is_null())
        .collect()
}

/// The links a committed `thread.pull-request-synced` names, the dismissed ones left out.
pub fn synced_links(payload: &Value) -> Vec<Value> {
    payload["pullRequests"]
        .as_array()
        .map(|links| links.iter().filter(|link| visible(link)).cloned().collect())
        .unwrap_or_default()
}

/// A shell command an agent ran, as a committed `turn-item.updated` holds it.
#[derive(Debug, Clone, Copy)]
pub struct CommandItem<'a>(&'a Map<String, Value>);

impl<'a> CommandItem<'a> {
    /// The command of a `turn-item.updated` payload, `None` for any other item.
    pub fn read(payload: &'a Value) -> Option<Self> {
        let item = payload.as_object()?;
        (item.get("type").and_then(Value::as_str) == Some("command_execution"))
            .then_some(Self(item))
    }

    fn text(&self, key: &str) -> &'a str {
        self.0.get(key).and_then(Value::as_str).unwrap_or_default()
    }

    pub fn id(&self) -> &'a str {
        self.text("id")
    }

    pub fn input(&self) -> &'a str {
        self.text("input")
    }

    pub fn output(&self) -> &'a str {
        self.text("output")
    }

    fn status(&self) -> Option<&'a str> {
        self.0.get("status").and_then(Value::as_str)
    }

    pub fn active(&self) -> bool {
        work_active(self.status())
    }

    /// Whether the command ended well: some providers report one that failed as completed.
    pub fn succeeded(&self) -> bool {
        self.status() == Some("completed") && !command_indicates_failure(self.0)
    }
}

/// Threads that ran a close command this run, with the ended commands already read for.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct CloseCommands(HashMap<String, HashSet<String>>);

impl CloseCommands {
    /// A close command of `thread_id` started.
    pub fn started(&mut self, thread_id: &str) {
        self.0.entry(thread_id.to_owned()).or_default();
    }

    /// A close command of `thread_id` ended: whether its thread's links are read for it, which
    /// they are once per command.
    pub fn ended(&mut self, thread_id: &str, item_id: &str) -> bool {
        self.0
            .entry(thread_id.to_owned())
            .or_default()
            .insert(item_id.to_owned())
    }

    /// A run of `thread_id` ended: whether a close command ran in it, which a run can stop
    /// before the command reports that it ended. Forgets the thread's commands.
    pub fn run_ended(&mut self, thread_id: &str) -> bool {
        self.0.remove(thread_id).is_some()
    }
}

/// The events the pull request reactors follow.
pub const FOLLOWED: [&str; 5] = [
    "turn-item.updated",
    "run.updated",
    "thread.pull-request-link-updated",
    "thread.pull-request-synced",
    "thread.settled",
];

/// Whether a followed event has settlement check its thread again: upstream's does when the
/// thread's pull requests or a run of it changed, so a merge settles it without waiting out the
/// sweep.
pub fn settles_soon(kind: &str, payload: &Value) -> bool {
    (kind == "run.updated" && terminal_run(payload["status"].as_str()))
        || matches!(
            kind,
            "thread.pull-request-link-updated" | "thread.pull-request-synced"
        )
}
