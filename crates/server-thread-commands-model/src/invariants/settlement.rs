//! Invariants for `threads::settlement`: only a candidate settles, and never before its last
//! activity; work it holds, a message just sent or a snooze keeps it open; inactivity settles it
//! only after the days the settings give, and fewer days never settle it later; a pull request
//! settles it only once it ended and nothing followed it, and an open one only by inactivity;
//! settings that settle nothing give no rules; the sweep settles a delegated thread without a
//! time and reads the settings only for a candidate it may settle at a time;
//! `thread.auto-settle` refuses a thread that changed and waits only for a queued run within the
//! grace; and a settle script runs only in a settled thread's own worktree.

use std::cell::Cell;

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::{iso, parse_millis};

use super::{CASES, Draw};
use crate::threads::control::latest_executed;
use crate::threads::plan::Refusal;
use crate::threads::settlement::{
    Candidate, QUEUED_TURN_START_GRACE_MS, Rules, ScriptTarget, changed, configured, is_candidate,
    parent_owns, queued_may_start, script_target, settled_at, sweep,
};

const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
const DAY: i64 = 24 * 60 * 60 * 1000;
/// 2026-12-02T08:00:00.000Z.
const NOW: i64 = 1_796_198_400_000;
const PROJECTS: &[&str] = &["p", "q", "r"];

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// A time up to `days` days before now, in milliseconds.
fn before(draw: &mut Draw, days: i64) -> i64 {
    NOW - (draw.next() % (days * DAY) as u64) as i64
}

fn maybe_before(draw: &mut Draw, days: i64) -> Option<i64> {
    (draw.below(4) != 0).then(|| before(draw, days))
}

/// A background task the agent may leave running, awaited or not, maybe a pull request watch.
fn task(draw: &mut Draw) -> Value {
    let kind = *draw.pick(&["command", "monitor", "subagent", "background_task"]);
    let task_id = if draw.below(5) == 0 {
        "pull-request-watch:1".to_owned()
    } else {
        format!("task-{}", draw.below(9))
    };
    let mut task = json!({ "taskId": task_id, "kind": kind });
    if draw.below(4) == 0 {
        task["awaited"] = json!(draw.below(2) == 0);
    }
    task
}

/// A pull request link, maybe dismissed, maybe without a snapshot yet.
fn link(draw: &mut Draw) -> Value {
    let mut link = json!({ "source": *draw.pick(&["agent", "user", "stack-dismissed"]) });
    if draw.below(4) != 0 {
        link["linkedAt"] = json!(iso(before(draw, 30)));
    }
    if draw.below(6) != 0 {
        let state = *draw.pick(&["open", "merged", "closed"]);
        let mut snapshot = json!({ "state": state });
        if draw.below(5) != 0 {
            let key = if state == "merged" {
                "mergedAt"
            } else {
                "closedAt"
            };
            snapshot[key] = json!(iso(before(draw, 30)));
        }
        link["snapshot"] = snapshot;
    }
    link
}

