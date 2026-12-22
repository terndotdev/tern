//! Invariants for what `threads::pull_request_sync` remembers of its reads and makes of them: a
//! request reads its pull request in the next sweep, in every project that links it; failures in
//! a row back a group off further, up to the slow cadence, and only a read that lands starts over;
//! a rate limit pauses a project's host and nothing else, and is never cut short; a pull request
//! its host cannot find waits for the slow cadence; a landed read waits its own, and a group of
//! settled threads is read only when asked for; a group no thread links is forgotten; the
//! stack is read only when something about the pull request moved; a stack makes stale only the
//! siblings in its project that hold it with other layers; and a link that took an update has
//! nothing left to take from the same read.

use std::collections::HashMap;

use serde_json::{Map, Value, json};
use tern_server_projection_model::pull_requests::Key;

use super::{CASES, Draw};
use crate::threads::pull_request_snapshot::{
    FAILED_READ_BACKOFF_MS, Memory, SLOW_SYNC_INTERVAL_MS, snapshot_fields,
};
use crate::threads::pull_request_sync::{
    CommandItem, Group, LinkedThread, Reads, Scope, groups, is_not_found, known_unstacked,
    link_update, needs_stack, pause_key, stack_link, stale_siblings,
};

/// 2026-12-06T12:00:00.000Z.
const NOW: f64 = 1_796_558_400_000.0;
const MINUTE: f64 = 60_000.0;
const PROJECTS: &[&str] = &["p1", "p2"];
const HOSTS: &[&str] = &["github.com", "ghe.example"];

fn link(host: &str, number: usize) -> Value {
    json!({
        "host": host,
        "repository": "o/r",
        "number": number,
        "source": "manual",
        "snapshot": null,
        "stack": null,
    })
}

fn thread(id: &str, project: &str, pull_requests: Vec<Value>) -> LinkedThread {
    LinkedThread {
        id: id.to_owned(),
        project_id: project.to_owned(),
        subagent: false,
        settled: false,
        pull_requests,
    }
}

/// Every pull request 1 to 3 of each host, linked in each project.
fn linked_everywhere() -> Vec<(String, Group)> {
    let links: Vec<Value> = HOSTS
        .iter()
        .flat_map(|host| (1..4).map(|number| link(host, number)))
        .collect();
    let threads: Vec<LinkedThread> = PROJECTS
        .iter()
        .map(|project| thread(&format!("t-{project}"), project, links.clone()))
        .collect();
    groups(&threads)
}

fn key_of(group: &Group) -> Key {
    Key::of(&group[0].1).unwrap()
}

fn paused_by(group: &Group) -> String {
    pause_key(&group[0].0.project_id, &key_of(group))
}

fn ready(reads: &Reads, group: &(String, Group), now: f64) -> bool {
    reads.ready(&group.0, &group.1, &paused_by(&group.1), now, now)
}

#[test]
fn invariant_a_request_reads_its_pull_request_in_the_next_sweep_in_every_project() {
    let mut draw = Draw::new(0x5EED_4701);
    let groups = linked_everywhere();
    for _ in 0..CASES {
        let mut reads = Reads::default();
        let asked: Vec<Key> = (0..draw.below(4))
            .map(|_| key_of(&draw.pick(&groups).1))
            .collect();
        for key in &asked {
            reads.request(key);
        }
        let expected: Vec<&String> = groups
            .iter()
            .filter(|(_, group)| asked.contains(&key_of(group)))
            .map(|(key, _)| key)
            .collect();
        let swept = reads.begin_sweep(&groups, Scope::Requested, NOW);
        assert_eq!(
            swept.iter().map(|(key, _)| key).collect::<Vec<_>>(),
            expected
        );
        // One still waiting for its read, as a paused host's, is asked for until it lands.
        let (landed, waiting): (Vec<_>, Vec<_>) = expected
            .into_iter()
            .cloned()
            .partition(|_| draw.below(2) == 0);
        for key in &landed {
            reads.landed(key, NOW);
        }
        let again = reads.begin_sweep(&groups, Scope::Requested, NOW + MINUTE);
        assert_eq!(
            again.iter().map(|(key, _)| key).collect::<Vec<_>>(),
            waiting.iter().collect::<Vec<_>>()
        );
        let all = reads.begin_sweep(&groups, Scope::All, NOW + MINUTE);
        assert_eq!(all, groups);
    }
}

