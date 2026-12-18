//! Invariants for `threads::watches`: a watch reaches only a thread that may watch and asks
//! whether Stop reached a run only for an agent's watch; watching leaves the pull request watched
//! once and keeps a watch already running, and unwatching ends it into `endedWatch`; a sync writes
//! only the watches still read, keeps the agent's `until`, and wakes only an active thread whose
//! first pull request did not end; a push forgets only whether checks ran; a link sync replaces
//! only its link's snapshot and stack; a queued wake is stale only when every pull request moved
//! on, is rebuilt from exactly the current ones, and reads its thread only when it could change;
//! a wake's notice stamps every watch once; and a decoded request names a normalized key.

use serde_json::{Map, Value, json};
use tern_server_projection_model::pull_requests::{Key, normalize_key};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::control::latest_executed;
use crate::threads::plan::{Plan, Refusal};
use crate::threads::watches::{
    LinkSync, OwedWake, WakeContext, WatchEntry, WatchRequest, checks_reopen, current_wake,
    is_monitor_wake, link_sync, stale_wake, sync, wake_notification, watch,
};

const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
const ID: &str = "t1";
/// 2026-12-02T08:00:00.000Z, after the thread was created.
const BASE: i64 = 1_796_198_400_000;
const MINUTE: i64 = 60 * 1000;
/// The pull requests a thread links, as GitHub names them.
const KEYS: &[(&str, &str, u64)] = &[
    ("github.com", "fake/repo", 1),
    ("github.com", "fake/repo", 2),
    ("github.com", "other/repo", 7),
];
const SOURCES: &[&str] = &["manual", "created", "agent", "stack", "stack-dismissed"];

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn key(index: usize) -> Key {
    let (host, repository, number) = KEYS[index];
    normalize_key(host, repository, number)
}

fn key_of(link: &Value) -> Option<Key> {
    Key::of(link)
}

fn visible(link: &Value) -> bool {
    link["source"] != "stack-dismissed"
}

/// A time a few minutes either side of `BASE`.
fn at(draw: &mut Draw) -> i64 {
    BASE + (draw.below(9) as i64 - 4) * MINUTE
}

/// A watch started at `started_at`, in the states a read leaves it.
fn watch_at(draw: &mut Draw, started_at: i64) -> Value {
    let mut watch = map(json!({
        "startedAt": iso(started_at),
        "headSha": *draw.pick(&[Value::Null, json!("a"), json!("b")]),
        "failedChecks": [],
        "passed": draw.below(2) == 0,
        "passedChecks": [],
        "remarksThrough": iso(started_at),
        "remarkIds": [],
        "conflicting": draw.below(4) == 0,
        "wakes": draw.below(3),
    }));
    if draw.below(2) == 0 {
        watch.insert("checksPending".into(), json!(draw.below(2) == 0));
    }
    if draw.below(3) == 0 {
        watch.insert("until".into(), json!("merged"));
    }
    if draw.below(4) == 0 {
        watch.insert("awaitingBaseline".into(), json!("checks"));
    }
    Value::Object(watch)
}

/// The host's snapshot of a pull request, or none yet.
fn snapshot(draw: &mut Draw) -> Value {
    if draw.below(3) == 0 {
        return Value::Null;
    }
    let mut snapshot = map(json!({
        "state": *draw.pick(&["open", "closed", "merged"]),
        "title": "Change",
        "headBranch": "feature",
        "baseBranch": "main",
        "isDraft": false,
        "updatedAt": null,
        "syncedAt": iso(at(draw)),
    }));
    if draw.below(2) == 0 {
        snapshot.insert(
            "checksState".into(),
            json!(*draw.pick(&["passing", "failing", "pending"])),
        );
    }
    Value::Object(snapshot)
}