/// A thread the candidates query could return, with its shell.
fn candidate(draw: &mut Draw) -> Candidate {
    let mut payload = map(json!({
        "id": "t1",
        "projectId": *draw.pick(PROJECTS),
        "createdAt": iso(before(draw, 60)),
        "updatedAt": iso(before(draw, 2)),
    }));
    if draw.below(3) == 0 {
        payload.insert("branch".into(), json!("feature"));
    }
    match draw.below(6) {
        0 => {
            payload.insert(
                "lineage".into(),
                json!({ "parentThreadId": "t0", "relationshipToParent": "subagent" }),
            );
        }
        1 => {
            payload.insert("delegatedFrom".into(), json!({ "threadId": "t0" }));
        }
        _ => {}
    }
    if draw.below(5) == 0 {
        payload.insert("lastSnoozeWakeAt".into(), json!(iso(before(draw, 20))));
    }
    let latest_run_status = *draw.pick(&[
        None,
        Some("completed"),
        Some("completed"),
        Some("failed"),
        Some("interrupted"),
        Some("cancelled"),
        Some("rolled_back"),
        Some("unknown"),
    ]);
    let mut shell = Map::new();
    match draw.below(6) {
        0 => {
            shell.insert("pendingGuestMessageCount".into(), json!(1));
        }
        1 => {
            shell.insert("pendingGuestMessageCount".into(), json!(0));
        }
        _ => {}
    }
    if draw.below(3) == 0 {
        let tasks: Vec<Value> = (0..1 + draw.below(2)).map(|_| task(draw)).collect();
        shell.insert("pendingBackgroundTasks".into(), json!(tasks));
    }
    if draw.below(4) == 0 {
        let until = NOW + (draw.below(5) as i64 - 2) * DAY;
        shell.insert("snoozedUntil".into(), json!(iso(until)));
        if draw.below(2) == 0 {
            shell.insert("snoozedAt".into(), json!(iso(before(draw, 10))));
        }
    }
    if draw.below(2) == 0 {
        let links: Vec<Value> = (0..1 + draw.below(2)).map(|_| link(draw)).collect();
        shell.insert("pullRequests".into(), json!(links));
    }
    for key in ["linkedPullRequest", "branchPullRequest"] {
        if draw.below(6) == 0 {
            shell.insert(key.into(), json!({ "number": 1 }));
        }
    }
    // A message just sent, or one from days ago.
    let latest_user_message_at = match draw.below(5) {
        0 => Some(NOW - draw.below(5 * 60 * 1000) as i64),
        1 => None,
        _ => Some(before(draw, 20)),
    };
    Candidate {
        payload,
        shell,
        latest_run_id: latest_run_status.map(|_| "r1".to_owned()),
        latest_run_status: latest_run_status.map(str::to_owned),
        latest_run_requested_at: maybe_before(draw, 20),
        latest_run_started_at: maybe_before(draw, 20),
        latest_run_completed_at: maybe_before(draw, 20),
        previous_run_requested_at: maybe_before(draw, 30),
        latest_user_message_at,
        latest_resuming_message_at: maybe_before(draw, 30),
    }
}

fn rules(draw: &mut Draw) -> Rules {
    Rules {
        after_days: *draw.pick(&[None, Some(0.0), Some(0.5), Some(3.0), Some(7.0), Some(30.0)]),
        on_merge: draw.below(2) == 0,
        keep_pull_requests: draw.below(3) == 0,
    }
}

fn shell_millis(candidate: &Candidate, key: &str) -> Option<i64> {
    candidate.shell.get(key)?.as_str().and_then(parse_millis)
}

