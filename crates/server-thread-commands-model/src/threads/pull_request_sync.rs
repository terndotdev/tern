//! What the pull request sync (`PullRequestSyncReactor.ts`) decides from the links
//! `tern-server-threads`' `pull_request_sync` reads and the events it follows: which threads a
//! row is and which links they share, the reference a read names, which layers of a native stack
//! a link still lacks, which links a new link or a thread that settled reads at once, whether a
//! push has a watch's checks answer to clear, when a close command reads its thread's links
//! again, and which events settle a thread sooner.
//!
//! What reads or writes stays there: the rows, the host's summary and stack, when each group is
//! due (`tern_server_vcs::pull_requests::sync`) and the commands it dispatches.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use tern_server_projection_model::pull_requests::Key;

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
