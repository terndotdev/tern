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
//!
//! What it decides from what it reads is `tern-server-threads-model`'s `threads::settlement`:
//! whether the settings settle anything, which candidate settles and when, what
//! `thread.auto-settle` refuses and where the settle script runs. This module reads the
//! candidates, the settings, the terminals, the runs and the threads, and settles and runs the
//! script.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::Transaction;
use serde_json::{Map, Value};
use tern_server_terminals::scripts::ScriptTrigger;

use super::command::{Command, Kind};
use super::control::runs;
use super::decide::{self, Decided, Refusal};
use super::thread::{self, parse_millis};
use super::{Outcome, Threads, workspace};
use tern_server_projection::shell::rows::{
    Location, is_idle_compaction_message, is_silent_shell_run,
};
use tern_server_store::Snapshot;
use tern_server_threads_model::threads::settlement::{
    Candidate, ScriptTarget, changed, configured, parent_owns, queued_may_start, script_target,
    sweep,
};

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
            if payload
                .get("lineage")
                .is_some_and(|l| l["relationshipToParent"] == "subagent")
                && super::delegation::completion::owes_result(
                    transaction,
                    &row.get::<_, String>(0)?,
                )?
            {
                continue;
            }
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
    if let Some(refusal) = changed(id, &thread, snapshot_at) {
        return Ok(Err(refusal));
    }
    if super::delegation::completion::owes_result(transaction, id)? {
        return Ok(Err(Refusal::Dispatch(
            "The delegated task is still waiting for its result.".into(),
        )));
    }
    if let Some(refusal) = queued_may_start(id, &runs(transaction, id)?, now) {
        return Ok(Err(refusal));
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
            // `thread.auto-settle` does not read the settings again, so the sweep reads them for
            // each candidate it may settle.
            let Some(settled_at) = sweep(&candidate, enabled, || self.turns.settings(), now) else {
                continue;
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
                snapshot_at: candidate.snapshot_at().to_owned(),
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
                let Some(ScriptTarget {
                    worktree,
                    settled_at,
                    parent,
                }) = script_target(&thread)
                else {
                    return Ok(None);
                };
                if let Some(parent) = parent
                    && let Some(Ok(parent)) = thread::read(transaction, parent)?
                    && parent_owns(&parent, worktree)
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
