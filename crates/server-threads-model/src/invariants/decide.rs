//! What a thread command decides, on threads drawn in every state a command meets: archived or
//! not, pinned, settled, snoozed, visited, with live and ended provider sessions.

use serde_json::{Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::decide::{Facts, Mutation, deletion, mutate, side_chat_follows, visit};
use crate::threads::plan::{Plan, Refusal};
use crate::threads::work::{BoundSession, Work};

const ID: &str = "t1";
const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
/// 2026-12-02T08:00:00.000Z, after the thread was created.
const BASE: i64 = 1_796_198_400_000;
const HOUR: i64 = 60 * 60 * 1000;

/// The mutations that read nothing but the thread and its records.
const MUTATIONS: &[Mutation<'static>] = &[
    Mutation::Archive,
    Mutation::Unarchive,
    Mutation::Pin { order_key: None },
    Mutation::Pin {
        order_key: Some("a0"),
    },
    Mutation::Unpin,
    Mutation::PinReorder { order_key: "a1" },
    Mutation::ActiveReorder { order_key: "a2" },
    Mutation::Settle {
        expected_latest_run_id: None,
        settled_at: None,
    },
    Mutation::Unsettle {
        restore_unsettled_at: None,
    },
    Mutation::Unsnooze,
    Mutation::RuntimeModeSet {
        runtime_mode: "approval-required",
    },
    Mutation::InteractionModeSet {
        interaction_mode: "plan",
    },
    Mutation::MetadataUpdate {
        title: Some("Two"),
        regenerate_title: None,
        limit_recovery: None,
    },
];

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

fn facts(thread: Thread, sessions: Vec<BoundSession>) -> Facts {
    let mut facts = Facts::new(thread, Work::default());
    facts.bound_sessions = sessions;
    facts
}

fn kinds(plan: &Plan) -> Vec<&str> {
    plan.effects
        .iter()
        .map(|effect| effect.request["type"].as_str().unwrap_or_default())
        .collect()
}

#[test]
fn invariant_a_deleted_thread_takes_no_change() {
    let mut draw = Draw::new(0x5EED_0201);
    for _ in 0..CASES {
        let mut deleted = thread(&mut draw);
        let deleted_at = at(&mut draw);
        deleted.set("deletedAt", deleted_at);
        let now = BASE + draw.below(72) as i64 * HOUR;
        let mutation = draw.pick(MUTATIONS);
        assert_eq!(
            mutate(
                "c",
                ID,
                mutation,
                &facts(deleted.clone(), sessions(&mut draw)),
                now
            )
            .err(),
            Some(Refusal::Dispatch(format!("Thread {ID} is deleted."))),
            "{mutation:?}"
        );
        let visited = iso(now);
        assert_eq!(
            visit(ID, &deleted, &visited, draw.below(2) == 0, None, now).err(),
            Some(Refusal::Dispatch(format!("Thread {ID} is deleted.")))
        );
    }
}

#[test]
fn invariant_a_change_commits_the_thread_it_leaves_first_and_detaches_live_sessions_last() {
    let mut draw = Draw::new(0x5EED_0202);
    for _ in 0..CASES {
        let before = thread(&mut draw);
        let bound = sessions(&mut draw);
        let now = BASE + draw.below(72) as i64 * HOUR;
        let mutation = draw.pick(MUTATIONS);
        let Ok(plan) = mutate(
            "c",
            ID,
            mutation,
            &facts(before.clone(), bound.clone()),
            now,
        ) else {
            continue;
        };
        let event = &plan.events[0];
        assert_eq!(event.thread_id, ID, "{mutation:?}");
        assert_eq!(event.occurred_at, iso(now), "{mutation:?}");
        assert_eq!(event.thread.as_ref(), Some(&event.payload), "{mutation:?}");
        // What the event commits is a thread the store can read back exactly.
        let committed = Thread(event.payload.clone());
        assert_eq!(
            committed.encode().ok(),
            Some(event.payload.clone()),
            "{mutation:?}"
        );
        assert_eq!(committed.get("createdAt"), before.get("createdAt"));
        let live: Vec<&str> = bound
            .iter()
            .filter(|session| session.status != "stopped" && session.status != "error")
            .filter(|session| match mutation {
                Mutation::Archive | Mutation::Settle { .. } => true,
                Mutation::RuntimeModeSet { .. } => !session.switches_runtime_mode,
                _ => false,
            })
            .map(|session| session.id.as_str())
            .collect();
        let detached: Vec<&str> = plan.events[1..]
            .iter()
            .map(|event| {
                assert_eq!(event.kind, "provider-session.detached", "{mutation:?}");
                event.payload["providerSessionId"]
                    .as_str()
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(detached, live, "{mutation:?}");
        let revokes = matches!(mutation, Mutation::Archive);
        for effect in plan
            .effects
            .iter()
            .filter(|effect| effect.request["type"] == "provider-session.detach")
        {
            assert_eq!(
                effect.request.get("revokeMcpCredential") == Some(&json!(true)),
                revokes,
                "{mutation:?}"
            );
        }
        if revokes {
            assert_eq!(kinds(&plan).last(), Some(&"terminal.cleanup"));
        }
    }
}

#[test]
fn invariant_settling_a_settled_thread_keeps_its_settlement() {
    let settle = Mutation::Settle {
        expected_latest_run_id: None,
        settled_at: None,
    };
    let mut draw = Draw::new(0x5EED_0203);
    for _ in 0..CASES {
        let mut thread = thread(&mut draw);
        thread.set("archivedAt", Value::Null);
        let first_at = BASE + draw.below(72) as i64 * HOUR;
        let Ok(first) = mutate("c1", ID, &settle, &facts(thread, Vec::new()), first_at) else {
            continue;
        };
        let settled = Thread(first.events[0].payload.clone());
        let later = first_at + 1 + draw.below(72) as i64 * HOUR;
        let again = mutate(
            "c2",
            ID,
            &settle,
            &facts(settled.clone(), Vec::new()),
            later,
        )
        .unwrap();
        let resettled = &again.events[0].payload;
        assert_eq!(resettled.get("settledAt"), settled.get("settledAt"));
        assert_eq!(resettled.get("updatedAt"), settled.get("updatedAt"));
        assert_eq!(resettled.get("settledOverride"), Some(&json!("settled")));
    }
}

#[test]
fn invariant_a_snooze_wakes_only_in_the_future() {
    let mut draw = Draw::new(0x5EED_0204);
    for _ in 0..CASES {
        let mut thread = thread(&mut draw);
        thread.set("archivedAt", Value::Null);
        let now = BASE + draw.below(72) as i64 * HOUR;
        let until = BASE + draw.below(72) as i64 * HOUR;
        let snoozed_until = iso(until);
        let snooze = Mutation::Snooze {
            snoozed_until: &snoozed_until,
        };
        match mutate("c", ID, &snooze, &facts(thread, Vec::new()), now) {
            Ok(plan) => {
                assert!(until > now, "{until} {now}");
                let payload = &plan.events[0].payload;
                assert_eq!(payload["snoozedUntil"], json!(snoozed_until));
                assert_eq!(payload["snoozedAt"], json!(iso(now)));
            }
            Err(refusal) => {
                assert!(until <= now, "{until} {now}");
                assert_eq!(
                    refusal,
                    Refusal::Dispatch(format!(
                        "Thread {ID} snooze wake time {snoozed_until} is not in the future."
                    ))
                );
            }
        }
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
