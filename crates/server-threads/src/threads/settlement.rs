//! Automatic settlement and the settle script, ported from `ThreadSettlementService.ts`
//! (`resolveAutoSettlementAt`, `isAutoSettlementCandidate`, `isSnoozed`,
//! `threadHasQueuedTurnStart`, the sweep, `runSettleScript`, `cleanUpSettledThread`),
//! `ProjectionStore.getSettlementCandidates` and the `thread.auto-settle` case of
//! `Orchestrator.ts`.
//!
//! Every minute Rust reads the threads that could settle and settles those the settings settle:
//! a thread quiet for `sidebarAutoSettleAfterDays`, one whose linked pull request closed (or
//! merged, with `sidebarAutoSettleOnMerge`) since the user last wrote, and a delegated thread
//! once its work is done. A terminal still running a program keeps its thread open.
//!
//! Where tern settles fewer threads than upstream: a pull request that merged or closed settles
//! its thread only when the agent left no background work running and took at most one turn
//! after it, the turn that reacts to it. Settling ends the session, so a test run or a build
//! the agent started for its next pull request would die with it, and an agent that kept
//! working after the merge is on to the next piece of work, not done. Such a thread settles by
//! inactivity instead, which still ends a dev server left running for days.
//!
//! What it leaves out: the host lookups upstream makes for a thread with a branch and no stored
//! link (`git.branchPullRequest`, `pullRequests.summary`), so such a thread settles only by
//! inactivity, and one that `sidebarAutoSettleKeepPullRequests` would keep for an open pull
//! request stays open; and the sweeps upstream runs at once after a run ends, which the minute's
//! sweep stands in for. A pull request's merge sweeps at once (`settle_soon`). The threads of
//! delegated tasks are swept on their own events as upstream sweeps them (`sweep_thread`, from
//! `delegation::follow`), and a thread that settles, is archived or is deleted sweeps them all.
//! Past upstream, a thread whose latest run is still capturing its checkpoint waits for the
//! capture, which would otherwise make the settle a refused one.
//!
//! A thread that settles closes its terminals, then runs the project's settle script in its
//! worktree, one script at a time, as upstream's does.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::Transaction;
use serde_json::{Map, Value};
use tern_server_terminals::scripts::ScriptTrigger;

use super::command::{Command, Kind};
use super::control::{latest_executed, runs};
use super::decide::{self, Decided, Refusal};
use super::thread::{self, parse_millis};
use super::{Outcome, Threads, workspace};
use tern_server_projection::shell::rows::{
    Location, is_idle_compaction_message, is_silent_shell_run,
};
use tern_server_store::Snapshot;

const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;

/// `QUEUED_TURN_START_GRACE_MS`.
const QUEUED_TURN_START_GRACE_MS: i64 = 2 * 60 * 1000;