#[test]
fn invariant_failures_in_a_row_back_off_further_until_a_read_lands() {
    let groups = linked_everywhere();
    let group = &groups[0];
    let mut draw = Draw::new(0x5EED_4702);
    for _ in 0..CASES {
        let mut reads = Reads::default();
        let mut now = NOW;
        let mut in_a_row = 0_i32;
        for _ in 0..draw.below(16) {
            if draw.below(6) == 0 {
                reads.landed(&group.0, now);
                in_a_row = 0;
                assert!(reads.memory(&group.0).failed.is_none());
                continue;
            }
            reads.failed(&group.0, &paused_by(&group.1), None, now);
            let wait = (FAILED_READ_BACKOFF_MS * 2.0_f64.powi(in_a_row)).min(SLOW_SYNC_INTERVAL_MS);
            in_a_row += 1;
            assert!(!ready(&reads, group, now + wait - 1.0), "{in_a_row}");
            assert!(ready(&reads, group, now + wait), "{in_a_row}");
            // The group beside it is not held back.
            assert!(ready(&reads, &groups[1], now));
            now += if draw.below(2) == 0 {
                wait
            } else {
                // A new request does not wait, and the next failure still backs off further.
                reads.request(&key_of(&group.1));
                reads.begin_sweep(&groups, Scope::Requested, now + 1.0);
                assert!(ready(&reads, group, now + 1.0));
                1.0
            };
        }
    }
}

#[test]
fn invariant_a_rate_limit_pauses_a_projects_host_alone_and_is_never_cut_short() {
    let groups = linked_everywhere();
    let mut draw = Draw::new(0x5EED_4703);
    for _ in 0..CASES {
        let mut reads = Reads::default();
        let mut until: HashMap<String, f64> = HashMap::new();
        for _ in 0..1 + draw.below(5) {
            let (key, group) = draw.pick(&groups);
            let retry_at = NOW + draw.below(30) as f64 * MINUTE;
            reads.failed(key, &paused_by(group), Some(retry_at), NOW);
            // The host was busy, not the pull request: it does not back off.
            assert!(reads.memory(key).failed.is_none());
            let latest = until.entry(paused_by(group)).or_insert(retry_at);
            *latest = latest.max(retry_at);
        }
        let at = NOW + draw.below(30) as f64 * MINUTE;
        for group in &groups {
            let paused = until
                .get(&paused_by(&group.1))
                .is_some_and(|until| *until > at);
            assert_eq!(ready(&reads, group, at), !paused, "{} {until:?}", group.0);
        }
    }
}

#[test]
fn invariant_a_pull_request_its_host_cannot_find_waits_for_the_slow_cadence() {
    let groups = linked_everywhere();
    for (at, group) in groups.iter().enumerate() {
        let key = key_of(&group.1);
        let project = group.1[0].0.project_id.as_str();
        let mut reads = Reads::default();
        assert!(!reads.any_missing());
        reads.not_found(&group.0, NOW);
        assert!(reads.any_missing());
        assert!(!ready(&reads, group, NOW + SLOW_SYNC_INTERVAL_MS - 1.0));
        assert!(ready(&reads, group, NOW + SLOW_SYNC_INTERVAL_MS));
        // A new link of it waits too, in its project alone: other credentials may find it.
        for (other_at, (_, other)) in groups.iter().enumerate() {
            let other_project = other[0].0.project_id.as_str();
            assert_eq!(
                reads.reads_at_once(Some(other_project), &key_of(other)),
                other_at != at
            );
        }
        assert!(reads.reads_at_once(None, &key));
        // The user asking again reads it at once, and the answer ends that.
        reads.request(&key);
        reads.begin_sweep(&groups, Scope::Requested, NOW + MINUTE);
        assert!(ready(&reads, group, NOW + MINUTE));
        reads.not_found(&group.0, NOW + MINUTE);
        assert!(!ready(&reads, group, NOW + 2.0 * MINUTE));
        // Found again, it is read as any other.
        reads.found(&group.0, false);
        assert!(!reads.any_missing());
        assert!(reads.reads_at_once(Some(project), &key));
        assert!(ready(&reads, group, NOW + 2.0 * MINUTE));
    }
    for tag in [
        "",
        "PullRequestOperationError",
        "PullRequestUnavailableError",
    ] {
        for reason in [None, Some("not-found"), Some("failed")] {
            assert_eq!(
                is_not_found(tag, reason),
                tag == "PullRequestUnavailableError" || reason == Some("not-found"),
                "{tag} {reason:?}"
            );
        }
    }
}

