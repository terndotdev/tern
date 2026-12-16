//! The shell stream's items and the per-subscriber rules upstream applies to them
//! (`orchestration-v2/ShellStream.ts`, `subscribeOrchestrationV2Shell` in `ws.ts`): the
//! subagent transcript filter, coalescing per aggregate, skipping unchanged thread shells,
//! keeping only the latest item per key until the client acknowledges, and dropping repeated
//! enrichment refreshes.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::SCHEMA_VERSION;
use super::events::{Aggregate, Event};

/// `UNCHANGED_THREAD_SHELL_RESEND_MS`.
const RESEND_UNCHANGED: Duration = Duration::from_secs(5);
/// `LIVE_STREAM_MAX_ITEMS` and the byte budget of `makeLiveStreamBudget`.
const BUFFER_ITEMS: usize = 1_000;
const BUFFER_BYTES: usize = 8 * 1024 * 1024;

/// `{ kind: "synchronized" }`.
pub fn synchronized() -> Value {
    json!({ "kind": "synchronized" })
}

/// `{ kind: "snapshot-required" }`.
pub fn snapshot_required() -> Value {
    json!({ "kind": "snapshot-required" })
}

/// `OrchestrationV2ShellSnapshot` without `olderSettled`, in the schema's key order.
pub fn snapshot(sequence: i64, threads: Vec<Value>, projects: Vec<Value>) -> Value {
    let mut snapshot = Map::new();
    snapshot.insert("schemaVersion".to_owned(), json!(SCHEMA_VERSION));
    snapshot.insert("snapshotSequence".to_owned(), json!(sequence));
    snapshot.insert("threads".to_owned(), Value::Array(threads));
    snapshot.insert("archivedThreads".to_owned(), Value::Array(Vec::new()));
    snapshot.insert("projects".to_owned(), Value::Array(projects));
    Value::Object(snapshot)
}

/// A snapshot item, marked with the roots whose identities it carries when `roots` is given.
fn snapshot_item(snapshot: Value, roots: Option<Vec<String>>) -> Value {
    let mut item = Map::new();
    item.insert("kind".to_owned(), json!("snapshot"));
    item.insert("snapshot".to_owned(), snapshot);
    if let Some(roots) = roots {
        item.insert(
            "resolvedRepositoryIdentityRoots".to_owned(),
            Value::Array(roots.into_iter().map(Value::String).collect()),
        );
    }
    Value::Object(item)
}

/// A project shell as the stream sends it, with its workspace root.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectShell {
    pub workspace_root: String,
    pub shell: Value,
}

/// The roots in first-seen order without repeats, as `[...new Set(roots)]` keeps them.
fn unique(roots: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    roots
        .into_iter()
        .filter(|root| seen.insert(root.clone()))
        .collect()
}

/// The marked snapshot of `roots`: only their projects, no threads.
fn marked(sequence: i64, projects: &[ProjectShell], roots: &[String]) -> Value {
    let projects = projects
        .iter()
        .filter(|project| roots.contains(&project.workspace_root))
        .map(|project| project.shell.clone())
        .collect();
    snapshot_item(
        snapshot(sequence, Vec::new(), projects),
        Some(unique(roots.iter().cloned())),
    )
}

/// `shellStreamItemsFromInitialSnapshot`: the snapshot, then a marked snapshot of the projects
/// whose identities a lookup resolved.
pub fn initial(
    sequence: i64,
    threads: Vec<Value>,
    projects: &[ProjectShell],
    resolved: &[String],
) -> Vec<Value> {
    let shells = projects
        .iter()
        .map(|project| project.shell.clone())
        .collect();
    let mut items = vec![snapshot_item(snapshot(sequence, threads, shells), None)];
    if !resolved.is_empty() {
        items.push(marked(sequence, projects, resolved));
    }
    items
}

/// `shellStreamItemsFromResumeSnapshot` with `resumeIdentityRoots`: only the marked snapshot, and
/// none when the client already holds the identities it would carry.
pub fn resumed(
    sequence: i64,
    projects: &[ProjectShell],
    resolved: &[String],
    known: Option<&str>,
) -> Vec<Value> {
    let roots: Vec<String> = if known == Some(identities_digest(projects).as_str()) {
        let without: HashSet<&str> = projects
            .iter()
            .filter(|project| project.shell["repositoryIdentity"].is_null())
            .map(|project| project.workspace_root.as_str())
            .collect();
        resolved
            .iter()
            .filter(|root| without.contains(root.as_str()))
            .cloned()
            .collect()
    } else {
        resolved.to_vec()
    };
    if roots.is_empty() {
        return Vec::new();
    }
    vec![marked(sequence, projects, &roots)]
}

