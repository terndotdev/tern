//! What automatic settlement decides, ported from `ThreadSettlementService.ts`
//! (`resolveAutoSettlementAt`, `isAutoSettlementCandidate`, `isSnoozed`,
//! `threadHasQueuedTurnStart`, `autoSettlementConfigured`, the sweep's choice and
//! `runSettleScript`'s) and the `thread.auto-settle` case of `Orchestrator.ts`, from the
//! candidates, threads and runs `tern-server-threads`' `settlement` reads and hands in: whether
//! the settings settle anything, which candidate settles and when, what `thread.auto-settle`
//! refuses before it settles as `thread.settle` does, and where a settled thread's script runs.
//!
//! What reads the store, the settings or the file system stays there: the candidates query and
//! the shells it reads for them, the settings, whether a terminal still runs a program, the
//! thread's runs, its parent and project, whether its worktree still exists, the settle script
//! itself and the scripts it already ran.

use serde_json::{Map, Value};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::parse_millis;

use super::control::latest_executed;
use super::plan::Refusal;

const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;

/// `QUEUED_TURN_START_GRACE_MS`.
pub const QUEUED_TURN_START_GRACE_MS: i64 = 2 * 60 * 1000;

/// `ProjectionSettlementCandidate`: the thread's payload, its shell for the fields the shell
/// derives, and the times the candidates query reads.
#[derive(Debug, Clone, Default)]
pub struct Candidate {
    pub payload: Map<String, Value>,
    pub shell: Map<String, Value>,
    pub latest_run_id: Option<String>,
    pub latest_run_status: Option<String>,
    pub latest_run_requested_at: Option<i64>,
    pub latest_run_started_at: Option<i64>,
    pub latest_run_completed_at: Option<i64>,
    /// When the run before the latest was requested, of the runs the latest is read from.
    pub previous_run_requested_at: Option<i64>,
    pub latest_user_message_at: Option<i64>,
    pub latest_resuming_message_at: Option<i64>,
}

fn millis(value: Option<&Value>) -> Option<i64> {
    value.and_then(Value::as_str).and_then(parse_millis)
}

impl Candidate {
    pub fn id(&self) -> &str {
        self.payload.get("id").and_then(Value::as_str).unwrap_or("")
    }