#[test]
fn invariant_a_landed_read_waits_its_cadence_and_settled_threads_are_read_only_when_asked() {
    let mut draw = Draw::new(0x5EED_4709);
    for _ in 0..CASES {
        // Closed an hour ago: not yet final, so it is read on the slow cadence.
        let mut link = link("github.com", 1);
        link["snapshot"] = json!({ "state": "closed", "closedAt": "2026-12-06T11:00:00Z" });
        let threads: Vec<LinkedThread> = (0..1 + draw.below(3))
            .map(|at| LinkedThread {
                settled: draw.below(2) == 0,
                ..thread(&format!("t{at}"), "p1", vec![link.clone()])
            })
            .collect();
        let settled = threads.iter().all(|thread| thread.settled);
        let groups = groups(&threads);
        let group = &groups[0];
        let mut reads = Reads::default();
        assert_eq!(ready(&reads, group, NOW), !settled, "{threads:?}");
        reads.landed(&group.0, NOW);
        assert!(!ready(&reads, group, NOW + SLOW_SYNC_INTERVAL_MS - 1.0));
        assert_eq!(
            ready(&reads, group, NOW + SLOW_SYNC_INTERVAL_MS),
            !settled,
            "{threads:?}"
        );
        reads.request(&key_of(&group.1));
        reads.begin_sweep(&groups, Scope::Requested, NOW);
        assert!(ready(&reads, group, NOW), "{threads:?}");
    }
}

#[test]
fn invariant_a_sweep_forgets_the_groups_no_thread_links() {
    let groups = linked_everywhere();
    let mut draw = Draw::new(0x5EED_4704);
    for _ in 0..CASES {
        let mut reads = Reads::default();
        for (key, _) in &groups {
            reads.not_found(key, NOW);
            reads.retry_stack(key);
        }
        let left: Vec<(String, Group)> = groups
            .iter()
            .filter(|_| draw.below(2) == 0)
            .cloned()
            .collect();
        reads.begin_sweep(&left, Scope::All, NOW);
        for group in &groups {
            let memory = reads.memory(&group.0);
            assert_eq!(memory.missing, left.contains(group));
            assert_eq!(memory.retry_stack, left.contains(group));
        }
    }
}

fn summary(draw: &mut Draw) -> Value {
    json!({
        "state": "open",
        "title": draw.pick(&["a", "b"]),
        "headBranch": "h",
        "baseBranch": "main",
        "updatedAt": draw.pick(&["2026-12-06T10:00:00Z", "2026-12-06T11:00:00Z"]),
        "mergeability": draw.pick(&["unknown", "mergeable", "conflicting"]),
    })
}

fn stack(draw: &mut Draw) -> Value {
    match draw.below(3) {
        0 => Value::Null,
        _ => json!({
            "kind": "native",
            "id": draw.pick(&["s1", "s2"]),
            "number": 1 + draw.below(2),
            "layers": (1..2 + draw.below(2))
                .map(|number| json!({ "number": number, "headBranch": "h", "state": "open" }))
                .collect::<Vec<_>>(),
        }),
    }
}

/// A link as the last sync left it.
fn synced(draw: &mut Draw) -> Value {
    let mut link = link("github.com", 1);
    if draw.below(6) != 0 {
        let mut fields = snapshot_fields(&summary(draw));
        fields.insert("syncedAt".into(), json!("2026-12-06T11:30:00.000Z"));
        link["snapshot"] = Value::Object(fields);
    }
    link["stack"] = stack(draw);
    link
}