/// The thread's links: each pull request at most once, in any source, some watched, some with a
/// watch that ended.
fn links(draw: &mut Draw) -> Vec<Value> {
    let linked: Vec<usize> = (0..KEYS.len()).filter(|_| draw.below(3) != 0).collect();
    linked
        .into_iter()
        .map(|index| {
            let (host, repository, number) = KEYS[index];
            let mut link = map(json!({
                "host": host,
                "repository": repository,
                "number": number,
                "url": format!("https://{host}/{repository}/pull/{number}"),
                "source": *draw.pick(SOURCES),
                "linkedAt": iso(BASE - 10 * MINUTE),
                "snapshot": snapshot(draw),
                "stack": null,
            }));
            if draw.below(2) == 0 {
                let started = at(draw);
                link.insert("watch".into(), watch_at(draw, started));
            }
            if draw.below(3) == 0 {
                let started = at(draw);
                link.insert("endedWatch".into(), watch_at(draw, started));
            }
            Value::Object(link)
        })
        .collect()
}

fn thread_with(links: &[Value]) -> Thread {
    let mut thread = Thread::decode(STORED).unwrap();
    thread.set("pullRequests", json!(links));
    thread
}

/// What may keep a thread from watching.
#[derive(Debug, Clone, Copy)]
struct Flags {
    deleted: bool,
    archived: bool,
    settled: bool,
    subagent: bool,
    native: bool,
}

fn flags(draw: &mut Draw) -> Flags {
    Flags {
        deleted: draw.below(6) == 0,
        archived: draw.below(6) == 0,
        settled: draw.below(6) == 0,
        subagent: draw.below(6) == 0,
        native: draw.below(2) == 0,
    }
}

fn flagged(mut thread: Thread, flags: Flags) -> Thread {
    if flags.deleted {
        thread.set("deletedAt", json!(iso(BASE)));
    }
    if flags.archived {
        thread.set("archivedAt", json!(iso(BASE)));
    }
    if flags.settled {
        thread.set("settledAt", json!(iso(BASE)));
    }
    if flags.subagent {
        thread.set(
            "lineage",
            json!({"parentThreadId": "t0", "relationshipToParent": "subagent", "rootThreadId": "t0"}),
        );
        if flags.native {
            thread.set("creationSource", json!("provider"));
        }
    }
    thread
}