/// `projectIdentitiesDigest`: SHA-256 over `JSON.stringify([id, repositoryIdentity ?? null])` of
/// each project, in base64url.
pub fn identities_digest(projects: &[ProjectShell]) -> String {
    let mut bytes = Vec::new();
    for project in projects {
        let pair = json!([project.shell["id"], project.shell["repositoryIdentity"]]);
        bytes.extend_from_slice(pair.to_string().as_bytes());
    }
    tern_server_wire::encoding::sha256_base64url(&bytes)
}

/// `shellStreamItemFromEnrichmentRefresh`: the projects of the changed roots with their new
/// identities, marked with every changed root.
pub fn refresh(sequence: i64, projects: &[ProjectShell], roots: &[String]) -> Value {
    marked(sequence, projects, roots)
}

pub fn project_updated(sequence: i64, project: Value) -> Value {
    json!({ "kind": "project.updated", "sequence": sequence, "project": project })
}

pub fn project_removed(sequence: i64, project_id: &str) -> Value {
    json!({ "kind": "project.removed", "sequence": sequence, "projectId": project_id })
}

/// `shellStreamItemFromThreadShell`: an archived or missing thread leaves the active list.
pub fn thread_item(sequence: i64, thread_id: &str, shell: Option<Value>) -> Value {
    match shell {
        Some(shell) if shell["archivedAt"].is_null() => json!({
            "kind": "thread.updated",
            "sequence": sequence,
            "location": "active",
            "thread": shell,
        }),
        Some(shell) => thread_removed(sequence, shell["id"].as_str().unwrap_or(thread_id)),
        None => thread_removed(sequence, thread_id),
    }
}

fn thread_removed(sequence: i64, thread_id: &str) -> Value {
    json!({
        "kind": "thread.removed",
        "sequence": sequence,
        "location": "active",
        "threadId": thread_id,
    })
}

/// The ids of the subagent threads in `threads` (`shellTrimFacts`).
pub fn subagents(threads: &[Value]) -> HashSet<String> {
    threads
        .iter()
        .filter(|thread| thread["lineage"]["relationshipToParent"] == "subagent")
        .filter_map(|thread| thread["id"].as_str().map(str::to_owned))
        .collect()
}

/// `shouldPublishShellApplicationEvent`: a focused subagent's transcript reaches its clients
/// through its thread subscription, not the shell. Learns new subagents as it goes.
pub fn publish(event: &Event, subagents: &mut HashSet<String>) -> bool {
    let Aggregate::Thread(thread_id) = &event.aggregate else {
        return true;
    };
    match event.event_type.as_str() {
        "thread.created" => {
            if event.relationship.as_deref() == Some("subagent") {
                subagents.insert(thread_id.clone());
            }
            true
        }
        "thread.deleted" => true,
        // `turnItemCanChangeUserWait`.
        "turn-item.updated"
            if matches!(
                event.item_type.as_deref(),
                Some("secret_request" | "link_request" | "user_message")
            ) =>
        {
            true
        }
        kind => {
            !(subagents.contains(thread_id)
                && matches!(
                    kind,
                    "node.updated"
                        | "turn-item.updated"
                        | "provider-turn.updated"
                        | "message.updated"
                ))
        }
    }
}

/// `coalesceShellApplicationEvents`: the latest event of each aggregate, oldest first.
pub fn coalesce(events: &[Event]) -> Vec<&Event> {
    let mut latest: HashMap<&Aggregate, &Event> = HashMap::new();
    for event in events {
        latest.insert(&event.aggregate, event);
    }
    let mut events: Vec<&Event> = latest.into_values().collect();
    events.sort_by_key(|event| event.sequence);
    events
}

/// `skipUnchangedThreadShells`: a thread shell equal to the one sent less than five seconds ago,
/// but for `updatedAt`, is not sent again.
#[derive(Default)]
pub struct Skip {
    sent: HashMap<String, (Value, Instant)>,
}

