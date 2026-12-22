//! Invariants for `threads::pull_requests`: a link leaves the pull request linked once and every
//! other link as it was, an unlink hides it and leaves a tombstone for a stack's layer, the
//! legacy pull request stays only while a visible link shares its key, and a deleted thread or
//! one above the agent's modes is refused.

use serde_json::{Map, Value, json};
use tern_server_projection_model::pull_requests::Key;
use tern_server_projection_model::thread::Thread;

use super::{CASES, Draw, limit, within, writable};
use crate::threads::plan::Refusal;
use crate::threads::pull_request_sync::visible;
use crate::threads::pull_requests::{Link, decide};
use crate::threads::watches::LINK_SOURCES;

const NOW: &str = "2026-12-02T08:00:00.000Z";
const REPOSITORIES: &[&str] = &["acme/demo", "Acme/Demo", "acme/other"];

/// Stands in for the URL parsing `tern-server-vcs` does.
fn legacy_key(link: &Value) -> Option<Key> {
    Key::of(link)
}

fn pull_request(draw: &mut Draw) -> Value {
    let number = 1 + draw.below(3);
    json!({
        "host": "github.com", "repository": draw.pick(REPOSITORIES), "number": number,
        "url": format!("https://github.com/pull/{number}"),
    })
}

/// Distinct links, some of them layers of a stack or watched.
fn links(draw: &mut Draw) -> Vec<Value> {
    let mut links: Vec<Value> = Vec::new();
    for _ in 0..draw.below(5) {
        let mut link = pull_request(draw);
        if links.iter().any(|other| Key::of(other) == Key::of(&link)) {
            continue;
        }
        link["source"] = json!(draw.pick(LINK_SOURCES));
        link["linkedAt"] = json!("2026-12-01T00:00:00.000Z");
        link["snapshot"] = Value::Null;
        link["stack"] = if draw.below(4) == 0 {
            json!({ "layers": [{ "number": 1 + draw.below(3) }] })
        } else {
            Value::Null
        };
        if draw.below(3) == 0 {
            link["watch"] = json!({ "status": "watching" });
        }
        links.push(link);
    }
    links
}

fn command(draw: &mut Draw, kind: &str) -> Link {
    let mut command = pull_request(draw);
    command["type"] = json!(kind);
    command["commandId"] = json!("c1");
    command["threadId"] = json!("t1");
    command["source"] = json!(draw.pick(LINK_SOURCES));
    Link::read(&command).expect("the command decodes")
}

fn thread(draw: &mut Draw) -> Thread {
    let mut thread = writable(draw);
    thread.set("pullRequests", json!(links(draw)));
    for field in ["linkedPullRequest", "branchPullRequest"] {
        if draw.below(2) == 0 {
            thread.set(field, pull_request(draw));
        }
    }
    thread
}

fn decided(link: &Link, thread: &Thread) -> Map<String, Value> {
    let plan = decide(link, thread.clone(), None, legacy_key, NOW).expect("the link applies");
    assert_eq!(plan.events.len(), 1);
    assert_eq!(plan.events[0].kind, "thread.pull-request-synced");
    plan.events[0].payload.clone()
}

fn linked(payload: &Map<String, Value>) -> &[Value] {
    payload["pullRequests"].as_array().unwrap()
}

fn key(link: &Value) -> Key {
    Key::of(link).unwrap()
}

/// The links but the one `key` names, in order.
fn others<'a>(links: &'a [Value], named: &Key) -> Vec<&'a Value> {
    links.iter().filter(|link| key(link) != *named).collect()
}

/// A legacy pull request stays only while a visible link shares its key.
fn check_legacy(before: &Thread, after: &Map<String, Value>) {
    let legacy = before.get("linkedPullRequest").unwrap_or(&Value::Null);
    let shared = !legacy.is_null()
        && linked(after)
            .iter()
            .any(|link| visible(link) && key(link) == key(legacy));
    let expected = if shared { legacy } else { &Value::Null };
    assert_eq!(&after["linkedPullRequest"], expected, "{after:?}");
}