fn tasks(candidate: &Candidate) -> &[Value] {
    candidate
        .shell
        .get("pendingBackgroundTasks")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn links(candidate: &Candidate) -> &[Value] {
    candidate
        .shell
        .get("pullRequests")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// Work the agent left that holds the thread open: a guest waiting, awaited work, a subagent or
/// background task, or a pull request watch.
fn holds(candidate: &Candidate) -> bool {
    candidate
        .shell
        .get("pendingGuestMessageCount")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        > 0
        || tasks(candidate).iter().any(|task| {
            task["awaited"] == true
                || matches!(task["kind"].as_str(), Some("subagent" | "background_task"))
                || task["taskId"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("pull-request-watch:"))
        })
}

fn failed(candidate: &Candidate) -> bool {
    !matches!(
        candidate.latest_run_status.as_deref(),
        None | Some(
            "preparing"
                | "queued"
                | "starting"
                | "running"
                | "waiting"
                | "completed"
                | "interrupted"
                | "cancelled"
                | "rolled_back"
        )
    )
}

#[test]
fn invariant_only_a_candidate_settles_and_never_before_its_last_activity() {
    let mut draw = Draw::new(0x5E77_0001);
    for _ in 0..CASES {
        let candidate = candidate(&mut draw);
        let rules = rules(&mut draw);
        let held = holds(&candidate);
        if held {
            assert!(!is_candidate(&candidate, NOW), "{candidate:?}");
        }
        let Some(at) = settled_at(&candidate, &rules, NOW) else {
            continue;
        };
        assert!(is_candidate(&candidate, NOW), "{candidate:?} {rules:?}");
        assert!(at >= candidate.activity_at(), "{candidate:?} {rules:?}");
        // A link whose pull request was never read keeps the thread open.
        assert!(
            !links(&candidate).iter().any(|link| {
                link["source"] != "stack-dismissed" && link.get("snapshot").is_none()
            }),
            "{candidate:?}"
        );
    }
}

#[test]
fn invariant_a_message_just_sent_or_a_snooze_keeps_a_thread_open() {
    let mut draw = Draw::new(0x5E77_0002);
    for _ in 0..CASES {
        let candidate = candidate(&mut draw);
        let not_failed = !failed(&candidate);
        // A message sent within the grace that no run took up yet may still start one.
        if let Some(message_at) = candidate.latest_user_message_at
            && not_failed
            && (NOW - message_at).abs() <= QUEUED_TURN_START_GRACE_MS
            && (candidate.latest_run_id.is_none()
                || [
                    candidate.latest_run_requested_at,
                    candidate.latest_run_started_at,
                    candidate.latest_run_completed_at,
                ]
                .into_iter()
                .flatten()
                .all(|at| at < message_at))
        {
            assert!(!is_candidate(&candidate, NOW), "{candidate:?}");
        }
        // A snooze still running keeps the thread unless a guest waits or an error woke it.
        if shell_millis(&candidate, "snoozedUntil").is_some_and(|until| until > NOW) && not_failed {
            assert!(!is_candidate(&candidate, NOW), "{candidate:?}");
        }
    }
}

#[test]
fn invariant_inactivity_settles_only_after_the_days_the_settings_give() {
    let mut draw = Draw::new(0x5E77_0003);
    for _ in 0..CASES {
        let mut candidate = candidate(&mut draw);
        candidate.shell.remove("pullRequests");
        let rules = rules(&mut draw);
        let settled = settled_at(&candidate, &rules, NOW);
        let Some(days) = rules.after_days else {
            assert_eq!(settled, None, "{candidate:?} {rules:?}");
            continue;
        };
        let Some(at) = settled else {
            continue;
        };
        assert!(
            (at as f64) < NOW as f64 - days * DAY as f64,
            "{candidate:?} {rules:?}"
        );
        // Fewer days settle it too, at the same time.
        let fewer = Rules {
            after_days: Some(days * (draw.below(4) as f64) / 4.0),
            ..rules.clone()
        };
        assert_eq!(
            settled_at(&candidate, &fewer, NOW),
            Some(at),
            "{candidate:?} {rules:?}"
        );
    }
}

#[test]
fn invariant_a_pull_request_settles_only_once_it_ended_and_nothing_followed_it() {
    let mut draw = Draw::new(0x5E77_0004);
    for _ in 0..CASES {
        let mut candidate = candidate(&mut draw);
        // Mostly a thread the agent left with nothing running, which a pull request may settle.
        if draw.below(4) != 0 {
            for key in [
                "pendingBackgroundTasks",
                "pendingGuestMessageCount",
                "snoozedUntil",
            ] {
                candidate.shell.remove(key);
            }
        }
        let rules = rules(&mut draw);
        let visible: Vec<&Value> = links(&candidate)
            .iter()
            .filter(|link| link["source"] != "stack-dismissed")
            .collect();
        let open = visible
            .iter()
            .any(|link| link["snapshot"]["state"] == "open");
        let settled = settled_at(&candidate, &rules, NOW);
        // An open pull request settles its thread only by inactivity, and keeping pull
        // requests keeps it.
        if open && (rules.after_days.is_none() || rules.keep_pull_requests) {
            assert_eq!(settled, None, "{candidate:?} {rules:?}");
        }
        let by_pull_request = Rules {
            after_days: None,
            ..rules.clone()
        };
        let Some(at) = settled_at(&candidate, &by_pull_request, NOW) else {
            continue;
        };
        // What settles it is an ended pull request, at the thread's last activity, with no
        // background work left running.
        assert_eq!(at, candidate.activity_at(), "{candidate:?} {rules:?}");
        assert!(tasks(&candidate).is_empty(), "{candidate:?}");
        assert!(!open && !visible.is_empty(), "{candidate:?}");
        let ended: Vec<i64> = visible
            .iter()
            .filter_map(|link| {
                let snapshot = &link["snapshot"];
                match snapshot["state"].as_str() {
                    Some("closed") => snapshot["closedAt"].as_str(),
                    Some("merged") if rules.on_merge => snapshot["mergedAt"].as_str(),
                    _ => None,
                }
                .and_then(parse_millis)
            })
            .collect();
        assert!(!ended.is_empty(), "{candidate:?} {rules:?}");
        // The agent took at most the one turn that reacted to it.
        assert!(
            ended.iter().any(|at| candidate
                .previous_run_requested_at
                .is_none_or(|previous| previous <= *at)),
            "{candidate:?}"
        );
    }
}

/// Settings with global values and project overrides, each maybe missing or `null`.
fn settings(draw: &mut Draw) -> Value {
    fn entry(draw: &mut Draw) -> Map<String, Value> {
        let mut entry = Map::new();
        let days = [None, Some(Value::Null), Some(json!(7)), Some(json!(0.5))];
        if let Some(days) = draw.pick(&days) {
            entry.insert("sidebarAutoSettleAfterDays".into(), days.clone());
        }
        let flags = [
            None,
            Some(Value::Null),
            Some(json!(true)),
            Some(json!(false)),
        ];
        for key in [
            "sidebarAutoSettleOnMerge",
            "sidebarAutoSettleKeepPullRequests",
        ] {
            if let Some(value) = draw.pick(&flags) {
                entry.insert(key.into(), value.clone());
            }
        }
        entry
    }
    let mut settings = entry(draw);
    let mut overrides = Map::new();
    for project in PROJECTS {
        if draw.below(2) == 0 {
            overrides.insert((*project).into(), Value::Object(entry(draw)));
        }
    }
    settings.insert("projectSettingsOverrides".into(), Value::Object(overrides));
    Value::Object(settings)
}

#[test]
fn invariant_a_project_override_wins_and_settings_that_settle_nothing_give_no_rules() {
    let mut draw = Draw::new(0x5E77_0005);
    for _ in 0..CASES {
        let settings = settings(&mut draw);
        for project in PROJECTS {
            let rules = Rules::of(&settings, project);
            let entry = &settings["projectSettingsOverrides"][project];
            let value = |key: &str| entry.get(key).unwrap_or(&settings[key]);
            assert_eq!(
                rules.after_days,
                value("sidebarAutoSettleAfterDays").as_f64(),
                "{settings}"
            );
            assert_eq!(
                rules.on_merge,
                value("sidebarAutoSettleOnMerge") == true,
                "{settings}"
            );
            assert_eq!(
                rules.keep_pull_requests,
                value("sidebarAutoSettleKeepPullRequests") == true,
                "{settings}"
            );
            if !configured(&settings) {
                assert_eq!(rules.after_days, None, "{settings}");
                assert!(!rules.on_merge, "{settings}");
            }
        }
    }
}

#[test]
fn invariant_the_sweep_reads_the_settings_only_for_a_candidate_it_may_settle_at_a_time() {
    let mut draw = Draw::new(0x5E77_0006);
    for _ in 0..CASES {
        let candidate = candidate(&mut draw);
        let settings = settings(&mut draw);
        let enabled = configured(&settings);
        let reads = Cell::new(0);
        let swept = sweep(
            &candidate,
            enabled,
            || {
                reads.set(reads.get() + 1);
                settings.clone()
            },
            NOW,
        );
        let candidate_now = is_candidate(&candidate, NOW);
        if !candidate_now || !(enabled || candidate.delegated()) {
            assert_eq!(swept, None, "{candidate:?} {settings}");
            assert_eq!(reads.get(), 0, "{candidate:?}");
            continue;
        }
        // A delegated thread settles once its work is done, whatever the settings say.
        if candidate.delegated() {
            assert_eq!(swept, Some(None), "{candidate:?}");
            assert_eq!(reads.get(), 0, "{candidate:?}");
            continue;
        }
        assert_eq!(reads.get(), 1, "{candidate:?}");
        let rules = Rules::of(&settings, candidate.project_id());
        let kept_for_branch = rules.keep_pull_requests
            && candidate
                .payload
                .get("branch")
                .is_some_and(|b| !b.is_null())
            && !links(&candidate)
                .iter()
                .any(|link| link["source"] != "stack-dismissed");
        match swept {
            None => assert!(
                kept_for_branch || settled_at(&candidate, &rules, NOW).is_none(),
                "{candidate:?} {settings}"
            ),
            Some(at) => {
                assert!(!kept_for_branch, "{candidate:?} {settings}");
                assert_eq!(
                    at,
                    settled_at(&candidate, &rules, NOW),
                    "{candidate:?} {settings}"
                );
                assert!(at.is_some(), "{candidate:?}");
            }
        }
    }
}

fn dispatch(refusal: Option<Refusal>) -> Option<String> {
    refusal.map(|refusal| match refusal {
        Refusal::Dispatch(message) => message,
        other => panic!("{other:?}"),
    })
}

#[test]
fn invariant_auto_settle_refuses_a_thread_that_changed_since_the_sweep_read_it() {
    let mut draw = Draw::new(0x5E77_0007);
    for _ in 0..CASES {
        let mut thread = Thread::decode(STORED).unwrap();
        let updated = before(&mut draw, 3);
        let updated_at = if draw.below(10) == 0 {
            "not a time".to_owned()
        } else {
            iso(updated)
        };
        thread.set("updatedAt", json!(updated_at));
        let settled_override = *draw.pick(&[None, None, Some("settled"), Some("unsettled")]);
        if let Some(value) = settled_override {
            thread.set("settledOverride", json!(value));
        }
        let read_at = updated + (draw.below(5) as i64 - 2) * 1000;
        let snapshot_at = if draw.below(10) == 0 {
            String::new()
        } else {
            iso(read_at)
        };
        let refused = dispatch(changed("t1", &thread, &snapshot_at));
        let moved = match (parse_millis(&updated_at), parse_millis(&snapshot_at)) {
            (Some(updated), Some(read)) => updated > read,
            _ => true,
        };
        assert_eq!(
            refused.is_some(),
            settled_override.is_some() || moved,
            "{updated_at} {snapshot_at} {settled_override:?}"
        );
        if let Some(message) = refused {
            assert_eq!(message, "Thread t1 changed before automatic settlement.");
        }
    }
}

#[test]
fn invariant_auto_settle_waits_only_for_a_queued_run_within_the_grace() {
    let mut draw = Draw::new(0x5E77_0008);
    for _ in 0..CASES {
        let runs: Vec<Map<String, Value>> = (0..draw.below(5))
            .map(|ordinal| {
                let status = *draw.pick(&["completed", "failed", "queued", "cancelled"]);
                let mut run = map(
                    json!({ "id": format!("r{ordinal}"), "ordinal": ordinal, "status": status }),
                );
                if status != "queued" && draw.below(4) != 0 {
                    run.insert("startedAt".into(), json!(iso(NOW - 10 * 60 * 1000)));
                    let ended = NOW - draw.below(4 * 60 * 1000) as i64;
                    run.insert("completedAt".into(), json!(iso(ended)));
                }
                run
            })
            .collect();
        let queued = runs.iter().any(|run| run["status"] == "queued");
        let ended_at = latest_executed(&runs)
            .and_then(|run| run.get("completedAt")?.as_str())
            .and_then(parse_millis);
        let refused = dispatch(queued_may_start("t1", &runs, NOW));
        assert_eq!(
            refused.is_some(),
            queued && ended_at.is_some_and(|at| (NOW - at).abs() < QUEUED_TURN_START_GRACE_MS),
            "{runs:?}"
        );
        if let Some(message) = refused {
            assert_eq!(message, "Thread t1 has a queued run that may still start.");
        }
    }
}

#[test]
fn invariant_a_settle_script_runs_only_in_a_settled_threads_own_worktree() {
    let mut draw = Draw::new(0x5E77_0009);
    for _ in 0..CASES {
        let mut thread = Thread::decode(STORED).unwrap();
        let deleted = draw.below(5) == 0;
        if deleted {
            thread.set("deletedAt", json!(iso(NOW)));
        }
        let settled_override =
            *draw.pick(&[None, Some("settled"), Some("settled"), Some("unsettled")]);
        if let Some(value) = settled_override {
            thread.set("settledOverride", json!(value));
        }
        let worktree = *draw.pick(&[None, Some("/w/one"), Some("/w/two")]);
        if let Some(worktree) = worktree {
            thread.set("worktreePath", json!(worktree));
        }
        let settled_at = maybe_before(&mut draw, 2);
        if let Some(at) = settled_at {
            thread.set("settledAt", json!(iso(at)));
        }
        let parent = *draw.pick(&[None, Some("t0")]);
        thread.set(
            "lineage",
            json!({ "parentThreadId": parent, "relationshipToParent": null, "rootThreadId": "t1" }),
        );
        let target = script_target(&thread);
        let runs = !deleted
            && settled_override == Some("settled")
            && worktree.is_some()
            && settled_at.is_some();
        assert_eq!(target.is_some(), runs, "{thread:?}");
        let Some(ScriptTarget {
            worktree: target_worktree,
            settled_at: target_at,
            parent: target_parent,
        }) = target
        else {
            continue;
        };
        assert_eq!(Some(target_worktree), worktree);
        assert_eq!(Some(target_at), settled_at);
        assert_eq!(target_parent, parent);
        // The parent's own worktree keeps the script out; another one does not.
        let mut parent_thread = Thread::decode(STORED).unwrap();
        let parent_worktree = *draw.pick(&[None, Some("/w/one"), Some("/w/two")]);
        if let Some(path) = parent_worktree {
            parent_thread.set("worktreePath", json!(path));
        }
        assert_eq!(
            parent_owns(&parent_thread, target_worktree),
            parent_worktree == Some(target_worktree)
        );
    }
}
