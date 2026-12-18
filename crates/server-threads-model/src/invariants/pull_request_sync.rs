//! Invariants for `threads::pull_request_sync`: every visible link reads in exactly one group, of
//! its project and pull request; a stack links only the layers its thread lacks, each once; a
//! close command reads its thread's links once and a run that ends reads them only after one ran;
//! a thread that settled reads only its open and closed links; a push clears only an answer a
//! watch holds; and only an ended run or a link change settles a thread sooner.

use std::collections::HashSet;

use serde_json::{Value, json};
use tern_server_projection_model::pull_requests::Key;

use super::{CASES, Draw};
use crate::threads::pull_request_sync::{
    CloseCommands, LinkedThread, checks_answered, checks_reopen_id, created_link, group_key,
    groups, native_stack, settles_soon, synced_links, unlinked_layers, unmerged_keys, unsynced,
};

const PROJECTS: &[&str] = &["p1", "p2"];
const THREADS: &[&str] = &["t1", "t2", "t3"];
const REPOSITORIES: &[&str] = &["o/r", "O/R", "o/s"];
const SOURCES: &[&str] = &["manual", "created", "agent", "stack", "stack-dismissed"];
const STATES: &[&str] = &["open", "closed", "merged"];

fn link(draw: &mut Draw) -> Value {
    let mut link = json!({
        "host": "github.com",
        "repository": draw.pick(REPOSITORIES),
        "number": 1 + draw.below(4),
        "url": "https://github.com/o/r/pull/1",
        "source": draw.pick(SOURCES),
        "snapshot": null,
        "stack": null,
    });
    match draw.below(4) {
        0 => link["snapshot"] = json!({ "state": draw.pick(STATES) }),
        1 => link["watch"] = json!({ "startedAt": "2026-12-06T12:00:00.000Z" }),
        2 => {
            let pending = draw.pick(&[json!(true), json!(false), Value::Null]).clone();
            link["watch"] =
                json!({ "startedAt": "2026-12-06T12:00:00.000Z", "checksPending": pending })
        }
        _ => {}
    }
    match draw.below(6) {
        // A link without a key is never read.
        0 => link["number"] = json!("one"),
        1 => link = json!("not a link"),
        _ => {}
    }
    link
}

fn thread(draw: &mut Draw, id: &str) -> LinkedThread {
    LinkedThread {
        id: id.to_owned(),
        project_id: draw.pick(PROJECTS).to_string(),
        subagent: draw.below(4) == 0,
        settled: draw.below(3) == 0,
        pull_requests: (0..draw.below(5)).map(|_| link(draw)).collect(),
    }
}

fn linked(draw: &mut Draw) -> Vec<LinkedThread> {
    let ids: Vec<&str> = THREADS
        .iter()
        .copied()
        .filter(|_| draw.below(4) != 0)
        .collect();
    ids.into_iter().map(|id| thread(draw, id)).collect()
}

fn dismissed(link: &Value) -> bool {
    link["source"] == "stack-dismissed"
}

#[test]
fn invariant_every_visible_link_reads_in_one_group_of_its_project_and_pull_request() {
    let mut draw = Draw::new(0x5EED_2301);
    for _ in 0..CASES {
        let linked = linked(&mut draw);
        let groups = groups(&linked);
        let keys: Vec<&String> = groups.iter().map(|(key, _)| key).collect();
        assert_eq!(
            keys.iter().collect::<HashSet<_>>().len(),
            keys.len(),
            "{linked:?}"
        );
        for (key, entries) in &groups {
            assert!(!entries.is_empty(), "{linked:?}");
            for (thread, link) in entries {
                let link_key = Key::of(link).expect("a grouped link has a key");
                assert_eq!(*key, group_key(&thread.project_id, &link_key));
                assert!(!dismissed(link), "{linked:?}");
            }
        }
        let grouped: usize = groups.iter().map(|(_, entries)| entries.len()).sum();
        let readable = linked
            .iter()
            .flat_map(|thread| &thread.pull_requests)
            .filter(|link| !dismissed(link) && Key::of(link).is_some())
            .count();
        assert_eq!(grouped, readable, "{linked:?}");
        // Groups come in the order the threads first link them.
        let mut first: Vec<String> = Vec::new();
        for thread in &linked {
            for link in &thread.pull_requests {
                if let Some(key) = Key::of(link).filter(|_| !dismissed(link)) {
                    let key = group_key(&thread.project_id, &key);
                    if !first.contains(&key) {
                        first.push(key);
                    }
                }
            }
        }
        assert_eq!(keys.into_iter().cloned().collect::<Vec<_>>(), first);
    }
}