/// How often the sweep runs (`Schedule.spaced("1 minute")`).
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// `getSettlementCandidates`: the threads not archived, settled, pinned or kept from settling,
/// with no run under way, no open question and no link card still asking, and subagents only
/// once their parent is done or their own work is. Past upstream, a thread whose latest run is
/// still capturing its checkpoint waits for it: the capture moves the thread's `updatedAt`, so
/// a settle read before it would be refused as changed, and the capture's run update sweeps the
/// thread again.
static CANDIDATES: LazyLock<String> = LazyLock::new(|| {
    let idle_compaction = is_idle_compaction_message("message");
    let silent_latest = is_silent_shell_run("latest");
    let silent_later = is_silent_shell_run("later");
    let silent_previous = is_silent_shell_run("previous");
    format!(
        "SELECT t.thread_id, t.payload_json,
          r.run_id, r.status, r.requested_at, json_extract(r.payload_json, '$.startedAt'),
          r.completed_at,
          (
            SELECT previous.requested_at FROM orchestration_v2_projection_runs previous
            WHERE previous.thread_id = t.thread_id AND NOT {silent_previous}
            ORDER BY previous.ordinal DESC, previous.run_id DESC LIMIT 1 OFFSET 1
          ),
          (
            SELECT message.updated_at FROM orchestration_v2_projection_messages message
            WHERE message.thread_id = t.thread_id AND message.role = 'user'
              AND NOT {idle_compaction}
            ORDER BY message.updated_at DESC, message.message_id DESC LIMIT 1
          ),
          (
            SELECT message.updated_at FROM orchestration_v2_projection_messages message
            WHERE message.thread_id = t.thread_id AND message.role = 'user'
              AND NOT {idle_compaction}
              AND (
                json_extract(message.payload_json, '$.createdBy') = 'user'
                OR (
                  json_extract(message.payload_json, '$.createdBy') = 'agent'
                  AND json_extract(message.payload_json, '$.creationSource') = 'mcp'
                )
              )
            ORDER BY message.updated_at DESC, message.message_id DESC LIMIT 1
          )
        FROM orchestration_v2_projection_threads t
        LEFT JOIN orchestration_v2_projection_runs r ON r.run_id = (
          SELECT latest.run_id FROM orchestration_v2_projection_runs latest
          WHERE latest.thread_id = t.thread_id AND NOT {silent_latest}
          ORDER BY latest.ordinal DESC, latest.run_id DESC LIMIT 1
        )
        WHERE t.deleted_at IS NULL
          AND (?1 IS NULL OR t.thread_id = ?1)
          AND json_extract(t.payload_json, '$.archivedAt') IS NULL
          AND json_extract(t.payload_json, '$.settledOverride') IS NULL
          AND json_extract(t.payload_json, '$.pinnedAt') IS NULL
          AND json_extract(t.payload_json, '$.autoSettleDisabledAt') IS NULL
          AND (
            json_extract(t.payload_json, '$.lineage.relationshipToParent') IS NOT 'subagent'
            OR NOT EXISTS (
              SELECT 1 FROM orchestration_v2_projection_threads parent
              WHERE parent.thread_id = json_extract(t.payload_json, '$.lineage.parentThreadId')
                AND parent.deleted_at IS NULL
                AND json_extract(parent.payload_json, '$.archivedAt') IS NULL
                AND json_extract(parent.payload_json, '$.settledOverride') IS NOT 'settled'
            )
            OR (
              (
                r.status IN ('completed', 'interrupted', 'failed', 'cancelled', 'rolled_back')
                OR (
                  r.run_id IS NULL
                  AND EXISTS (
                    SELECT 1 FROM orchestration_v2_projection_subagents task
                    WHERE task.child_thread_id = t.thread_id
                  )
                )
              )
              AND NOT EXISTS (
                SELECT 1 FROM orchestration_v2_projection_subagents task
                WHERE task.child_thread_id = t.thread_id
                  AND (
                    task.status NOT IN ('completed', 'failed', 'cancelled', 'interrupted')
                    OR task.completion_delivery_state IN ('pending', 'claimed')
                  )
              )
            )
          )
          AND NOT EXISTS (
            SELECT 1 FROM orchestration_v2_projection_runs active
            WHERE active.thread_id = t.thread_id
              AND active.status IN ('preparing', 'starting', 'running', 'waiting')
          )
          AND NOT EXISTS (
            SELECT 1 FROM orchestration_v2_effect_outbox capture
            WHERE capture.effect_id = 'effect:checkpoint.capture:' || r.run_id
              AND capture.status IN ('pending', 'running')
          )
          AND NOT EXISTS (
            SELECT 1 FROM orchestration_v2_projection_runtime_requests request
            WHERE request.thread_id = t.thread_id AND request.status = 'pending'
          )
          AND NOT EXISTS (
            SELECT 1 FROM orchestration_v2_projection_turn_items link
            WHERE link.thread_id = t.thread_id
              AND link.type = 'link_request' AND link.status = 'waiting'
              AND NOT EXISTS (
                SELECT 1 FROM orchestration_v2_projection_runs later
                WHERE later.thread_id = t.thread_id AND later.status = 'completed'
                  AND later.requested_at > COALESCE(
                    json_extract(link.payload_json, '$.startedAt'), link.updated_at
                  )
                  AND NOT {silent_later}
              )
              AND NOT EXISTS (
                SELECT 1 FROM orchestration_v2_projection_messages message
                WHERE message.thread_id = t.thread_id AND message.role = 'user'
                  AND json_extract(message.payload_json, '$.createdBy') = 'user'
                  AND NOT {idle_compaction}
                  AND message.updated_at > COALESCE(
                    json_extract(link.payload_json, '$.startedAt'), link.updated_at
                  )
              )
          )
        ORDER BY t.updated_at ASC, t.thread_id ASC"
    )
});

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
    fn id(&self) -> &str {
        self.payload.get("id").and_then(Value::as_str).unwrap_or("")
    }

    fn project_id(&self) -> &str {
        self.payload
            .get("projectId")
            .and_then(Value::as_str)
            .unwrap_or("")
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
    fn delegated(&self) -> bool {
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
    fn activity_at(&self) -> i64 {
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

/// Reads the candidates with their shells. A thread whose shell Rust does not read is left
/// out, so it never settles on a guess.
fn candidates(
    transaction: &Transaction<'_>,
    only: Option<&str>,
) -> rusqlite::Result<Vec<Candidate>> {
    let mut candidates = Vec::new();
    {
        let mut statement = transaction.prepare_cached(&CANDIDATES)?;
        let mut rows = statement.query([only])?;
        while let Some(row) = rows.next()? {
            let Ok(Value::Object(payload)) = serde_json::from_str(&row.get::<_, String>(1)?) else {
                continue;
            };
            let time = |index: usize| -> rusqlite::Result<Option<i64>> {
                Ok(row
                    .get::<_, Option<String>>(index)?
                    .as_deref()
                    .and_then(parse_millis))
            };
            candidates.push(Candidate {
                payload,
                shell: Map::new(),
                latest_run_id: row.get(2)?,
                latest_run_status: row.get(3)?,
                latest_run_requested_at: time(4)?,
                latest_run_started_at: time(5)?,
                latest_run_completed_at: time(6)?,
                previous_run_requested_at: time(7)?,
                latest_user_message_at: time(8)?,
                latest_resuming_message_at: time(9)?,
            });
        }
    }
    if candidates.is_empty() {
        return Ok(candidates);
    }
    let snapshot = Snapshot::owned(transaction);
    let shells = |ids: &[String]| -> rusqlite::Result<Option<HashMap<String, Map<String, Value>>>> {
        let read = tern_server_projection::shell::threads(
            &snapshot,
            &tern_server_projection::shell::rows::Filter {
                thread_id: None,
                location: Location::Active,
                thread_ids: Some(ids),
                include_deleted: false,
            },
        )?;
        Ok(read.ok().map(|read| {
            read.threads
                .into_iter()
                .filter_map(|shell| match shell {
                    Value::Object(shell) => Some((shell["id"].as_str()?.to_owned(), shell)),
                    _ => None,
                })
                .collect()
        }))
    };
    let ids: Vec<String> = candidates.iter().map(|c| c.id().to_owned()).collect();
    let mut by_id = match shells(&ids)? {
        Some(by_id) => by_id,
        // One thread the shell does not read fails the whole read; read them one by one.
        None => {
            let mut by_id = HashMap::new();
            for id in &ids {
                if let Some(one) = shells(std::slice::from_ref(id))? {
                    by_id.extend(one);
                }
            }
            by_id
        }
    };
    Ok(candidates
        .into_iter()
        .filter_map(|mut candidate| {
            candidate.shell = by_id.remove(candidate.id())?;
            Some(candidate)
        })
        .collect())
}

/// The `thread.auto-settle` case of `Orchestrator.ts`: the thread is settled as `thread.settle`
/// settles it, unless it changed since the sweep read it or a queued run may still start.
pub(super) fn decide_auto_settle(
    transaction: &Transaction<'_>,
    command: &Command,
    snapshot_at: &str,
    settled_at: Option<&str>,
    now: i64,
) -> rusqlite::Result<Decided> {
    let id = &command.thread_id;
    let thread = match thread::read(transaction, id)? {
        None => return Ok(Err(Refusal::Missing)),
        Some(Err(unreadable)) => return Ok(Err(decide::unreadable(unreadable))),
        Some(Ok(thread)) => thread,
    };
    let changed = thread.settled_override().is_some()
        || match (thread.millis("updatedAt"), parse_millis(snapshot_at)) {
            (Some(updated), Some(snapshot)) => updated > snapshot,
            _ => true,
        };
    if changed {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {id} changed before automatic settlement."
        ))));
    }
    let runs = runs(transaction, id)?;
    let ended_at = latest_executed(&runs)
        .and_then(|run| run.get("completedAt"))
        .and_then(Value::as_str)
        .and_then(parse_millis);
    let queued = runs
        .iter()
        .any(|run| run.get("status").and_then(Value::as_str) == Some("queued"));
    if let Some(ended_at) = ended_at
        && queued
        && (now - ended_at).abs() < QUEUED_TURN_START_GRACE_MS
    {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {id} has a queued run that may still start."
        ))));
    }
    let settle = Command {
        command_id: command.command_id.clone(),
        thread_id: id.clone(),
        kind: Kind::Settle {
            expected_latest_run_id: None,
            settled_at: settled_at.map(str::to_owned),
        },
    };
    decide::decide(transaction, &settle, now)
}