fn links_after(plan: &Plan) -> Vec<Value> {
    let thread = plan.events.last().and_then(|event| event.thread.as_ref());
    thread
        .and_then(|thread| thread.get("pullRequests"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn find<'a>(links: &'a [Value], key: &Key) -> Option<&'a Value> {
    links
        .iter()
        .find(|link| visible(link) && key_of(link).as_ref() == Some(key))
}

fn request(draw: &mut Draw) -> WatchRequest {
    let link = (draw.below(2) == 0).then(|| {
        map(json!({
            "url": "https://github.com/fake/repo/pull/9",
            "source": *draw.pick(&["agent", "manual", "created"]),
        }))
    });
    WatchRequest {
        key: key(draw.below(KEYS.len())),
        watching: draw.below(4) != 0,
        until: draw
            .pick(&[None, Some("checks"), Some("merged")])
            .map(str::to_owned),
        checks_pending: *draw.pick(&[None, Some(true), Some(false)]),
        link,
    }
}

fn runs(draw: &mut Draw) -> Vec<Map<String, Value>> {
    (1..=draw.below(4) as i64)
        .map(|ordinal| {
            map(json!({
                "id": format!("r{ordinal}"),
                "ordinal": ordinal,
                "status": *draw.pick(&["queued", "running", "completed", "cancelled"]),
                "startedAt": if draw.below(2) == 0 { json!(iso(BASE)) } else { Value::Null },
                "completedAt": Value::Null,
            }))
        })
        .collect()
}

#[test]
fn invariant_a_watch_reaches_only_a_thread_that_may_watch_and_asks_of_stop_only_for_an_agent() {
    let mut draw = Draw::new(0xA7C4_0001);
    for _ in 0..CASES {
        let flags = flags(&mut draw);
        let thread = flagged(thread_with(&links(&mut draw)), flags);
        let request = request(&mut draw);
        let drawn_runs = runs(&mut draw);
        let stopped = draw.below(2) == 0;
        let mut asked_runs = false;
        let mut asked_stop = None;
        let decided = watch::<()>(
            &thread,
            ID,
            &request,
            BASE,
            || {
                asked_runs = true;
                Ok(drawn_runs.clone())
            },
            |run| {
                asked_stop = Some(run.to_owned());
                Ok(stopped)
            },
        )
        .unwrap();
        let case = format!("{flags:?} {request:?} {drawn_runs:?}");
        let native = flags.subagent && flags.native;
        let barred =
            request.watching && (native || flags.archived || flags.settled || flags.subagent);
        if flags.deleted || barred {
            assert!(decided.is_err(), "{case}");
            assert!(!asked_runs && asked_stop.is_none(), "{case}");
            if flags.deleted {
                assert_eq!(
                    decided.err(),
                    Some(Refusal::Dispatch("Thread t1 is deleted.".into())),
                    "{case}"
                );
            }
            continue;
        }
        let agent = request.watching
            && request
                .link
                .as_ref()
                .is_some_and(|link| link["source"] == "agent");
        assert_eq!(asked_runs, agent, "{case}");
        let latest = latest_executed(&drawn_runs).and_then(|run| run["id"].as_str());
        assert_eq!(asked_stop.as_deref(), latest.filter(|_| agent), "{case}");
        let was_stopped = agent && latest.is_some() && stopped;
        match decided {
            Err(refusal) => {
                assert!(was_stopped, "{case}");
                assert_eq!(refusal, Refusal::Dispatch("Thread t1 was stopped.".into()));
            }
            Ok(plan) => {
                assert!(!was_stopped, "{case}");
                // Upstream commits the thread even when the watch did not change.
                assert_eq!(plan.events.len(), 1, "{case}");
                assert_eq!(plan.events[0].kind, "thread.pull-request-synced", "{case}");
            }
        }
    }
}

#[test]
fn invariant_watching_leaves_the_pull_request_watched_once_and_unwatching_ends_its_watch() {
    let mut draw = Draw::new(0xA7C4_0002);
    for _ in 0..CASES {
        let before = links(&mut draw);
        let thread = thread_with(&before);
        let request = request(&mut draw);
        let now = BASE + 30 * MINUTE;
        let plan = watch::<()>(&thread, ID, &request, now, || Ok(Vec::new()), |_| Ok(false))
            .unwrap()
            .unwrap();
        let after = links_after(&plan);
        let case = format!("{before:?} {request:?} -> {after:?}");
        let target = |link: &&Value| key_of(link).as_ref() == Some(&request.key);
        // Every other pull request's link stays as it was.
        let others = |links: &[Value]| -> Vec<Value> {
            links.iter().filter(|l| !target(l)).cloned().collect()
        };
        assert_eq!(others(&before), others(&after), "{case}");
        assert!(after.iter().filter(target).count() <= 1, "{case}");
        let old = find(&before, &request.key);
        let new = find(&after, &request.key);
        if !request.watching {
            assert_eq!(old.is_some(), new.is_some(), "{case}");
            if let (Some(old), Some(new)) = (old, new) {
                assert!(new.get("watch").is_none(), "{case}");
                let ended = old.get("watch").or(old.get("endedWatch"));
                assert_eq!(new.get("endedWatch"), ended, "{case}");
            }
            continue;
        }
        if old.is_none() && request.link.is_none() {
            assert_eq!(before, after, "{case}");
            continue;
        }
        let new = new.expect("a watch leaves the pull request linked");
        let watch = &new["watch"];
        match old.and_then(|old| old.get("watch")) {
            // A watch already running is kept, never restarted.
            Some(running) => assert_eq!(watch["startedAt"], running["startedAt"], "{case}"),
            None => {
                assert_eq!(watch["startedAt"], json!(iso(now)), "{case}");
                assert_eq!(watch["remarksThrough"], json!(iso(now)), "{case}");
                assert_eq!(watch["wakes"], json!(0), "{case}");
                assert_eq!(watch["remarkIds"], json!([]), "{case}");
                if request.checks_pending == Some(true) {
                    assert_eq!(watch["checksPending"], json!(true), "{case}");
                }
                if request.checks_pending == Some(false) {
                    assert!(watch.get("checksPending").is_none(), "{case}");
                }
            }
        }
        let until_before = old
            .and_then(|old| old.get("watch"))
            .and_then(|watch| watch.get("until"));
        match request.until.as_deref() {
            Some("merged") => assert_eq!(watch["until"], json!("merged"), "{case}"),
            Some(_) => assert!(watch.get("until").is_none(), "{case}"),
            None => assert_eq!(watch.get("until"), until_before, "{case}"),
        }
        // A watch that changed replaces the one that ended; one that did not leaves the link.
        if old.and_then(|old| old.get("watch")) == Some(watch) {
            assert_eq!(Some(new), old, "{case}");
        } else {
            assert!(new.get("endedWatch").is_none(), "{case}");
        }
    }
}

/// The entries a sync reads for the thread's watched links: some read for the watch that runs,
/// some for one that moved on, each ending or carrying a new state.
fn entries(draw: &mut Draw, links: &[Value]) -> Vec<WatchEntry> {
    let watched: Vec<&Value> = links
        .iter()
        .filter(|link| visible(link) && link.get("watch").is_some())
        .collect();
    let read: Vec<&Value> = watched
        .iter()
        .copied()
        .filter(|_| draw.below(3) != 0)
        .collect();
    let mut entries: Vec<WatchEntry> = read
        .into_iter()
        .map(|link| {
            let current = link["watch"]["startedAt"].as_str().unwrap().to_owned();
            let started_at = if draw.below(8) == 0 {
                iso(BASE + 60 * MINUTE)
            } else {
                current
            };
            let ends = draw.below(3) == 0;
            let started = tern_server_wire::time::parse_millis(&started_at).unwrap();
            WatchEntry {
                key: key_of(link).unwrap(),
                started_at,
                watch: (!ends).then(|| watch_at(draw, started)),
                checks_pending_before: *draw.pick(&[None, Some(true), Some(false)]),
                ended_watch: (ends && draw.below(2) == 0).then(|| watch_at(draw, started)),
                includes_remarks: draw.below(2) == 0,
            }
        })
        .collect();
    if entries.is_empty()
        && let Some(link) = watched.first()
    {
        let started_at = link["watch"]["startedAt"].as_str().unwrap().to_owned();
        let started = tern_server_wire::time::parse_millis(&started_at).unwrap();
        entries.push(WatchEntry {
            key: key_of(link).unwrap(),
            started_at,
            watch: Some(watch_at(draw, started)),
            checks_pending_before: None,
            ended_watch: None,
            includes_remarks: false,
        });
    }
    entries
}

fn ends(snapshot: Option<&Value>, started_at: &str) -> bool {
    crate::threads::watches::snapshot_ends_watch(snapshot, started_at)
}

#[test]
fn invariant_a_sync_writes_only_the_watches_still_read_and_wakes_only_an_active_thread() {
    let mut draw = Draw::new(0xA7C4_0003);
    let mut synced = 0;
    for _ in 0..CASES {
        let before = links(&mut draw);
        let entries = entries(&mut draw, &before);
        if entries.is_empty() {
            continue;
        }
        let flags = Flags {
            subagent: false,
            ..flags(&mut draw)
        };
        let thread = flagged(thread_with(&before), flags);
        let notification = draw
            .pick(&[
                None,
                Some(json!({"source": {"kind": "monitor"}})),
                Some(json!({"source": {"kind": "user"}})),
            ])
            .clone();
        let owes = draw.below(3) != 0;
        let wake = owes.then_some(OwedWake {
            notification: notification.as_ref(),
        });
        let decided = sync(thread, ID, &entries, wake, BASE);
        let case = format!("{flags:?} {before:?} {entries:?} {notification:?} {owes}");
        let moved = entries.iter().any(|entry| {
            find(&before, &entry.key).and_then(|link| link["watch"].get("startedAt"))
                != Some(&json!(entry.started_at))
        });
        let inactive = flags.archived || flags.settled;
        let monitor = owes
            && notification
                .as_ref()
                .is_some_and(|n| n["source"]["kind"] == "monitor");
        let outdated: Vec<bool> = entries
            .iter()
            .map(|entry| {
                monitor
                    && entry.watch.is_some()
                    && ends(
                        find(&before, &entry.key).and_then(|link| link.get("snapshot")),
                        &entry.started_at,
                    )
            })
            .collect();
        if moved || (owes && inactive) || (entries.len() > 1 && outdated.contains(&true)) {
            assert!(decided.is_err(), "{case}");
            continue;
        }
        if flags.deleted {
            assert_eq!(
                decided.err(),
                Some(Refusal::Dispatch("Thread t1 is deleted.".into())),
                "{case}"
            );
            continue;
        }
        let decided = decided.unwrap();
        synced += 1;
        assert_eq!(decided.wakes, owes && !outdated[0], "{case}");
        // One link event per watch read, in the order read.
        assert_eq!(decided.plan.events.len(), entries.len(), "{case}");
        let after = links_after(&decided.plan);
        for (entry, event) in entries.iter().zip(&decided.plan.events) {
            assert_eq!(event.kind, "thread.pull-request-link-updated", "{case}");
            assert_eq!(
                key_of(&Value::Object(event.payload.clone())).as_ref(),
                Some(&entry.key)
            );
            let old = &find(&before, &entry.key).unwrap()["watch"];
            let new = find(&after, &entry.key).unwrap();
            match &entry.watch {
                Some(read) => {
                    let watch = &new["watch"];
                    // Only the agent sets `until`, so a read keeps the one the watch had.
                    assert_eq!(watch.get("until"), old.get("until"), "{case}");
                    assert_eq!(watch["startedAt"], read["startedAt"], "{case}");
                    let cleared =
                        entry.checks_pending_before.is_some() && old.get("checksPending").is_none();
                    let kept = if cleared {
                        None
                    } else {
                        read.get("checksPending")
                    };
                    assert_eq!(watch.get("checksPending"), kept, "{case}");
                }
                None => {
                    assert!(new.get("watch").is_none(), "{case}");
                    let ended = entry.ended_watch.as_ref().unwrap_or(old);
                    assert_eq!(new.get("endedWatch"), Some(ended), "{case}");
                }
            }
        }
        // The links no entry names stay as they were.
        let named = |link: &&Value| {
            entries
                .iter()
                .any(|entry| key_of(link).as_ref() == Some(&entry.key))
        };
        let untouched = |links: &[Value]| -> Vec<Value> {
            links.iter().filter(|l| !named(l)).cloned().collect()
        };
        assert_eq!(untouched(&before), untouched(&after), "{case}");
    }
    assert!(synced > CASES / 10, "{synced}");
}

#[test]
fn invariant_a_push_forgets_only_whether_checks_ran() {
    let mut draw = Draw::new(0xA7C4_0004);
    for _ in 0..CASES {
        let before = links(&mut draw);
        let deleted = draw.below(8) == 0;
        let thread = flagged(
            thread_with(&before),
            Flags {
                deleted,
                archived: false,
                settled: false,
                subagent: false,
                native: false,
            },
        );
        let decided = checks_reopen(&thread, ID, BASE);
        let case = format!("{before:?}");
        if deleted {
            assert!(decided.is_err(), "{case}");
            continue;
        }
        let plan = decided.unwrap();
        let answered = before.iter().any(|link| {
            link.get("watch")
                .is_some_and(|w| w.get("checksPending").is_some())
        });
        assert_eq!(plan.events.len(), usize::from(answered), "{case}");
        if !answered {
            continue;
        }
        let expected: Vec<Value> = before
            .iter()
            .map(|link| {
                let mut link = link.clone();
                if let Some(Value::Object(watch)) = link.get_mut("watch") {
                    watch.shift_remove("checksPending");
                }
                link
            })
            .collect();
        assert_eq!(links_after(&plan), expected, "{case}");
    }
}

#[test]
fn invariant_a_link_sync_replaces_only_its_links_snapshot_and_stack() {
    let mut draw = Draw::new(0xA7C4_0005);
    for _ in 0..CASES {
        let before = links(&mut draw);
        let thread = thread_with(&before);
        let request = LinkSync {
            key: key(draw.below(KEYS.len())),
            snapshot: snapshot(&mut draw),
            stack: Value::Null,
        };
        let plan = link_sync(&thread, ID, &request, BASE).unwrap();
        let case = format!("{before:?} {request:?}");
        let linked = before
            .iter()
            .any(|link| key_of(link).as_ref() == Some(&request.key));
        if !linked {
            assert!(plan.events.is_empty(), "{case}");
            continue;
        }
        assert_eq!(plan.events.len(), 1, "{case}");
        let event = &plan.events[0];
        assert_eq!(event.kind, "thread.pull-request-link-updated", "{case}");
        assert_eq!(event.payload["snapshot"], request.snapshot, "{case}");
        let expected: Vec<Value> = before
            .iter()
            .map(|link| {
                let mut link = link.clone();
                if key_of(&link).as_ref() == Some(&request.key) {
                    link["snapshot"] = request.snapshot.clone();
                    link["stack"] = request.stack.clone();
                }
                link
            })
            .collect();
        assert_eq!(links_after(&plan), expected, "{case}");
    }
}

/// A queued wake's stamps for the thread's pull requests, each for the watch that runs or one
/// that moved on, some the final notice of a watch.
fn stamps(draw: &mut Draw, links: &[Value]) -> Vec<Value> {
    (0..draw.below(4))
        .map(|_| {
            let index = draw.below(KEYS.len());
            let (host, repository, number) = KEYS[index];
            let link = links
                .iter()
                .find(|link| key_of(link).as_ref() == Some(&key(index)));
            let watch = link.and_then(|link| link.get("watch").or(link.get("endedWatch")));
            let started = match watch {
                Some(watch) if draw.below(4) != 0 => watch["startedAt"].clone(),
                _ => json!(iso(at(draw))),
            };
            let head = match watch {
                Some(watch) if draw.below(2) == 0 => watch["headSha"].clone(),
                _ => draw.pick(&[Value::Null, json!("c")]).clone(),
            };
            let mut stamp = map(json!({
                "host": host,
                "repository": repository,
                "number": number,
                "watchStartedAt": started,
                "headSha": head,
            }));
            if draw.below(4) == 0 {
                stamp.insert("watchEnded".into(), json!(true));
            }
            if draw.below(6) != 0 {
                stamp.insert(
                    "section".into(),
                    json!({"text": format!("#{number}"), "outcome": "info", "summary": format!("#{number}")}),
                );
            }
            Value::Object(stamp)
        })
        .collect()
}

fn wake_with(stamps: &[Value]) -> Map<String, Value> {
    let mut source = map(json!({"kind": "monitor"}));
    if let Some(first) = stamps.first() {
        source.insert("pullRequest".into(), first.clone());
    }
    if stamps.len() > 1 {
        source.insert("otherPullRequests".into(), json!(stamps[1..]));
    }
    map(json!({
        "id": "m1",
        "text": "Checks finished.",
        "createdBy": "agent",
        "creationSource": "server",
        "notification": {"source": source, "outcome": "info", "summary": "Checks finished."},
    }))
}

#[test]
fn invariant_a_queued_wake_is_stale_only_when_every_pull_request_moved_on() {
    let mut draw = Draw::new(0xA7C4_0006);
    let mut owed = [0; 2];
    for _ in 0..CASES {
        let links = links(&mut draw);
        let stamps = stamps(&mut draw, &links);
        let message = wake_with(&stamps);
        // The final notices the thread's messages carry, with one that does not read.
        let noticed: Vec<Value> = stamps
            .iter()
            .filter(|_| draw.below(2) == 0)
            .map(|stamp| {
                let mut ending = stamp.clone();
                ending["watchEnded"] = json!(true);
                ending
            })
            .collect();
        let mut payloads: Vec<String> = noticed
            .iter()
            .map(|ending| {
                json!({"notification": {"source": {"kind": "monitor", "pullRequest": ending}}})
                    .to_string()
            })
            .collect();
        payloads.push("{\"watchEnded\":true".to_owned());
        let context = WakeContext::new(
            links.iter().map(|link| map(link.clone())).collect(),
            &payloads,
        );
        let case = format!("{links:?} {stamps:?} {noticed:?}");
        assert!(is_monitor_wake(&message), "{case}");
        let mut read = false;
        let stale = stale_wake::<()>(&message, || {
            read = true;
            Ok(Some(context.clone()))
        })
        .unwrap();
        // A wake about nothing reads nothing and is never stale.
        assert_eq!(read, !stamps.is_empty(), "{case}");
        assert_eq!(
            stale,
            !stamps.is_empty() && stamps.iter().all(|stamp| context.stale(stamp)),
            "{case}"
        );
        for stamp in &stamps {
            let Some(link) = find(&links, &Key::of(stamp).unwrap()) else {
                // A pull request no longer linked moved on.
                assert!(context.stale(stamp), "{case}");
                continue;
            };
            // A stamp of the watch that runs, at its head, before the pull request ended, is
            // current.
            if stamp.get("watchEnded").is_none()
                && let Some(watch) = link.get("watch")
                && watch["startedAt"] == stamp["watchStartedAt"]
                && (stamp["headSha"].is_null() || watch["headSha"] == stamp["headSha"])
                && !ends(link.get("snapshot"), watch["startedAt"].as_str().unwrap())
            {
                assert!(!context.stale(stamp), "{case}");
            }
            // A watch the server ended still owes the wakes queued before its final notice, and
            // only those.
            if stamp.get("watchEnded").is_none()
                && link.get("watch").is_none()
                && link
                    .get("endedWatch")
                    .is_some_and(|ended| ended["startedAt"] == stamp["watchStartedAt"])
                && !ends(
                    link.get("snapshot"),
                    stamp["watchStartedAt"].as_str().unwrap(),
                )
            {
                let notice = noticed.iter().any(|ending| {
                    ending["watchStartedAt"] == stamp["watchStartedAt"]
                        && Key::of(ending) == Key::of(stamp)
                });
                assert_eq!(context.stale(stamp), !notice, "{case}");
                owed[usize::from(notice)] += 1;
            }
        }
        // A thread whose links do not read keeps its wakes.
        assert!(!stale_wake::<()>(&message, || Ok(None)).unwrap(), "{case}");
    }
    assert!(owed.iter().all(|count| *count > 0), "{owed:?}");
}

#[test]
fn invariant_a_queued_wake_is_rebuilt_from_exactly_the_pull_requests_still_current() {
    let mut draw = Draw::new(0xA7C4_0007);
    let mut rebuilt_cases = 0;
    for _ in 0..CASES {
        let links = links(&mut draw);
        let stamps = stamps(&mut draw, &links);
        let message = wake_with(&stamps);
        let context = WakeContext::new(links.iter().map(|link| map(link.clone())).collect(), &[]);
        let case = format!("{links:?} {stamps:?}");
        let mut read = false;
        let mut combined = None;
        let rebuilt = current_wake::<()>(
            &message,
            || {
                read = true;
                Ok(Some(context.clone()))
            },
            |sections| {
                combined = Some(sections.clone());
                (
                    "Combined.".to_owned(),
                    json!({"outcome": "warning", "summary": "Two."}),
                )
            },
        )
        .unwrap();
        // Only a wake about several pull requests reads the thread.
        assert_eq!(read, stamps.len() >= 2, "{case}");
        let current: Vec<&Value> = stamps.iter().filter(|s| !context.stale(s)).collect();
        let Some(rebuilt) = rebuilt else {
            assert!(
                stamps.len() < 2
                    || current.is_empty()
                    || current.len() == stamps.len()
                    || current.iter().any(|s| s.get("section").is_none()),
                "{case}"
            );
            assert!(combined.is_none(), "{case}");
            continue;
        };
        rebuilt_cases += 1;
        assert!(
            !current.is_empty() && current.len() < stamps.len(),
            "{case}"
        );
        let sections: Vec<String> = combined
            .unwrap()
            .into_iter()
            .map(|(text, _)| text)
            .collect();
        let expected: Vec<String> = current
            .iter()
            .map(|s| s["section"]["text"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(sections, expected, "{case}");
        let source = &rebuilt["notification"]["source"];
        let mut kept = vec![source["pullRequest"].clone()];
        if let Some(Value::Array(others)) = source.get("otherPullRequests") {
            kept.extend(others.iter().cloned());
        }
        assert_eq!(kept.len(), current.len(), "{case}");
        let several = current.len() > 1;
        for (kept, stamp) in kept.iter().zip(&current) {
            assert_eq!(kept["watchStartedAt"], stamp["watchStartedAt"], "{case}");
            assert_eq!(Key::of(kept), Key::of(stamp), "{case}");
            // A wake about one pull request carries no section.
            assert_eq!(kept.get("section").is_some(), several, "{case}");
        }
        assert_eq!(rebuilt["text"], json!("Combined."), "{case}");
        assert_eq!(
            rebuilt["notification"]["outcome"],
            json!("warning"),
            "{case}"
        );
        assert_eq!(rebuilt["id"], message["id"], "{case}");
    }
    assert!(rebuilt_cases > 0);
}

#[test]
fn invariant_a_wake_notice_stamps_every_watch_once() {
    let mut draw = Draw::new(0xA7C4_0008);
    for _ in 0..CASES {
        let links: Vec<Value> = links(&mut draw)
            .into_iter()
            .filter(|link| visible(link) && link.get("watch").is_some())
            .collect();
        let entries = entries(&mut draw, &links);
        if entries.is_empty() {
            continue;
        }
        let sections: Vec<Value> = (0..entries.len()).map(|i| json!({"text": i})).collect();
        let draft = json!({"outcome": "info", "summary": "Done.", "detail": "More.", "other": 1});
        let with_sections = draw.below(2) == 0;
        let notice = wake_notification(&entries, &draft, with_sections.then_some(&sections[..]));
        let case = format!("{entries:?} {with_sections}");
        let source = &notice["source"];
        assert_eq!(source["kind"], json!("monitor"), "{case}");
        let mut stamped = vec![source["pullRequest"].clone()];
        if let Some(Value::Array(others)) = source.get("otherPullRequests") {
            stamped.extend(others.iter().cloned());
        }
        assert_eq!(
            source.get("otherPullRequests").is_some(),
            entries.len() > 1,
            "{case}"
        );
        assert_eq!(stamped.len(), entries.len(), "{case}");
        for (index, (stamp, entry)) in stamped.iter().zip(&entries).enumerate() {
            assert_eq!(Key::of(stamp).as_ref(), Some(&entry.key), "{case}");
            assert_eq!(stamp["watchStartedAt"], json!(entry.started_at), "{case}");
            assert_eq!(
                stamp.get("watchEnded").is_some(),
                entry.watch.is_none(),
                "{case}"
            );
            // A notice with remarks names no head, which a later push would make stale.
            if entry.includes_remarks || entry.watch.is_none() {
                assert_eq!(stamp["headSha"], Value::Null, "{case}");
            }
            let section = (with_sections && entries.len() > 1).then(|| &sections[index]);
            assert_eq!(stamp.get("section"), section, "{case}");
        }
        assert_eq!(notice["outcome"], draft["outcome"], "{case}");
        assert_eq!(notice["detail"], draft["detail"], "{case}");
        assert!(notice.get("other").is_none(), "{case}");
    }
}

#[test]
fn invariant_a_decoded_watch_request_names_a_normalized_key_and_a_known_until() {
    let mut draw = Draw::new(0xA7C4_0009);
    for _ in 0..CASES {
        let mut object = map(json!({
            "host": *draw.pick(&["github.com", " GitHub.com ", "", "  "]),
            "repository": *draw.pick(&["Fake/Repo", "fake/repo ", ""]),
            "number": *draw.pick(&[json!(1), json!(0), json!(-1), json!("1")]),
            "watching": *draw.pick(&[json!(true), json!(false), json!("yes")]),
        }));
        if draw.below(2) == 0 {
            object.insert(
                "until".into(),
                json!(*draw.pick(&["checks", "merged", "closed"])),
            );
        }
        if draw.below(2) == 0 {
            object.insert(
                "link".into(),
                json!({"url": *draw.pick(&["https://github.com/a/b/pull/1", " "]), "source": *draw.pick(SOURCES)}),
            );
        }
        let case = format!("{object:?}");
        let Some(request) = WatchRequest::decode(&object) else {
            continue;
        };
        assert_eq!(
            request.key.host,
            request.key.host.trim().to_lowercase(),
            "{case}"
        );
        assert!(
            !request.key.host.is_empty() && !request.key.repository.is_empty(),
            "{case}"
        );
        assert_eq!(
            request.key.repository,
            request.key.repository.trim().to_lowercase(),
            "{case}"
        );
        assert!(request.key.number > 0, "{case}");
        assert!(
            matches!(request.until.as_deref(), None | Some("checks" | "merged")),
            "{case}"
        );
        if let Some(link) = &request.link {
            assert!(!link["url"].as_str().unwrap().trim().is_empty(), "{case}");
        }
    }
}