impl Skip {
    pub fn keep(&mut self, item: &Value, now: Instant) -> bool {
        match item["kind"].as_str() {
            Some("thread.removed") => {
                if let Some(id) = item["threadId"].as_str() {
                    self.sent.remove(id);
                }
                true
            }
            Some("thread.updated") => {
                let thread = &item["thread"];
                let Some(id) = thread["id"].as_str() else {
                    return true;
                };
                if let Some((previous, sent_at)) = self.sent.get(id)
                    && now.duration_since(*sent_at) < RESEND_UNCHANGED
                {
                    let mut compared = thread.clone();
                    compared["updatedAt"] = previous["updatedAt"].clone();
                    if &compared == previous {
                        return false;
                    }
                }
                self.sent.insert(id.to_owned(), (thread.clone(), now));
                true
            }
            _ => true,
        }
    }
}

/// `bufferShellLiveStream`'s key: one item per project, and per thread and location.
fn buffer_key(item: &Value) -> String {
    let field = |name: &str| item[name].as_str().unwrap_or_default().to_owned();
    match item["kind"].as_str() {
        Some("project.updated") => format!(
            "project:{}",
            item["project"]["id"].as_str().unwrap_or_default()
        ),
        Some("project.removed") => format!("project:{}", field("projectId")),
        Some("thread.updated") => format!(
            "thread:{}:{}",
            field("location"),
            item["thread"]["id"].as_str().unwrap_or_default()
        ),
        _ => format!("thread:{}:{}", field("location"), field("threadId")),
    }
}

/// The live budget overflowed: upstream ends the stream, so the client resumes.
#[derive(Debug, PartialEq, Eq)]
pub struct Overflow;

/// `bufferLatestLiveStream`: while the client has not acknowledged the last chunk, a newer item
/// replaces a queued one with the same key. Queued and unacknowledged items count against the
/// budget.
#[derive(Default)]
pub struct Buffer {
    queued: HashMap<String, (i64, Value, usize)>,
    queued_bytes: usize,
    /// Sent and not yet acknowledged: items and bytes.
    in_flight: (usize, usize),
}

impl Buffer {
    pub fn push(&mut self, item: Value) -> Result<(), Overflow> {
        let sequence = item["sequence"].as_i64().unwrap_or_default();
        let key = buffer_key(&item);
        let previous = self.queued.get(&key);
        if previous.is_some_and(|(queued, _, _)| *queued >= sequence) {
            return Ok(());
        }
        let bytes = serde_json::to_string(&item).map_or(0, |text| text.len());
        let (freed_items, freed_bytes) = previous.map_or((0, 0), |(_, _, bytes)| (1, *bytes));
        let items = self.queued.len() + self.in_flight.0 + 1 - freed_items;
        let total = self.queued_bytes + self.in_flight.1 + bytes - freed_bytes;
        if items > BUFFER_ITEMS || total > BUFFER_BYTES {
            return Err(Overflow);
        }
        self.queued_bytes = self.queued_bytes + bytes - freed_bytes;
        self.queued.insert(key, (sequence, item, bytes));
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.queued.is_empty()
    }

    /// Everything queued, oldest first, now in flight until `acknowledged`.
    pub fn take(&mut self) -> Vec<Value> {
        let mut items: Vec<(i64, Value, usize)> =
            self.queued.drain().map(|(_, item)| item).collect();
        items.sort_by_key(|(sequence, _, _)| *sequence);
        self.in_flight = (items.len(), self.queued_bytes);
        self.queued_bytes = 0;
        items.into_iter().map(|(_, item, _)| item).collect()
    }

    pub fn acknowledged(&mut self) {
        self.in_flight = (0, 0);
    }
}

/// `dedupeShellEnrichment`: a marked projects-only snapshot equal to the previous one is not sent.
#[derive(Default)]
pub struct Dedupe {
    previous: Option<(Value, HashSet<String>)>,
}