/// What the settle script slot keeps: the `settledAt` each thread last ran its script for.
pub(super) type SettleScripts = tokio::sync::Mutex<HashMap<String, i64>>;

impl Threads {
    /// Starts the sweep: now, then a minute after each one ends.
    pub fn settle_automatically(self: &Arc<Self>) {
        self.settling
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let this = self.clone();
        tokio::spawn(async move {
            loop {
                this.sweep().await;
                tokio::select! {
                    () = tokio::time::sleep(SWEEP_INTERVAL) => {}
                    () = this.settle_wake.notified() => {}
                }
            }
        });
    }

    /// Runs the sweep now rather than at its minute: upstream settles a thread as soon as its
    /// pull request's snapshot says it merged.
    pub fn settle_soon(&self) {
        self.settle_wake.notify_one();
    }

    /// One sweep: each candidate the settings settle is settled.
    pub async fn sweep(self: &Arc<Self>) {
        self.sweep_candidates(None).await;
    }

    /// `sweepThread`: one thread is swept as soon as one of its own events may have ended its
    /// work, as upstream sweeps a thread on its events, once automatic settlement runs. The
    /// caller sweeps after the event committed, so the thread read is the one the event left.
    pub(crate) async fn sweep_thread(self: &Arc<Self>, thread_id: &str) {
        if self.settling.load(std::sync::atomic::Ordering::SeqCst) {
            self.sweep_candidates(Some(thread_id.to_owned())).await;
        }
    }

