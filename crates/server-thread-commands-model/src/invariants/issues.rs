//! Invariants for `threads::issues`: only a thread or client in Default mode with current access
//! writes issues, a thread changes only its own links while its credential is live, an issue is
//! linked once however its host and scope are written, and an unlink undoes a link.

use serde_json::{Value, json};
use tern_server_projection_model::thread::Unreadable;

use super::{CASES, Draw, limit, writable};
use crate::threads::issues::{
    Snapshot, change, client_may_write, resolved_in, synced, thread_may_link, thread_may_write,
};

const NOW: &str = "2026-12-02T08:00:00.000Z";
const HOSTS: &[&str] = &["github.com", "GitHub.com", " github.com "];
const SCOPES: &[&str] = &["acme/demo", "Acme/Demo", "acme/other"];
const KEYS: &[&str] = &["1", "2", " 2"];

fn identity(draw: &mut Draw) -> Value {
    json!({
        "projectId": "p1", "tracker": "github", "host": draw.pick(HOSTS),
        "scope": draw.pick(SCOPES), "key": draw.pick(KEYS),
    })
}

fn normal(issue: &Value) -> (String, String, String) {
    let text = |key: &str| issue[key].as_str().unwrap().trim().to_lowercase();
    (text("host"), text("scope"), text("key"))
}

fn snapshot() -> Option<Snapshot> {
    Some(Snapshot {
        url: "https://github.com/acme/demo/issues/1".into(),
        title: "Crash".into(),
    })
}

#[test]
fn invariant_only_default_mode_with_current_access_writes_issues() {
    let mut draw = Draw::new(0x5EED_4611);
    for _ in 0..CASES {
        let mut caller = writable(&mut draw);
        let linked = draw.below(3) == 0;
        caller.set(
            "linkOrigin",
            if linked {
                json!({ "sessionId": "s1" })
            } else {
                Value::Null
            },
        );
        let project = *draw.pick(&[None, Some("p1"), Some("p2")]);
        let default = caller.text("interactionMode") == Some("default");
        assert_eq!(
            thread_may_write(Some(Ok(caller.clone())), project).is_ok(),
            default && !linked && project == Some("p1"),
            "{caller:?} {project:?}"
        );
        let (asked, granted) = (limit(&mut draw), draw.below(2) == 0);
        assert_eq!(
            client_may_write(granted, &asked).is_ok(),
            granted && asked.interaction_mode == "default"
        );
        let bound = draw.below(2) == 0;
        let resolved = project.unwrap_or("p3");
        assert_eq!(
            resolved_in(&caller, resolved, bound).is_ok(),
            bound && resolved == "p1"
        );
    }
    assert!(thread_may_write(None, Some("p1")).is_err());
    assert!(thread_may_write(Some(Err(Unreadable)), Some("p1")).is_err());
}

#[test]
fn invariant_a_thread_changes_only_its_own_links_while_its_credential_is_live() {
    for live in [true, false] {
        assert_eq!(thread_may_link("t1", "t1", || live).is_ok(), live);
        let other = thread_may_link("t1", "t2", || panic!("asked for another thread"));
        assert!(other.is_err());
    }
}

#[test]
fn invariant_an_issue_is_linked_once_and_an_unlink_removes_only_it() {
    let mut draw = Draw::new(0x5EED_4612);
    for _ in 0..CASES {
        let mut thread = writable(&mut draw);
        if draw.below(4) != 0 {
            thread.set("issues", json!([]));
        }
        let mut expected: Vec<(String, String, String)> = Vec::new();
        for _ in 0..8 {
            let issue = identity(&mut draw);
            let key = normal(&issue);
            let present = expected.contains(&key);
            let link = draw.below(3) != 0;
            let requested = (draw.below(2) == 0).then(|| "https://asked".to_owned());
            let changed = change(
                &thread,
                issue.clone(),
                requested.clone(),
                if link { snapshot() } else { None },
                NOW,
            )
            .unwrap();
            let answered = if link { "alreadyLinked" } else { "wasLinked" };
            assert_eq!(changed.result[answered], json!(present), "{issue}");
            // Nothing is written when the links are already as asked.
            assert_eq!(changed.links.is_some(), link != present, "{issue}");
            if link {
                let url = requested.unwrap_or_else(|| snapshot().unwrap().url);
                assert_eq!(changed.result["url"], json!(url));
            }
            let Some((command, links)) = changed.links else {
                continue;
            };
            if link {
                assert_eq!(command, "thread.issue.link");
                expected.push(key);
                let added = links.last().unwrap();
                assert_eq!(added["title"], "Crash");
                assert_eq!(added["url"], changed.result["url"]);
                assert_eq!(added["linkedAt"], NOW);
            } else {
                assert_eq!(command, "thread.issue.unlink");
                expected.retain(|other| *other != key);
            }
            assert_eq!(links.iter().map(normal).collect::<Vec<_>>(), expected);
            let plan = synced(thread.clone(), links.clone(), NOW).unwrap();
            assert_eq!(plan.events[0].payload["issues"], json!(links));
            assert_eq!(plan.events[0].payload["updatedAt"], NOW);
            thread.set("issues", json!(links));
        }
    }
}

#[test]
fn invariant_stored_issue_links_that_are_no_list_are_never_overwritten() {
    let mut draw = Draw::new(0x5EED_4613);
    let mut thread = writable(&mut draw);
    for stored in [Value::Null, json!({}), json!("links")] {
        thread.set("issues", stored);
        for snapshot in [snapshot(), None] {
            assert!(change(&thread, identity(&mut draw), None, snapshot, NOW).is_err());
        }
    }
}