#[test]
fn invariant_a_link_that_took_an_update_has_nothing_left_to_take_from_the_same_read() {
    let mut draw = Draw::new(0x5EED_4705);
    for _ in 0..CASES {
        let link = synced(&mut draw);
        let fields = snapshot_fields(&summary(&mut draw));
        let fetched = (draw.below(2) == 0).then(|| stack(&mut draw));
        let provider = *draw.pick(&["github", "gitlab"]);
        let case = format!("{link} {fields:?} {fetched:?} {provider}");
        let update = link_update(&link, &fields, fetched.as_ref(), provider);
        let changed = update.changed;
        let (snapshot, stack) = update.synced("2026-12-06T12:00:00.000Z");
        assert_eq!(snapshot["syncedAt"], "2026-12-06T12:00:00.000Z");
        // A stack that was not read stays.
        assert_eq!(&stack, fetched.as_ref().unwrap_or(&link["stack"]), "{case}");
        // An open pull request GitHub is still computing keeps what it was known to be.
        let known = provider == "github"
            && fields["mergeability"] == "unknown"
            && !link["snapshot"].is_null()
            && link["snapshot"]["updatedAt"] == fields["updatedAt"];
        let expected = if known {
            &link["snapshot"]["mergeability"]
        } else {
            &fields["mergeability"]
        };
        assert_eq!(&snapshot["mergeability"], expected, "{case}");
        let same = ["title", "updatedAt", "mergeability"]
            .iter()
            .all(|key| link["snapshot"][key] == snapshot[key]);
        assert_eq!(changed, !same || stack != link["stack"], "{case}");
        let mut next = link.clone();
        next["snapshot"] = snapshot;
        next["stack"] = stack;
        assert!(
            !link_update(&next, &fields, fetched.as_ref(), provider).changed,
            "{case}"
        );
    }
}

#[test]
fn invariant_the_stack_is_read_only_when_something_about_the_pull_request_moved() {
    let mut draw = Draw::new(0x5EED_4706);
    for _ in 0..CASES {
        let entries: Group = (0..1 + draw.below(3))
            .map(|at| {
                (
                    thread(&format!("t{at}"), "p1", Vec::new()),
                    synced(&mut draw),
                )
            })
            .collect();
        let fields = snapshot_fields(&summary(&mut draw));
        let summary_stack = (draw.below(3) != 0).then(|| stack(&mut draw));
        let memory = Memory {
            requested: draw.below(6) == 0,
            retry_stack: draw.below(6) == 0,
            ..Memory::default()
        };
        // A link moved when the read changes its snapshot, or its stack has another number.
        let moved = entries.iter().any(|(_, link)| {
            link_update(link, &fields, None, "github").changed
                || summary_stack
                    .as_ref()
                    .is_some_and(|stack| stack["number"] != link["stack"]["number"])
        });
        let case = format!("{memory:?} {entries:?} {fields:?} {summary_stack:?}");
        assert_eq!(
            needs_stack(&memory, &entries, &fields, summary_stack.as_ref(), "github"),
            memory.requested || memory.retry_stack || moved,
            "{case}"
        );
        assert_eq!(
            known_unstacked(&entries, summary_stack.as_ref()),
            summary_stack == Some(Value::Null)
                && entries.iter().all(|(_, link)| link["stack"].is_null()),
            "{case}"
        );
        // Asked for or not, once the stack is read it is owed no more.
        let mut reads = Reads::default();
        reads.retry_stack("g");
        reads.found("g", false);
        assert!(reads.memory("g").retry_stack);
        reads.found("g", true);
        assert!(!reads.memory("g").retry_stack);
    }
}