#[test]
fn invariant_a_stack_links_only_the_layers_its_thread_lacks_each_once() {
    let mut draw = Draw::new(0x5EED_2302);
    for _ in 0..CASES {
        let thread = thread(&mut draw, "t1");
        let link =
            json!({ "host": "github.com", "repository": draw.pick(REPOSITORIES), "number": 1 });
        let key = Key::of(&link).unwrap();
        let numbers: Vec<Value> = (0..draw.below(6))
            .map(|_| match draw.below(5) {
                0 => json!("x"),
                _ => json!(1 + draw.below(6)),
            })
            .collect();
        let stack = match draw.below(4) {
            0 => None,
            1 => Some(Value::Null),
            _ => Some(json!({
                "layers": numbers.iter().map(|number| json!({ "number": number })).collect::<Vec<_>>(),
            })),
        };
        let linked_this_sweep: HashSet<String> = (1..7)
            .filter(|_| draw.below(4) == 0)
            .map(|number| format!("t1:github.com/{}#{number}", key.repository))
            .collect();
        let layers = unlinked_layers(&thread, &link, &key, stack.as_ref(), &linked_this_sweep);
        let case = format!("{thread:?} {stack:?} {linked_this_sweep:?}");
        if thread.settled || stack.as_ref().is_none_or(Value::is_null) {
            assert!(layers.is_empty(), "{case}");
            continue;
        }
        let linked_now: HashSet<Key> = thread.pull_requests.iter().filter_map(Key::of).collect();
        let mut expected: Vec<u64> = Vec::new();
        for number in numbers.iter().filter_map(Value::as_u64) {
            let layer = Key {
                number,
                ..key.clone()
            };
            if !linked_now.contains(&layer)
                && !linked_this_sweep.contains(&format!("t1:{}", layer.text()))
                && !expected.contains(&number)
            {
                expected.push(number);
            }
        }
        let got: Vec<u64> = layers.iter().map(|layer| layer.key.number).collect();
        assert_eq!(got, expected, "{case}");
        for layer in &layers {
            assert_eq!(layer.key.host, key.host);
            assert_eq!(layer.key.repository, key.repository);
            assert_eq!(layer.dedupe, format!("t1:{}", layer.key.text()));
        }
    }
}

