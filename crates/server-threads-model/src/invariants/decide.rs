//! What a thread visit and a deletion decide, on threads drawn in every state a command meets:
//! archived or not, pinned, settled, snoozed, visited, with live and ended provider sessions.

use serde_json::{Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::decide::{deletion, side_chat_follows, visit};
use crate::threads::plan::{Plan, Refusal};
use crate::threads::work::BoundSession;

const ID: &str = "t1";
const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
/// 2026-12-02T08:00:00.000Z, after the thread was created.
const BASE: i64 = 1_796_198_400_000;
const HOUR: i64 = 60 * 60 * 1000;

fn at(draw: &mut Draw) -> Value {
    Value::String(iso(BASE + draw.below(48) as i64 * HOUR))
}

/// A thread in a drawn state, each time field before or after `BASE + 24h`.
fn thread(draw: &mut Draw) -> Thread {
    let mut thread = Thread::decode(STORED).unwrap();
    if draw.below(3) == 0 {
        let archived = at(draw);
        thread.set("archivedAt", archived);
    }
    if draw.below(3) == 0 {
        let pinned = at(draw);
        thread.set("pinnedAt", pinned);
        thread.set("pinOrderKey", json!("a1"));
    }
    if draw.below(3) == 0 {
        let settled = at(draw);
        thread.set("settledOverride", json!("settled"));
        thread.set("settledAt", settled);
    } else if draw.below(2) == 0 {
        thread.set("settledOverride", json!("active"));
    }
    if draw.below(3) == 0 {
        let (until, snoozed) = (at(draw), at(draw));
        thread.set("snoozedUntil", until);
        thread.set("snoozedAt", snoozed);
    }
    if draw.below(2) == 0 {
        let visited = at(draw);
        thread.set("lastVisitedAt", visited);
    }
    thread
}

fn sessions(draw: &mut Draw) -> Vec<BoundSession> {
    (0..draw.below(4))
        .map(|index| BoundSession {
            id: format!("s{index}"),
            driver: "codex".to_owned(),
            provider_instance_id: "codex".to_owned(),
            status: (*draw.pick(&["ready", "running", "stopped", "error"])).to_owned(),
            switches_runtime_mode: draw.below(2) == 0,
            hosts_many_threads: false,
        })
        .collect()
}

fn kinds(plan: &Plan) -> Vec<&str> {
    plan.effects
        .iter()
        .map(|effect| effect.request["type"].as_str().unwrap_or_default())
        .collect()
}

#[test]
fn invariant_a_deleted_thread_takes_no_visit() {
    let mut draw = Draw::new(0x5EED_0201);
    for _ in 0..CASES {
        let mut deleted = thread(&mut draw);
        let deleted_at = at(&mut draw);
        deleted.set("deletedAt", deleted_at);
        let now = BASE + draw.below(72) as i64 * HOUR;
        assert_eq!(
            visit(ID, &deleted, &iso(now), draw.below(2) == 0, None, now).err(),
            Some(Refusal::Dispatch(format!("Thread {ID} is deleted.")))
        );
    }
}

#[test]
fn invariant_a_visit_never_moves_the_last_visit_back() {
    let mut draw = Draw::new(0x5EED_0205);
    for _ in 0..CASES {
        let thread = thread(&mut draw);
        let visited = BASE + draw.below(48) as i64 * HOUR;
        let opened = draw.below(2) == 0;
        let now = BASE + 48 * HOUR;
        let plan = visit(ID, &thread, &iso(visited), opened, None, now).unwrap();
        let last = thread.millis("lastVisitedAt");
        let Some(event) = plan.events.first() else {
            assert!(!opened && last.is_some_and(|last| visited <= last));
            continue;
        };
        let expected = iso(last.map_or(visited, |last| last.max(visited)));
        assert_eq!(event.payload["lastVisitedAt"], json!(expected));
        assert_eq!(event.payload.contains_key("opens"), opened);
    }
}

#[test]
fn invariant_side_chats_follow_only_their_parents_archive() {
    let mut draw = Draw::new(0x5EED_0206);
    for _ in 0..CASES {
        let mut time = || (draw.below(3) > 0).then(|| draw.below(10) as i64);
        let (side_chat, parent) = (time(), time());
        assert_eq!(
            side_chat_follows(true, side_chat, parent),
            side_chat.is_none()
        );
        let restores = side_chat_follows(false, side_chat, parent);
        assert_eq!(
            restores,
            side_chat.is_some() && parent.is_some() && side_chat >= parent,
            "{side_chat:?} {parent:?}"
        );
    }
}

#[test]
fn invariant_a_deletion_purges_last_after_every_cleanup() {
    let mut draw = Draw::new(0x5EED_0207);
    for _ in 0..CASES {
        let thread = thread(&mut draw);
        let bound = sessions(&mut draw);
        let attachments: Vec<String> = (0..draw.below(3)).map(|i| format!("a{i}")).collect();
        let now = BASE + draw.below(72) as i64 * HOUR;
        let plan = deletion(&thread, &bound, &attachments, "c", now).unwrap();
        let deleted = &plan.events[0].payload;
        assert_eq!(plan.events[0].kind, "thread.deleted");
        assert!(deleted["deletedAt"].is_string());
        assert_eq!(deleted["updatedAt"], json!(iso(now)));
        // An errored session can still own a live runtime, so only stopped ones stay.
        let live = bound
            .iter()
            .filter(|session| session.status != "stopped")
            .count();
        assert_eq!(plan.events.len(), 1 + live);
        let kinds = kinds(&plan);
        let mut expected = vec!["provider-session.detach"; live];
        expected.extend([
            "scheduled-tasks.cleanup",
            "terminal.cleanup",
            "preview.cleanup",
        ]);
        if !attachments.is_empty() {
            expected.push("attachment.cleanup");
        }
        expected.push("thread-content.purge");
        assert_eq!(kinds, expected);
    }
}