    pub fn project_id(&self) -> &str {
        self.payload
            .get("projectId")
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    /// The `updatedAt` the sweep read, which `thread.auto-settle` checks the thread against.
    pub fn snapshot_at(&self) -> &str {
        self.payload
            .get("updatedAt")
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    fn time(&self, key: &str) -> Option<i64> {
        millis(self.payload.get(key))
    }

    fn shell_time(&self, key: &str) -> Option<i64> {
        millis(self.shell.get(key))
    }

    fn present(&self, key: &str) -> bool {
        self.shell.get(key).is_some_and(|value| !value.is_null())
    }

    /// `shellStatusFromStoredRunStatus`.
    fn status(&self) -> &str {
        match self.latest_run_status.as_deref() {
            None => "idle",
            Some(
                status @ ("preparing" | "queued" | "starting" | "running" | "waiting" | "completed"
                | "interrupted" | "failed" | "cancelled" | "rolled_back"),
            ) => status,
            Some(_) => "failed",
        }
    }

    /// `isDelegatedAppThread`.
    pub fn delegated(&self) -> bool {
        self.payload
            .get("lineage")
            .and_then(|lineage| lineage.get("relationshipToParent"))
            .and_then(Value::as_str)
            == Some("subagent")
            || self
                .payload
                .get("delegatedFrom")
                .is_some_and(|from| !from.is_null())
    }

    fn pending_tasks(&self) -> &[Value] {
        self.shell
            .get("pendingBackgroundTasks")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    /// `threadActivityAtMs`.
    pub fn activity_at(&self) -> i64 {
        [
            self.latest_user_message_at,
            self.latest_run_requested_at,
            self.latest_run_started_at,
            self.latest_run_completed_at,
        ]
        .into_iter()
        .flatten()
        .max()
        .or_else(|| self.time("createdAt"))
        .unwrap_or(0)
    }

    /// `visibleThreadPullRequests` and `settlementPullRequestLinks`: the links that are not
    /// dismissed, without those added after their pull request merged or closed.
    fn links(&self) -> Vec<&Map<String, Value>> {
        self.shell
            .get("pullRequests")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .filter(|link| link.get("source").and_then(Value::as_str) != Some("stack-dismissed"))
            .filter(|link| {
                let Some(snapshot) = snapshot(link) else {
                    return true;
                };
                if snapshot.get("state").and_then(Value::as_str) == Some("open") {
                    return true;
                }
                match millis(link.get("linkedAt")) {
                    None => true,
                    Some(linked_at) => link_terminal_at(link) >= linked_at as f64,
                }
            })
            .collect()
    }

    fn has_visible_links(&self) -> bool {
        self.shell
            .get("pullRequests")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|link| link["source"].as_str() != Some("stack-dismissed"))
    }
}

fn snapshot(link: &Map<String, Value>) -> Option<&Map<String, Value>> {
    link.get("snapshot").and_then(Value::as_object)
}

/// `linkTerminalAtMs`: when the linked pull request merged or closed, or -∞.
fn link_terminal_at(link: &Map<String, Value>) -> f64 {
    let Some(snapshot) = snapshot(link) else {
        return f64::NEG_INFINITY;
    };
    let key = if snapshot.get("state").and_then(Value::as_str) == Some("merged") {
        "mergedAt"
    } else {
        "closedAt"
    };
    millis(snapshot.get(key)).map_or(f64::NEG_INFINITY, |at| at as f64)
}

/// `SettlementPullRequest`.
#[derive(Debug, Clone, PartialEq)]
pub struct PullRequest {
    pub state: String,
    pub closed_at: Option<String>,
    pub merged_at: Option<String>,
}

/// The settings that settle a project's threads (`resolveProjectSettings`).
#[derive(Debug, Clone, PartialEq)]
pub struct Rules {
    pub after_days: Option<f64>,
    pub on_merge: bool,
    pub keep_pull_requests: bool,
}

impl Rules {
    pub fn of(settings: &Value, project_id: &str) -> Self {
        let entry = &settings["projectSettingsOverrides"][project_id];
        let value = |key: &str| match entry.get(key) {
            Some(value) => value,
            None => &settings[key],
        };
        Self {
            after_days: value("sidebarAutoSettleAfterDays").as_f64(),
            on_merge: value("sidebarAutoSettleOnMerge").as_bool() == Some(true),
            keep_pull_requests: value("sidebarAutoSettleKeepPullRequests").as_bool() == Some(true),
        }
    }
}

/// `autoSettlementConfigured`.
pub fn configured(settings: &Value) -> bool {
    if settings["sidebarAutoSettleOnMerge"] == true
        || !settings["sidebarAutoSettleAfterDays"].is_null()
    {
        return true;
    }
    settings["projectSettingsOverrides"]
        .as_object()
        .into_iter()
        .flat_map(|overrides| overrides.values())
        .any(|entry| {
            entry.get("sidebarAutoSettleOnMerge") == Some(&Value::Bool(true))
                || entry
                    .get("sidebarAutoSettleAfterDays")
                    .is_some_and(|days| !days.is_null())
        })
}

/// `threadHasQueuedTurnStart`.
fn queued_turn_start(candidate: &Candidate, now: i64) -> bool {
    let Some(message_at) = candidate.latest_user_message_at else {
        return false;
    };
    if candidate.status() == "failed" || (now - message_at).abs() > QUEUED_TURN_START_GRACE_MS {
        return false;
    }
    if candidate.latest_run_id.is_none() {
        return true;
    }
    [
        candidate.latest_run_requested_at,
        candidate.latest_run_started_at,
        candidate.latest_run_completed_at,
    ]
    .into_iter()
    .all(|at| at.is_none_or(|at| at < message_at))
}

fn pending_guest_messages(candidate: &Candidate) -> i64 {
    candidate
        .shell
        .get("pendingGuestMessageCount")
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

/// `isSnoozed`, for a candidate, which has no open question.
fn snoozed(candidate: &Candidate, now: i64) -> bool {
    let Some(until) = candidate.shell_time("snoozedUntil") else {
        return false;
    };
    if until <= now || pending_guest_messages(candidate) > 0 {
        return false;
    }
    let snoozed_at = candidate.shell_time("snoozedAt");
    let woke_on_error = candidate.status() == "failed"
        && match snoozed_at {
            None => true,
            Some(snoozed_at) => candidate
                .latest_run_completed_at
                .is_some_and(|completed| completed > snoozed_at),
        };
    !woke_on_error
}

/// `isAutoSettlementCandidate`, past what the candidates query already left out.
pub fn is_candidate(candidate: &Candidate, now: i64) -> bool {
    if pending_guest_messages(candidate) > 0 {
        return false;
    }
    let tasks = candidate.pending_tasks();
    // `backgroundWorkHoldsCompletion`: subagents and background tasks hold, and commands and
    // monitors only when the agent awaits them.
    if tasks.iter().any(|task| {
        task["awaited"] == true
            || matches!(task["kind"].as_str(), Some("subagent" | "background_task"))
    }) {
        return false;
    }
    // Settling ends a pull request watch, which would drop a reviewer's later comments.
    if tasks.iter().any(|task| {
        task["taskId"]
            .as_str()
            .is_some_and(|id| id.starts_with("pull-request-watch:"))
    }) {
        return false;
    }
    !queued_turn_start(candidate, now) && !snoozed(candidate, now)
}

/// `pullRequestSettles`, and, past upstream's check, only when the agent did not go on working
/// after the pull request merged or closed: two runs requested since then are the turn that
/// reacted to it (a watch's wake, a monitor's notice) and one more.
fn pull_request_settles(candidate: &Candidate, pull_request: &PullRequest, on_merge: bool) -> bool {
    let terminal_at = match pull_request.state.as_str() {
        "closed" => &pull_request.closed_at,
        "merged" if on_merge => &pull_request.merged_at,
        _ => return false,
    };
    let Some(terminal_at) = terminal_at.as_deref().and_then(parse_millis) else {
        return false;
    };
    let anchor = [
        candidate.time("createdAt"),
        candidate.latest_resuming_message_at,
    ]
    .into_iter()
    .flatten()
    .max();
    let followed_up = candidate
        .previous_run_requested_at
        .is_some_and(|previous| previous > terminal_at);
    anchor.is_some_and(|anchor| terminal_at >= anchor) && !followed_up
}

/// `resolveAutoSettlementAt` without a host lookup: when the thread settles, or `None`.
pub fn settled_at(candidate: &Candidate, rules: &Rules, now: i64) -> Option<i64> {
    let links = candidate.links();
    if links.iter().any(|link| snapshot(link).is_none()) {
        return None;
    }
    let open_link = links.iter().any(|link| {
        snapshot(link).and_then(|snapshot| snapshot.get("state")?.as_str()) == Some("open")
    });
    let pull_request = if open_link || links.is_empty() {
        None
    } else {
        links
            .iter()
            .copied()
            .reduce(|latest, link| {
                if link_terminal_at(link) > link_terminal_at(latest) {
                    link
                } else {
                    latest
                }
            })
            .and_then(snapshot)
            .map(|snapshot| {
                let text = |key: &str| snapshot.get(key).and_then(Value::as_str).map(str::to_owned);
                PullRequest {
                    state: text("state").unwrap_or_default(),
                    merged_at: text("mergedAt"),
                    closed_at: text("closedAt"),
                }
            })
    };
    if !is_candidate(candidate, now) {
        return None;
    }
    let activity_at = candidate.activity_at();
    // `is_candidate` lets commands and monitors the agent does not await go, so that a dev server
    // left running does not keep a quiet thread open for good. A merge comes right after the
    // agent's turn, while the work it started (a test run for the next pull request) still runs,
    // and settling now would end it with the session; inactivity settles the thread later.
    if let Some(pull_request) = &pull_request
        && candidate.pending_tasks().is_empty()
        && pull_request_settles(candidate, pull_request, rules.on_merge)
    {
        return Some(activity_at);
    }
    let has_pull_request = open_link
        || pull_request.is_some()
        || candidate.present("linkedPullRequest")
        || candidate.present("branchPullRequest");
    if rules.keep_pull_requests && has_pull_request {
        return None;
    }
    let after_days = rules.after_days?;
    let timer_wake = candidate
        .shell_time("snoozedUntil")
        .filter(|until| *until <= now);
    let inactive_since = [
        Some(activity_at),
        candidate.time("lastSnoozeWakeAt"),
        timer_wake,
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or(activity_at);
    ((inactive_since as f64) < now as f64 - after_days * DAY_MS).then_some(inactive_since)
}

/// What the sweep makes of one candidate before it asks whether a terminal still runs a
/// program: `None` leaves it open, `Some(settled_at)` settles it, at `settled_at` when the
/// settings settled it and with no time for a delegated thread, which settles once its work is
/// done. `enabled` is whether the settings settle anything (`configured`); `settings` reads them
/// again, only for a thread that is not delegated and is a candidate, as `thread.auto-settle`
/// does not read them itself.
pub fn sweep(
    candidate: &Candidate,
    enabled: bool,
    settings: impl FnOnce() -> Value,
    now: i64,
) -> Option<Option<i64>> {
    if !(enabled || candidate.delegated()) || !is_candidate(candidate, now) {
        return None;
    }
    if candidate.delegated() {
        return Some(None);
    }
    let rules = Rules::of(&settings(), candidate.project_id());
    let at = settled_at(candidate, &rules, now)?;
    // Keeping threads with an open pull request needs the branch lookup, which is not ported;
    // such a thread stays open.
    if rules.keep_pull_requests
        && candidate
            .payload
            .get("branch")
            .is_some_and(|branch| !branch.is_null())
        && !candidate.has_visible_links()
    {
        return None;
    }
    Some(Some(at))
}

/// The `thread.auto-settle` case's first check: the thread `thread_id` changed since the sweep
/// read it at `snapshot_at`, or something settled or unsettled it meanwhile.
pub fn changed(thread_id: &str, thread: &Thread, snapshot_at: &str) -> Option<Refusal> {
    let changed = thread.settled_override().is_some()
        || match (thread.millis("updatedAt"), parse_millis(snapshot_at)) {
            (Some(updated), Some(snapshot)) => updated > snapshot,
            _ => true,
        };
    changed.then(|| {
        Refusal::Dispatch(format!(
            "Thread {thread_id} changed before automatic settlement."
        ))
    })
}

/// The `thread.auto-settle` case's second check, on the thread's `runs`: a queued run may still
/// start while the latest one ended less than the grace ago.
pub fn queued_may_start(thread_id: &str, runs: &[Map<String, Value>], now: i64) -> Option<Refusal> {
    let ended_at = latest_executed(runs)
        .and_then(|run| run.get("completedAt"))
        .and_then(Value::as_str)
        .and_then(parse_millis)?;
    let queued = runs
        .iter()
        .any(|run| run.get("status").and_then(Value::as_str) == Some("queued"));
    (queued && (now - ended_at).abs() < QUEUED_TURN_START_GRACE_MS).then(|| {
        Refusal::Dispatch(format!(
            "Thread {thread_id} has a queued run that may still start."
        ))
    })
}

/// Where `runSettleScript` runs a settled thread's script: its worktree, for the settlement
/// `settled_at` names, unless its parent owns that worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptTarget<'a> {
    pub worktree: &'a str,
    pub settled_at: i64,
    /// The parent thread whose worktree the script may not run in, when the thread has one.
    pub parent: Option<&'a str>,
}

/// The settle script's target on a thread that is settled and has a worktree, or `None`.
pub fn script_target(thread: &Thread) -> Option<ScriptTarget<'_>> {
    if thread.deleted() || thread.settled_override() != Some("settled") {
        return None;
    }
    let (Some(worktree), Some(settled_at)) =
        (thread.text("worktreePath"), thread.millis("settledAt"))
    else {
        return None;
    };
    let parent = thread
        .get("lineage")
        .and_then(|lineage| lineage.get("parentThreadId"))
        .and_then(Value::as_str);
    Some(ScriptTarget {
        worktree,
        settled_at,
        parent,
    })
}

/// Whether the parent thread owns the worktree, which keeps the settle script out of it.
pub fn parent_owns(parent: &Thread, worktree: &str) -> bool {
    parent.text("worktreePath") == Some(worktree)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tern_server_wire::time::iso;

    use super::*;

    const DAY: i64 = 24 * 60 * 60 * 1000;
    const NOW: i64 = 100 * DAY;

    fn at(millis: i64) -> Value {
        json!(iso(millis))
    }

    fn quiet_for(days: i64) -> Candidate {
        Candidate {
            payload: json!({ "id": "t", "projectId": "p", "createdAt": at(NOW - 30 * DAY) })
                .as_object()
                .unwrap()
                .clone(),
            latest_run_id: Some("r".into()),
            latest_run_status: Some("completed".into()),
            latest_run_completed_at: Some(NOW - days * DAY),
            latest_user_message_at: Some(NOW - days * DAY - 1000),
            ..Candidate::default()
        }
    }

    fn rules(after_days: Option<f64>) -> Rules {
        Rules {
            after_days,
            on_merge: true,
            keep_pull_requests: false,
        }
    }

    #[test]
    fn a_thread_settles_once_quiet_for_the_days_the_settings_give() {
        assert_eq!(settled_at(&quiet_for(6), &rules(Some(7.0)), NOW), None);
        assert_eq!(
            settled_at(&quiet_for(8), &rules(Some(7.0)), NOW),
            Some(NOW - 8 * DAY)
        );
        assert_eq!(settled_at(&quiet_for(8), &rules(None), NOW), None);
    }

    #[test]
    fn a_snooze_a_waiting_guest_or_held_work_keeps_a_thread_open() {
        let mut snoozed = quiet_for(8);
        snoozed.shell.insert("snoozedUntil".into(), at(NOW + DAY));
        assert_eq!(settled_at(&snoozed, &rules(Some(7.0)), NOW), None);

        // A snooze that ran out counts as activity when it woke.
        let mut woke = quiet_for(8);
        woke.shell.insert("snoozedUntil".into(), at(NOW - DAY));
        assert_eq!(settled_at(&woke, &rules(Some(7.0)), NOW), None);

        let mut guest = quiet_for(8);
        guest
            .shell
            .insert("pendingGuestMessageCount".into(), json!(1));
        assert_eq!(settled_at(&guest, &rules(Some(7.0)), NOW), None);

        let mut held = quiet_for(8);
        held.shell.insert(
            "pendingBackgroundTasks".into(),
            json!([{ "taskId": "x", "kind": "subagent" }]),
        );
        assert_eq!(settled_at(&held, &rules(Some(7.0)), NOW), None);

        let mut watch = quiet_for(8);
        watch.shell.insert(
            "pendingBackgroundTasks".into(),
            json!([{ "taskId": "pull-request-watch:1", "kind": "monitor" }]),
        );
        assert_eq!(settled_at(&watch, &rules(Some(7.0)), NOW), None);

        let mut command = quiet_for(8);
        command.shell.insert(
            "pendingBackgroundTasks".into(),
            json!([{ "taskId": "dev", "kind": "command" }]),
        );
        assert!(settled_at(&command, &rules(Some(7.0)), NOW).is_some());
    }

    fn linked(state: &str, terminal_at: i64) -> Candidate {
        let mut candidate = quiet_for(1);
        let key = if state == "merged" {
            "mergedAt"
        } else {
            "closedAt"
        };
        candidate.shell.insert(
            "pullRequests".into(),
            json!([{
                "source": "agent",
                "linkedAt": at(NOW - 2 * DAY),
                "snapshot": { "state": state, key: at(terminal_at) },
            }]),
        );
        candidate
    }

    #[test]
    fn a_linked_pull_request_that_merged_or_closed_settles_its_thread_at_once() {
        let merged = linked("merged", NOW - DAY / 2);
        assert_eq!(
            settled_at(&merged, &rules(None), NOW),
            Some(merged.activity_at())
        );
        let off = Rules {
            on_merge: false,
            ..rules(None)
        };
        assert_eq!(settled_at(&merged, &off, NOW), None);
        assert!(settled_at(&linked("closed", NOW - DAY / 2), &off, NOW).is_some());
        // Merged before the thread was made: it records finished work, not an outcome.
        let mut old = linked("merged", NOW - 40 * DAY);
        old.shell["pullRequests"][0]["linkedAt"] = at(NOW - 41 * DAY);
        assert_eq!(settled_at(&old, &rules(None), NOW), None);
        // Still open: only inactivity settles it, and keeping pull requests keeps it.
        let open = linked("open", NOW);
        assert_eq!(settled_at(&open, &rules(None), NOW), None);
        let mut quiet_open = open.clone();
        quiet_open.latest_run_completed_at = Some(NOW - 8 * DAY);
        quiet_open.latest_user_message_at = Some(NOW - 8 * DAY);
        assert!(settled_at(&quiet_open, &rules(Some(7.0)), NOW).is_some());
        let keep = Rules {
            keep_pull_requests: true,
            ..rules(Some(7.0))
        };
        assert_eq!(settled_at(&quiet_open, &keep, NOW), None);
    }

    /// The agent's pull request merged and it reacted in one turn, the one the merge woke.
    fn merged_and_reacted() -> Candidate {
        let merged_at = NOW - DAY / 2;
        let mut candidate = linked("merged", merged_at);
        candidate.previous_run_requested_at = Some(NOW - DAY - 60_000);
        candidate.latest_run_requested_at = Some(merged_at + 1000);
        candidate.latest_run_completed_at = Some(merged_at + 8000);
        candidate
    }

    #[test]
    fn a_merge_leaves_the_background_work_the_agent_started_running() {
        let reacted = merged_and_reacted();
        assert_eq!(
            settled_at(&reacted, &rules(None), NOW),
            Some(reacted.activity_at())
        );
        // A test run for the next pull request, which the agent did not mark awaited.
        let mut testing = reacted.clone();
        testing.shell.insert(
            "pendingBackgroundTasks".into(),
            json!([{ "taskId": "bhhb8oz76", "kind": "command" }]),
        );
        assert_eq!(settled_at(&testing, &rules(None), NOW), None);
        let mut monitoring = reacted.clone();
        monitoring.shell.insert(
            "pendingBackgroundTasks".into(),
            json!([{ "taskId": "m", "kind": "monitor" }]),
        );
        assert_eq!(settled_at(&monitoring, &rules(None), NOW), None);
        let off = Rules {
            on_merge: false,
            ..rules(None)
        };
        let mut closed = linked("closed", NOW - DAY / 2);
        closed.shell.insert(
            "pendingBackgroundTasks".into(),
            json!([{ "taskId": "b", "kind": "command" }]),
        );
        assert_eq!(settled_at(&closed, &off, NOW), None);
        // Left running for days, it no longer keeps the thread open.
        let mut forgotten = testing.clone();
        forgotten.previous_run_requested_at = Some(NOW - 10 * DAY);
        forgotten.latest_run_requested_at = Some(NOW - 9 * DAY);
        forgotten.latest_run_completed_at = Some(NOW - 8 * DAY);
        forgotten.latest_user_message_at = Some(NOW - 9 * DAY);
        forgotten.shell["pullRequests"][0]["snapshot"]["mergedAt"] = at(NOW - 8 * DAY - 1000);
        forgotten.shell["pullRequests"][0]["linkedAt"] = at(NOW - 10 * DAY);
        assert_eq!(
            settled_at(&forgotten, &rules(Some(7.0)), NOW),
            Some(NOW - 8 * DAY)
        );
    }

    #[test]
    fn a_merge_does_not_settle_a_thread_that_went_on_working_after_it() {
        // The turn the merge woke, then one a monitor's notice started: the agent is on to its
        // next pull request.
        let mut working = merged_and_reacted();
        working.previous_run_requested_at = working.latest_run_requested_at;
        working.latest_run_requested_at = Some(NOW - DAY / 4);
        working.latest_run_completed_at = Some(NOW - DAY / 4 + 5000);
        assert_eq!(settled_at(&working, &rules(None), NOW), None);
        // It still settles once it has been quiet for the days the settings give.
        let mut quiet = working.clone();
        quiet.shell["pullRequests"][0]["snapshot"]["mergedAt"] = at(NOW - 10 * DAY);
        quiet.shell["pullRequests"][0]["linkedAt"] = at(NOW - 11 * DAY);
        quiet.previous_run_requested_at = Some(NOW - 10 * DAY + 1000);
        quiet.latest_run_requested_at = Some(NOW - 9 * DAY);
        quiet.latest_run_completed_at = Some(NOW - 9 * DAY + 5000);
        quiet.latest_user_message_at = Some(NOW - 11 * DAY);
        assert_eq!(
            settled_at(&quiet, &rules(Some(7.0)), NOW),
            Some(NOW - 9 * DAY + 5000)
        );
    }

    #[test]
    fn a_message_just_sent_waits_for_its_run() {
        let mut sent = quiet_for(8);
        sent.latest_user_message_at = Some(NOW - 1000);
        assert_eq!(settled_at(&sent, &rules(Some(0.0)), NOW), None);
    }

    #[test]
    fn a_project_override_wins_over_the_global_setting() {
        let settings = json!({
            "sidebarAutoSettleAfterDays": 7,
            "sidebarAutoSettleOnMerge": true,
            "sidebarAutoSettleKeepPullRequests": false,
            "projectSettingsOverrides": { "p": { "sidebarAutoSettleAfterDays": null } },
        });
        assert_eq!(Rules::of(&settings, "p").after_days, None);
        assert_eq!(Rules::of(&settings, "q").after_days, Some(7.0));
        assert!(configured(&settings));
        let off = json!({
            "sidebarAutoSettleAfterDays": null,
            "sidebarAutoSettleOnMerge": false,
            "projectSettingsOverrides": {},
        });
        assert!(!configured(&off));
    }
}