#[derive(Debug, Clone)]
enum CloseEvent {
    Started(&'static str),
    Ended(&'static str, &'static str),
    RunEnded(&'static str),
}

#[test]
fn invariant_a_close_command_reads_once_and_a_run_reads_only_after_one_ran() {
    const ITEMS: &[&str] = &["i1", "i2", "i3"];
    let mut draw = Draw::new(0x5EED_2303);
    for _ in 0..CASES {
        let mut commands = CloseCommands::default();
        // Per thread: whether a close command ran since its last run ended, and the commands read.
        let mut ran: Vec<(&str, HashSet<&str>)> = Vec::new();
        let mut events: Vec<CloseEvent> = Vec::new();
        for _ in 0..draw.below(20) {
            let thread = *draw.pick(THREADS);
            let event = match draw.below(3) {
                0 => CloseEvent::Started(thread),
                1 => CloseEvent::Ended(thread, draw.pick(ITEMS)),
                _ => CloseEvent::RunEnded(thread),
            };
            events.push(event.clone());
            let at = ran.iter().position(|(id, _)| *id == thread);
            match event {
                CloseEvent::Started(thread) => {
                    commands.started(thread);
                    if at.is_none() {
                        ran.push((thread, HashSet::new()));
                    }
                }
                CloseEvent::Ended(thread, item) => {
                    let read = commands.ended(thread, item);
                    let first = match at {
                        Some(at) => ran[at].1.insert(item),
                        None => {
                            ran.push((thread, HashSet::from([item])));
                            true
                        }
                    };
                    assert_eq!(read, first, "{events:?}");
                }
                CloseEvent::RunEnded(thread) => {
                    let read = commands.run_ended(thread);
                    assert_eq!(read, at.is_some(), "{events:?}");
                    if let Some(at) = at {
                        ran.remove(at);
                    }
                }
            }
        }
    }
}

#[test]
fn invariant_a_settled_thread_reads_only_its_open_and_closed_links() {
    let mut draw = Draw::new(0x5EED_2304);
    for _ in 0..CASES {
        let linked = linked(&mut draw);
        let keys = unmerged_keys(&linked);
        let expected: Vec<Key> = linked
            .iter()
            .flat_map(|thread| &thread.pull_requests)
            .filter(|link| {
                !dismissed(link)
                    && matches!(link["snapshot"]["state"].as_str(), Some("open" | "closed"))
            })
            .filter_map(Key::of)
            .collect();
        assert_eq!(keys, expected, "{linked:?}");
    }
}

#[test]
fn invariant_a_new_link_reads_at_once_only_when_never_synced_and_not_dismissed() {
    let mut draw = Draw::new(0x5EED_2305);
    for _ in 0..CASES {
        let links: Vec<Value> = (0..draw.below(6)).map(|_| link(&mut draw)).collect();
        let payload = json!({ "pullRequests": links });
        let shown = synced_links(&payload);
        assert!(shown.iter().all(|link| !dismissed(link)), "{payload}");
        assert_eq!(
            shown.len(),
            links.iter().filter(|link| !dismissed(link)).count(),
            "{payload}"
        );
        for link in unsynced(&shown) {
            assert!(link["snapshot"].is_null(), "{payload}");
        }
        assert_eq!(
            unsynced(&shown).len(),
            shown
                .iter()
                .filter(|link| link["snapshot"].is_null())
                .count()
        );
    }
}

#[test]
fn invariant_a_push_clears_only_an_answer_a_watch_holds_once_per_push() {
    let mut draw = Draw::new(0x5EED_2306);
    for _ in 0..CASES {
        let linked = linked(&mut draw);
        let answered = linked
            .iter()
            .flat_map(|thread| &thread.pull_requests)
            .any(|link| link["watch"].get("checksPending").is_some());
        assert_eq!(checks_answered(&linked), answered, "{linked:?}");
    }
    // A repeated settlement of one push names one command; another push names another.
    assert_eq!(checks_reopen_id("t1", "i1"), checks_reopen_id("t1", "i1"));
    assert_ne!(checks_reopen_id("t1", "i1"), checks_reopen_id("t1", "i2"));
    assert_ne!(checks_reopen_id("t1", "i1"), checks_reopen_id("t2", "i1"));
}

#[test]
fn invariant_a_created_pull_request_links_with_one_command_per_shell_command() {
    let key = |number| Key {
        host: "github.com".into(),
        repository: "o/r".into(),
        number,
    };
    let url = "https://github.com/o/r/pull/1";
    let link = created_link("t1", "i1", &key(1), url);
    assert_eq!(link["source"], "created");
    assert_eq!(link["threadId"], "t1");
    assert_eq!(Key::of(&link), Some(key(1)));
    assert_eq!(link["url"], url);
    assert_eq!(link, created_link("t1", "i1", &key(1), url));
    let ids: HashSet<Value> = [
        created_link("t1", "i1", &key(1), url),
        created_link("t1", "i2", &key(1), url),
        created_link("t2", "i1", &key(1), url),
        created_link("t1", "i1", &key(2), url),
    ]
    .iter()
    .map(|command| command["commandId"].clone())
    .collect();
    assert_eq!(ids.len(), 4);
}

#[test]
fn invariant_a_stack_answer_is_a_native_stack_none_or_unread() {
    let mut draw = Draw::new(0x5EED_2307);
    for _ in 0..CASES {
        let answer = match draw.below(5) {
            0 => Value::Null,
            1 => json!("stack"),
            2 => json!([1]),
            _ => json!({ "id": format!("s{}", draw.below(3)), "kind": "other", "layers": [] }),
        };
        match native_stack(answer.clone()) {
            None => assert!(!answer.is_null() && !answer.is_object(), "{answer}"),
            Some(Value::Null) => assert!(answer.is_null()),
            Some(stack) => {
                // The host's fields win over the kind, as upstream spreads them after it.
                assert_eq!(stack["kind"], answer["kind"]);
                assert_eq!(stack["id"], answer["id"]);
            }
        }
    }
}

#[test]
fn invariant_only_an_ended_run_or_a_link_change_settles_a_thread_sooner() {
    const KINDS: &[&str] = &[
        "turn-item.updated",
        "run.updated",
        "thread.pull-request-link-updated",
        "thread.pull-request-synced",
        "thread.settled",
    ];
    const STATUSES: &[&str] = &[
        "pending",
        "running",
        "waiting",
        "completed",
        "failed",
        "cancelled",
        "interrupted",
        "rolled_back",
    ];
    for kind in KINDS {
        for status in STATUSES {
            let payload = json!({ "status": status });
            let ended = matches!(
                *status,
                "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back"
            );
            let expected = (*kind == "run.updated" && ended)
                || matches!(
                    *kind,
                    "thread.pull-request-link-updated" | "thread.pull-request-synced"
                );
            assert_eq!(settles_soon(kind, &payload), expected, "{kind} {status}");
        }
    }
}