#[test]
fn invariant_a_stack_makes_stale_only_its_projects_siblings_that_hold_it_with_other_layers() {
    let mut draw = Draw::new(0x5EED_4707);
    for _ in 0..CASES {
        let layers = |numbers: &[u64]| -> Value {
            json!({
                "id": "s1",
                "layers": numbers.iter().map(|number| json!({ "number": number })).collect::<Vec<_>>(),
            })
        };
        let held = |draw: &mut Draw| match draw.below(4) {
            0 => Value::Null,
            1 => layers(&[1, 2]),
            2 => layers(&[1, 2, 3]),
            _ => json!({ "id": "s2", "layers": [] }),
        };
        let threads: Vec<LinkedThread> = PROJECTS
            .iter()
            .map(|project| {
                let links = (1..5)
                    .map(|number| {
                        let mut link = link(HOSTS[draw.below(8) / 7], number);
                        link["stack"] = held(&mut draw);
                        link
                    })
                    .collect();
                thread(&format!("t-{project}"), project, links)
            })
            .collect();
        let groups = groups(&threads);
        let (group_key, entries) = draw.pick(&groups).clone();
        let mut stacks_read: HashMap<String, Value> = HashMap::new();
        for (key, _) in &groups {
            if draw.below(4) == 0 {
                stacks_read.insert(key.clone(), held(&mut draw));
            }
        }
        let fetched = held(&mut draw);
        let expected: Vec<&str> = groups
            .iter()
            .filter(|(key, sibling)| {
                let stack = stacks_read.get(key).unwrap_or(&sibling[0].1["stack"]);
                *key != group_key
                    && sibling[0].0.project_id == entries[0].0.project_id
                    && sibling[0].1["host"] == entries[0].1["host"]
                    && !fetched.is_null()
                    && stack["id"] == fetched["id"]
                    && stack["layers"] != fetched["layers"]
            })
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(
            stale_siblings(&group_key, &entries, &fetched, &groups, &stacks_read),
            expected,
            "{group_key} {fetched} {groups:?} {stacks_read:?}"
        );
    }
}

#[test]
fn invariant_a_stacks_layer_links_as_a_stack_layer_of_its_own() {
    let mut first = link("github.com", 1);
    first["repository"] = json!("O/R");
    let layer = Key {
        number: 2,
        ..Key::of(&first).unwrap()
    };
    let url = "https://github.com/O/R/pull/2";
    let command = stack_link("t1", &first, &layer, url, "id");
    assert_eq!(Key::of(&command), Some(layer.clone()));
    // The repository keeps the case the link was made with.
    assert_eq!(command["repository"], "O/R");
    assert_eq!(command["source"], "stack");
    assert_eq!(command["threadId"], "t1");
    assert_eq!(command["url"], url);
    let ids = [
        command["commandId"].clone(),
        stack_link("t2", &first, &layer, url, "id")["commandId"].clone(),
        stack_link("t1", &first, &layer, url, "other")["commandId"].clone(),
    ];
    assert!(ids[0] != ids[1] && ids[0] != ids[2] && ids[1] != ids[2]);
}

#[test]
fn invariant_only_a_command_that_completed_without_a_failure_succeeded() {
    let mut draw = Draw::new(0x5EED_4708);
    for _ in 0..CASES {
        let mut item = Map::new();
        let kind = *draw.pick(&["command_execution", "file_change"]);
        item.insert("type".into(), json!(kind));
        item.insert("id".into(), json!("i1"));
        item.insert("input".into(), json!("gh pr merge 1"));
        let status = *draw.pick(&[
            None,
            Some("pending"),
            Some("running"),
            Some("waiting"),
            Some("completed"),
            Some("failed"),
        ]);
        if let Some(status) = status {
            item.insert("status".into(), json!(status));
        }
        let code = *draw.pick(&[None, Some(0), Some(1)]);
        if let Some(code) = code {
            item.insert("exitCode".into(), json!(code));
        }
        let payload = Value::Object(item);
        let Some(command) = CommandItem::read(&payload) else {
            assert_ne!(kind, "command_execution", "{payload}");
            continue;
        };
        assert_eq!(kind, "command_execution", "{payload}");
        assert_eq!(
            (command.id(), command.input(), command.output()),
            ("i1", "gh pr merge 1", "")
        );
        assert_eq!(
            command.succeeded(),
            status == Some("completed") && code != Some(1),
            "{payload}"
        );
        assert_eq!(
            command.active(),
            matches!(status, Some("pending" | "running" | "waiting")),
            "{payload}"
        );
    }
    assert!(CommandItem::read(&json!("command_execution")).is_none());
}