    async fn sweep_candidates(self: &Arc<Self>, only: Option<String>) {
        // A sweep that started while another settled reads what that one left.
        let _sweeping = self.sweeping.lock().await;
        let settings = self.turns.settings();
        let enabled = configured(&settings);
        let db = self.db.clone();
        let read = tokio::task::spawn_blocking(move || {
            db.snapshot(|transaction| candidates(transaction, only.as_deref()))
        })
        .await;
        let candidates = match read {
            Ok(Ok(candidates)) => candidates,
            Ok(Err(error)) => {
                tracing::warn!(%error, "automatic thread settlement sweep failed");
                return;
            }
            Err(_) => return,
        };
        let now = Timestamp::now().as_millisecond();
        for candidate in candidates {
            if !(enabled || candidate.delegated()) || !is_candidate(&candidate, now) {
                continue;
            }
            let settled_at = if candidate.delegated() {
                None
            } else {
                // `thread.auto-settle` does not read the settings again, so read them now.
                let settings = self.turns.settings();
                let rules = Rules::of(&settings, candidate.project_id());
                let Some(at) = settled_at(&candidate, &rules, now) else {
                    continue;
                };
                // Keeping threads with an open pull request needs the branch lookup, which is
                // not ported; such a thread stays open.
                if rules.keep_pull_requests
                    && candidate
                        .payload
                        .get("branch")
                        .is_some_and(|b| !b.is_null())
                    && !candidate.has_visible_links()
                {
                    continue;
                }
                Some(at)
            };
            // A terminal still running a program keeps its thread open; a later sweep settles it.
            if self.turns.has_active_terminal(candidate.id()).await {
                continue;
            }
            self.auto_settle(&candidate, settled_at).await;
        }
    }

    async fn auto_settle(self: &Arc<Self>, candidate: &Candidate, settled_at: Option<i64>) {
        let thread_id = candidate.id().to_owned();
        let command = Command {
            command_id: format!("server:auto-settle:{thread_id}:{}", uuid::Uuid::new_v4()),
            thread_id: thread_id.clone(),
            kind: Kind::AutoSettle {
                snapshot_at: candidate
                    .payload
                    .get("updatedAt")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                settled_at: settled_at.map(thread::iso),
            },
        };
        let this = self.clone();
        let outcome =
            tokio::task::spawn_blocking(move || this.run(&command, &Default::default(), None))
                .await;
        match outcome {
            Ok(Ok(Outcome::Accepted(_))) => {
                self.clean_up_settled(&thread_id);
                self.run_effects_later(&thread_id);
            }
            Ok(Ok(outcome)) => {
                tracing::debug!(thread_id, ?outcome, "automatic thread settlement skipped");
            }
            Ok(Err(error)) => {
                tracing::warn!(thread_id, %error, "automatic thread settlement skipped");
            }
            Err(_) => {}
        }
    }