#[test]
fn invariant_a_link_leaves_the_pull_request_linked_once_and_every_other_link_as_it_was() {
    let mut draw = Draw::new(0x5EED_4621);
    for _ in 0..CASES {
        let before = thread(&mut draw);
        let link = command(&mut draw, "thread.pull-request.link");
        let source = link.fields["source"].as_str().unwrap();
        let named = key(&Value::Object(link.fields.clone()));
        let was = before.get("pullRequests").unwrap().as_array().unwrap();
        let held = was.iter().find(|other| key(other) == named);
        let after = decided(&link, &before);
        let label = format!("{link:?} {was:?} {after:?}");
        // A pull request already linked stays so; only a dismissed one can be linked again, and
        // never by the stack it was dismissed from.
        if held.is_some_and(|held| visible(held) || source.starts_with("stack")) {
            assert_eq!(linked(&after), was, "{label}");
            assert_eq!(after["updatedAt"], *before.get("updatedAt").unwrap());
            continue;
        }
        let entry = linked(&after).last().unwrap();
        assert_eq!(key(entry), named, "{label}");
        assert_eq!(entry["source"], source, "{label}");
        assert_eq!(entry["url"], link.fields["url"], "{label}");
        assert_eq!(after["updatedAt"], NOW);
        let mut rest = others(linked(&after), &named);
        assert_eq!(rest.len(), linked(&after).len() - 1, "{label}");
        // The branch's pull request, which showed until now, is kept as a link of its own when a
        // user links another or a run opens one in another repository.
        let branch = before.get("branchPullRequest").map(key);
        let keeps_branch = !was.iter().any(visible)
            && branch.as_ref().is_some_and(|branch| {
                *branch != named
                    && !was.iter().any(|other| key(other) == *branch)
                    && (source == "manual"
                        || source == "created" && branch.repository != named.repository)
            });
        if keeps_branch {
            let kept = rest.remove(0);
            assert_eq!(Some(key(kept)), branch, "{label}");
            assert_eq!(kept["source"], "manual", "{label}");
        }
        assert_eq!(rest, others(was, &named), "{label}");
        check_legacy(&before, &after);
    }
}

#[test]
fn invariant_an_unlink_hides_the_pull_request_and_keeps_a_tombstone_for_a_stacks_layer() {
    let mut draw = Draw::new(0x5EED_4622);
    for _ in 0..CASES {
        let before = thread(&mut draw);
        let link = command(&mut draw, "thread.pull-request.unlink");
        let named = key(&Value::Object(link.fields.clone()));
        let was = before.get("pullRequests").unwrap().as_array().unwrap();
        let after = decided(&link, &before);
        let label = format!("{link:?} {was:?} {after:?}");
        assert_eq!(
            others(linked(&after), &named),
            others(was, &named),
            "{label}"
        );
        let Some(held) = was.iter().find(|other| key(other) == named) else {
            assert_eq!(linked(&after), was, "{label}");
            assert_eq!(after["updatedAt"], *before.get("updatedAt").unwrap());
            continue;
        };
        let layer = held["source"] == "stack"
            || !held["stack"].is_null()
            || was.iter().any(|other| {
                key(other).repository == named.repository
                    && other["stack"]["layers"][0]["number"].as_u64() == Some(named.number)
            });
        let left = linked(&after).iter().find(|other| key(other) == named);
        assert_eq!(left.is_some(), layer, "{label}");
        if let Some(left) = left {
            assert!(!visible(left), "{label}");
            // The watch ends with the link, and its last state stays for a link made again.
            assert!(left.get("watch").is_none(), "{label}");
            assert_eq!(left.get("endedWatch"), held.get("watch"), "{label}");
        }
        check_legacy(&before, &after);
    }
}

#[test]
fn invariant_a_deleted_thread_or_one_above_the_agents_modes_is_never_linked() {
    let mut draw = Draw::new(0x5EED_4623);
    for _ in 0..CASES {
        let mut target = thread(&mut draw);
        let deleted = draw.below(4) == 0;
        if deleted {
            target.set("deletedAt", json!("2026-12-02T07:59:00.000Z"));
        }
        let asked = (draw.below(3) != 0).then(|| limit(&mut draw));
        let kind = *draw.pick(&["thread.pull-request.link", "thread.pull-request.unlink"]);
        let link = command(&mut draw, kind);
        let (runtime, interaction) = (target.text("runtimeMode"), target.text("interactionMode"));
        let allowed = asked
            .as_ref()
            .is_none_or(|asked| within(asked, runtime, interaction));
        let label = format!("{target:?} {asked:?}");
        match decide(&link, target, asked.as_ref(), legacy_key, NOW) {
            Ok(_) => assert!(!deleted && allowed, "{label}"),
            Err(Refusal::Dispatch(message)) => {
                assert!(deleted, "{label}");
                assert_eq!(message, "Thread t1 is deleted.");
            }
            Err(refusal) => assert!(!deleted && !allowed, "{label} {refusal:?}"),
        }
    }
}

#[test]
fn invariant_a_thread_from_before_links_keeps_its_legacy_pull_request_as_a_link() {
    let mut draw = Draw::new(0x5EED_4624);
    for _ in 0..CASES {
        let mut before = writable(&mut draw);
        before.remove("pullRequests");
        let legacy = pull_request(&mut draw);
        before.set("linkedPullRequest", legacy.clone());
        let link = command(&mut draw, "thread.pull-request.link");
        let after = decided(&link, &before);
        let named = key(&Value::Object(link.fields.clone()));
        if named == key(&legacy) {
            // It is linked already, so the thread stays as it was stored.
            assert!(!after.contains_key("pullRequests"), "{after:?}");
            assert_eq!(after["linkedPullRequest"], legacy);
            continue;
        }
        let kept = linked(&after).iter().any(|link| key(link) == key(&legacy));
        assert!(kept, "{after:?}");
        assert_eq!(linked(&after).last().map(key), Some(named));
        assert_eq!(after["linkedPullRequest"], legacy);
    }
}