impl Dedupe {
    pub fn keep(&mut self, item: &Value) -> bool {
        match item["kind"].as_str() {
            Some("snapshot") => {}
            Some("project.updated" | "project.removed") => {
                self.previous = None;
                return true;
            }
            _ => return true,
        }
        let snapshot = &item["snapshot"];
        let Some(roots) = item["resolvedRepositoryIdentityRoots"].as_array() else {
            self.previous = None;
            return true;
        };
        let empty = |name: &str| snapshot[name].as_array().is_none_or(Vec::is_empty);
        if !empty("threads") || !empty("archivedThreads") {
            self.previous = None;
            return true;
        }
        let roots: HashSet<String> = roots
            .iter()
            .filter_map(|root| root.as_str().map(str::to_owned))
            .collect();
        if let Some((projects, previous)) = &self.previous
            && *previous == roots
            && *projects == snapshot["projects"]
        {
            return false;
        }
        self.previous = Some((snapshot["projects"].clone(), roots));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(sequence: i64, aggregate: Aggregate, event_type: &str) -> Event {
        Event {
            sequence,
            aggregate,
            event_type: event_type.to_owned(),
            relationship: None,
            item_type: None,
        }
    }

    fn thread(id: &str) -> Aggregate {
        Aggregate::Thread(id.to_owned())
    }

    #[test]
    fn a_subagents_transcript_stays_off_the_shell_but_its_waits_do_not() {
        let mut subagents = HashSet::new();
        let mut created = event(1, thread("child"), "thread.created");
        created.relationship = Some("subagent".to_owned());
        assert!(publish(&created, &mut subagents));
        assert!(subagents.contains("child"));

        for kind in [
            "node.updated",
            "turn-item.updated",
            "provider-turn.updated",
            "message.updated",
        ] {
            assert!(
                !publish(&event(2, thread("child"), kind), &mut subagents),
                "{kind}"
            );
            assert!(
                publish(&event(2, thread("parent"), kind), &mut subagents),
                "{kind}"
            );
        }
        let mut secret = event(3, thread("child"), "turn-item.updated");
        secret.item_type = Some("secret_request".to_owned());
        assert!(publish(&secret, &mut subagents));
        assert!(publish(
            &event(4, thread("child"), "thread.updated"),
            &mut subagents
        ));
        assert!(publish(
            &event(5, thread("child"), "thread.deleted"),
            &mut subagents
        ));
        assert!(publish(
            &event(6, Aggregate::Project("child".to_owned()), "project.updated"),
            &mut subagents
        ));
    }

    #[test]
    fn each_aggregate_keeps_its_latest_event_in_sequence_order() {
        let events = [
            event(1, thread("a"), "thread.created"),
            event(2, thread("b"), "thread.created"),
            event(3, thread("a"), "thread.updated"),
            event(4, Aggregate::Project("a".to_owned()), "project.updated"),
        ];
        let sequences: Vec<i64> = coalesce(&events)
            .iter()
            .map(|event| event.sequence)
            .collect();
        assert_eq!(sequences, [2, 3, 4]);
    }

    fn updated(sequence: i64, id: &str, title: &str, updated_at: &str) -> Value {
        thread_item(
            sequence,
            id,
            Some(json!({ "id": id, "title": title, "updatedAt": updated_at, "archivedAt": null })),
        )
    }

    #[test]
    fn an_unchanged_shell_waits_five_seconds_before_it_is_sent_again() {
        let mut skip = Skip::default();
        let start = Instant::now();
        assert!(skip.keep(&updated(1, "t", "a", "1"), start));
        assert!(!skip.keep(&updated(2, "t", "a", "2"), start + Duration::from_secs(1)));
        assert!(skip.keep(&updated(3, "t", "b", "3"), start + Duration::from_secs(2)));
        assert!(skip.keep(&updated(4, "t", "b", "4"), start + Duration::from_secs(8)));
        assert!(skip.keep(&thread_item(5, "t", None), start + Duration::from_secs(8)));
        assert!(skip.keep(&updated(6, "t", "b", "5"), start + Duration::from_secs(8)));
    }

    #[test]
    fn archived_and_missing_threads_leave_the_active_list() {
        let archived = json!({ "id": "t", "archivedAt": "2026-01-01T00:00:00.000Z" });
        for item in [
            thread_item(7, "t", Some(archived)),
            thread_item(7, "t", None),
        ] {
            assert_eq!(
                item,
                json!({ "kind": "thread.removed", "sequence": 7, "location": "active", "threadId": "t" })
            );
        }
    }

    #[test]
    fn a_waiting_client_gets_the_latest_item_of_each_key_in_sequence_order() {
        let mut buffer = Buffer::default();
        buffer.push(updated(3, "a", "old", "1")).unwrap();
        buffer.push(updated(2, "b", "b", "1")).unwrap();
        buffer.push(updated(5, "a", "new", "2")).unwrap();
        // An older item never replaces a newer one.
        buffer.push(updated(4, "a", "stale", "2")).unwrap();
        buffer.push(project_removed(4, "p")).unwrap();
        let taken = buffer.take();
        let summary: Vec<(i64, &str)> = taken
            .iter()
            .map(|item| {
                (
                    item["sequence"].as_i64().unwrap(),
                    item["kind"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (2, "thread.updated"),
                (4, "project.removed"),
                (5, "thread.updated")
            ]
        );
        assert_eq!(taken[2]["thread"]["title"], "new");
        assert!(buffer.is_empty());
    }

    #[test]
    fn more_distinct_items_than_the_budget_overflow_until_acknowledged() {
        let mut buffer = Buffer::default();
        for index in 0..BUFFER_ITEMS {
            buffer
                .push(thread_item(index as i64, &format!("t{index}"), None))
                .unwrap();
        }
        assert_eq!(
            buffer.push(thread_item(9_999, "extra", None)),
            Err(Overflow)
        );
        // Replacing a queued item stays within the budget.
        buffer.push(thread_item(10_000, "t0", None)).unwrap();
        let sent = buffer.take();
        assert_eq!(sent.len(), BUFFER_ITEMS);
        assert_eq!(
            buffer.push(thread_item(10_001, "extra", None)),
            Err(Overflow)
        );
        buffer.acknowledged();
        buffer.push(thread_item(10_002, "extra", None)).unwrap();
    }

    fn project(root: &str, identity: Value) -> ProjectShell {
        ProjectShell {
            workspace_root: root.to_owned(),
            shell: json!({ "id": root, "repositoryIdentity": identity }),
        }
    }

    #[test]
    fn the_initial_snapshot_is_followed_by_the_resolved_projects() {
        let projects = [project("/a", json!({ "k": 1 })), project("/b", Value::Null)];
        let items = initial(9, vec![json!({ "id": "t" })], &projects, &[]);
        assert_eq!(items.len(), 1);
        assert!(items[0].get("resolvedRepositoryIdentityRoots").is_none());

        let roots = ["/b".to_owned(), "/b".to_owned()];
        let items = initial(9, Vec::new(), &projects, &roots);
        assert_eq!(items[1]["resolvedRepositoryIdentityRoots"], json!(["/b"]));
        assert_eq!(
            items[1]["snapshot"]["projects"],
            json!([{ "id": "/b", "repositoryIdentity": null }])
        );
        assert_eq!(items[1]["snapshot"]["threads"], json!([]));
    }

    #[test]
    fn a_resume_that_names_the_current_identities_resends_only_roots_without_one() {
        let projects = [project("/a", json!({ "k": 1 })), project("/b", Value::Null)];
        let roots = ["/a".to_owned(), "/b".to_owned()];
        let known = identities_digest(&projects);
        let items = resumed(9, &projects, &roots, Some(&known));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["resolvedRepositoryIdentityRoots"], json!(["/b"]));

        let items = resumed(9, &projects, &roots, Some("stale"));
        assert_eq!(
            items[0]["resolvedRepositoryIdentityRoots"],
            json!(["/a", "/b"])
        );
        assert!(resumed(9, &projects, &[], None).is_empty());
        assert!(
            resumed(
                9,
                &projects[..1],
                &roots[..1],
                Some(&identities_digest(&projects[..1]))
            )
            .is_empty()
        );
    }

    #[test]
    fn the_digest_hashes_each_projects_id_and_identity_as_json() {
        // `projectIdentitiesDigest([{ id: "p", repositoryIdentity: null }])` in Node.
        let projects = [project("p", Value::Null)];
        assert_eq!(
            identities_digest(&projects),
            tern_server_wire::encoding::sha256_base64url(br#"["p",null]"#)
        );
    }

    #[test]
    fn a_repeated_enrichment_refresh_is_dropped_until_a_project_changes() {
        let projects = [project("/a", json!({ "k": 1 }))];
        let roots = ["/a".to_owned()];
        let mut dedupe = Dedupe::default();
        assert!(dedupe.keep(&refresh(1, &projects, &roots)));
        assert!(!dedupe.keep(&refresh(2, &projects, &roots)));
        assert!(dedupe.keep(&updated(3, "t", "a", "1")));
        assert!(!dedupe.keep(&refresh(4, &projects, &roots)));
        assert!(dedupe.keep(&project_removed(5, "/b")));
        assert!(dedupe.keep(&refresh(6, &projects, &roots)));
        let changed = [project("/a", json!({ "k": 2 }))];
        assert!(dedupe.keep(&refresh(7, &changed, &roots)));
    }
}