    /// `cleanUpSettledThread`: a settled thread closes its terminals that stop on settle and
    /// those idle at a prompt, then runs its settle script when it has a worktree.
    pub(super) fn clean_up_settled(self: &Arc<Self>, thread_id: &str) {
        let (this, thread_id) = (self.clone(), thread_id.to_owned());
        tokio::spawn(async move {
            this.turns.settle_terminals(&thread_id).await;
            this.run_settle_script(&thread_id).await;
        });
    }

    /// `runSettleScript`: one at a time, once per settlement, and not in a worktree the thread's
    /// parent owns.
    async fn run_settle_script(self: &Arc<Self>, thread_id: &str) {
        let mut ran = self.settle_scripts.lock().await;
        let db = self.db.clone();
        let id = thread_id.to_owned();
        let read = tokio::task::spawn_blocking(move || {
            db.read::<_, rusqlite::Error>(|transaction| {
                let Some(Ok(thread)) = thread::read(transaction, &id)? else {
                    return Ok(None);
                };
                if thread.deleted() || thread.settled_override() != Some("settled") {
                    return Ok(None);
                }
                let (Some(worktree), Some(settled_at)) =
                    (thread.text("worktreePath"), thread.millis("settledAt"))
                else {
                    return Ok(None);
                };
                let parent = thread
                    .get("lineage")
                    .and_then(|lineage| lineage.get("parentThreadId"))
                    .and_then(Value::as_str);
                if let Some(parent) = parent
                    && let Some(Ok(parent)) = thread::read(transaction, parent)?
                    && parent.text("worktreePath") == Some(worktree)
                {
                    return Ok(None);
                }
                let project = thread
                    .text("projectId")
                    .map(|project| workspace::read_project(transaction, project))
                    .transpose()?
                    .flatten();
                Ok(project.map(|project| (worktree.to_owned(), settled_at, project)))
            })
        })
        .await;
        let Ok(Ok(Some((worktree, settled_at, project)))) = read else {
            return;
        };
        if ran.get(thread_id) == Some(&settled_at) {
            return;
        }
        if !std::path::Path::new(&worktree).exists() {
            tracing::warn!(
                thread_id,
                worktree,
                "settle script skipped: the thread's worktree no longer exists"
            );
            return;
        }
        ran.insert(thread_id.to_owned(), settled_at);
        if let Err(error) = self
            .turns
            .run_script(project.script_input(thread_id, worktree, ScriptTrigger::Settle))
            .await
        {
            tracing::warn!(thread_id, %error, "running a settle script failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const DAY: i64 = 24 * 60 * 60 * 1000;
    const NOW: i64 = 100 * DAY;

    fn iso(millis: i64) -> Value {
        json!(thread::iso(millis))
    }

    fn quiet_for(days: i64) -> Candidate {
        Candidate {
            payload: json!({ "id": "t", "projectId": "p", "createdAt": iso(NOW - 30 * DAY) })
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
        snoozed.shell.insert("snoozedUntil".into(), iso(NOW + DAY));
        assert_eq!(settled_at(&snoozed, &rules(Some(7.0)), NOW), None);

        // A snooze that ran out counts as activity when it woke.
        let mut woke = quiet_for(8);
        woke.shell.insert("snoozedUntil".into(), iso(NOW - DAY));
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

    fn linked(state: &str, at: i64) -> Candidate {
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
                "linkedAt": iso(NOW - 2 * DAY),
                "snapshot": { "state": state, key: iso(at) },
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
        old.shell["pullRequests"][0]["linkedAt"] = iso(NOW - 41 * DAY);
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
        forgotten.shell["pullRequests"][0]["snapshot"]["mergedAt"] = iso(NOW - 8 * DAY - 1000);
        forgotten.shell["pullRequests"][0]["linkedAt"] = iso(NOW - 10 * DAY);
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
        quiet.shell["pullRequests"][0]["snapshot"]["mergedAt"] = iso(NOW - 10 * DAY);
        quiet.shell["pullRequests"][0]["linkedAt"] = iso(NOW - 11 * DAY);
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
