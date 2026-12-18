//! Automatic arming and resumption of usage-limit-stopped threads, ported from
//! `orchestration-v2/UsageLimitRecoveryWorker.ts`, `scheduling/DueHint.ts`, and
//! `OrchestratorV2.autoArmLimitRecovery` in `orchestration-v2/Orchestrator.ts`. What they decide
//! of the settings, candidates and thread read here (the command a candidate gets, the events
//! that change it, when an idle sweep skips the database and what an arm writes) is
//! `tern-server-threads-model`'s `threads::limit_recovery`, re-exported here.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use jiff::Timestamp;
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;

use super::command::{Command, Kind, LimitRecoveryUpdate};
use super::thread;
use super::{Answer, Outcome, Threads};
use tern_server_projection::limit_recovery::{candidates, wake_at};
pub use tern_server_threads_model::threads::limit_recovery::{
    DUE_HINT_MAX_AGE_MS, DueHintState, MAX_OVERDUE_ARM_MS, RecoveryAction, Toggles,
    affects_limit_recovery, already_armed, arm_update, limit_recovery_command,
};

/// How often the usage-limit recovery sweep runs (`Scheduler.ts`).
const SWEEP_INTERVAL: Duration = Duration::from_secs(5);

/// The sweep's [`DueHintState`] behind a lock. A poisoned lock turns the hint off, so every
/// sweep checks the database rather than trusting a hint a failed writer left.
#[derive(Default)]
pub struct DueHint {
    state: Mutex<DueHintState>,
    reported_poison: AtomicBool,
}

impl DueHint {
    pub fn new() -> Self {
        Self::default()
    }

    fn cached_state(&self) -> Option<MutexGuard<'_, DueHintState>> {
        match self.state.lock() {
            Ok(state) => Some(state),
            Err(_) => {
                if !self.reported_poison.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        "usage-limit recovery hint is poisoned; checking the database each sweep"
                    );
                }
                None
            }
        }
    }

    pub fn invalidate(&self) {
        if let Some(mut state) = self.cached_state() {
            state.invalidate();
        }
    }

    pub fn version(&self) -> u64 {
        // After poison, record ignores the version because the cache stays disabled.
        self.cached_state().map_or(0, |state| state.version())
    }

    pub fn is_idle(&self, now_ms: i64) -> bool {
        self.cached_state()
            .is_some_and(|state| state.is_idle(now_ms))
    }

    pub fn record(&self, read_version: u64, due_at_ms: Option<i64>, now_ms: i64) {
        if let Some(mut state) = self.cached_state() {
            state.record(read_version, due_at_ms, now_ms);
        }
    }
}

fn last_sequence(threads: &Threads) -> rusqlite::Result<i64> {
    threads.db().snapshot(|snapshot| {
        snapshot.query_row(
            "SELECT COALESCE(MAX(sequence), 0) FROM orchestration_events",
            [],
            |row| row.get(0),
        )
    })
}

fn events_after(threads: &Threads, cursor: i64) -> rusqlite::Result<Vec<(i64, String, Value)>> {
    threads.db().snapshot(|snapshot| {
        let mut statement = snapshot.prepare_cached(
            "SELECT sequence, event_type, payload_json \
             FROM orchestration_events \
             WHERE sequence > ?1 ORDER BY sequence",
        )?;
        let rows = statement
            .query_map([cursor], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .map(|(sequence, event_type, payload)| {
                let payload = serde_json::from_str(&payload).unwrap_or(Value::Null);
                (sequence, event_type, payload)
            })
            .collect())
    })
}

impl Threads {
    /// Starts the usage-limit recovery worker (`UsageLimitRecoveryWorker`), invalidating its due
    /// hint on relevant domain events and settings changes and sweeping every five seconds.
    pub fn recover_limited_threads(self: &Arc<Self>) {
        let due = Arc::new(DueHint::new());

        let threads = self.clone();
        let due_events = due.clone();
        let mut changes = self.db().changes();
        tokio::spawn(async move {
            let reader = threads.clone();
            let mut cursor = match tokio::task::spawn_blocking(move || last_sequence(&reader)).await
            {
                Ok(Ok(cursor)) => cursor,
                Ok(Err(error)) => {
                    tracing::warn!(%error, "reading the initial usage-limit recovery cursor failed");
                    return;
                }
                Err(error) => {
                    tracing::warn!(%error, "the usage-limit recovery cursor reader stopped");
                    return;
                }
            };
            // The initial sweep can run before the cursor is read. Scan again
            // for any changes included in that cursor after the first sweep.
            due_events.invalidate();
            while changes.changed().await.is_ok() {
                let reader = threads.clone();
                let events = match tokio::task::spawn_blocking(move || {
                    events_after(&reader, cursor)
                })
                .await
                {
                    Ok(Ok(events)) => events,
                    Ok(Err(error)) => {
                        tracing::warn!(
                            %error,
                            "reading events for usage-limit recovery failed"
                        );
                        due_events.invalidate();
                        continue;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "the usage-limit recovery event reader stopped");
                        due_events.invalidate();
                        continue;
                    }
                };
                for (sequence, event_type, payload) in events {
                    cursor = sequence;
                    if affects_limit_recovery(&event_type, &payload) {
                        due_events.invalidate();
                    }
                }
            }
        });

        let due_settings = due.clone();
        let mut settings_changes = self.turns.subscribe_settings();
        tokio::spawn(async move {
            loop {
                match settings_changes.recv().await {
                    Ok(_) | Err(RecvError::Lagged(_)) => due_settings.invalidate(),
                    Err(RecvError::Closed) => return,
                }
            }
        });

        let this = self.clone();
        tokio::spawn(async move {
            loop {
                this.sweep_limit_recovery(&due).await;
                tokio::time::sleep(SWEEP_INTERVAL).await;
            }
        });
    }

    /// Runs one usage-limit recovery sweep (`UsageLimitRecoveryWorker.sweep`).
    pub async fn sweep_limit_recovery(self: &Arc<Self>, due: &DueHint) {
        let now_ms = Timestamp::now().as_millisecond();
        if due.is_idle(now_ms) {
            return;
        }
        let read_version = due.version();
        let Toggles {
            auto_resume,
            snooze,
        } = Toggles::of(&self.turns.settings());

        let db = self.db().clone();
        let candidates_read = tokio::task::spawn_blocking(move || {
            db.snapshot(|transaction| {
                let snapshot = tern_server_store::Snapshot::owned(transaction);
                candidates(&snapshot, auto_resume, snooze, now_ms)
            })
        })
        .await;
        let candidates = match candidates_read {
            Ok(Ok(candidates)) => candidates,
            Ok(Err(error)) => {
                tracing::warn!(%error, "reading usage-limit recovery candidates failed");
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "the usage-limit recovery candidate reader stopped");
                return;
            }
        };

        let mut acted = false;
        for candidate in candidates {
            let Some(action) = limit_recovery_command(&candidate, auto_resume, now_ms, snooze)
            else {
                continue;
            };
            acted = true;
            match action {
                RecoveryAction::AutoArm {
                    command_id,
                    thread_id,
                    limit_recovery,
                } => {
                    self.auto_arm_limit_recovery(&command_id, &thread_id, limit_recovery)
                        .await;
                }
                RecoveryAction::Resume { command } => match self.dispatch(&command).await {
                    Answer::Exit(Ok(_)) => {}
                    Answer::Exit(Err(error)) => {
                        tracing::warn!(
                            thread_id = %candidate.id,
                            ?error,
                            "orchestration-v2.limit-recovery.dispatch-failed"
                        );
                    }
                    Answer::Defect(defect) => {
                        tracing::warn!(
                            thread_id = %candidate.id,
                            %defect,
                            "orchestration-v2.limit-recovery.dispatch-failed"
                        );
                    }
                },
            }
        }
        // A sweep that acted, or failed to, re-checks on the next tick.
        if acted {
            return;
        }

        let db = self.db().clone();
        let wake_read = tokio::task::spawn_blocking(move || {
            db.snapshot(|transaction| {
                let snapshot = tern_server_store::Snapshot::owned(transaction);
                wake_at(&snapshot, now_ms)
            })
        })
        .await;
        match wake_read {
            Ok(Ok(wake)) => due.record(read_version, wake, now_ms),
            Ok(Err(error)) => tracing::warn!(%error, "reading limit recovery wake time failed"),
            Err(error) => tracing::warn!(%error, "the limit recovery wake time reader stopped"),
        }
    }

    /// Atomically arms `limitRecovery` on a thread (`OrchestratorV2.autoArmLimitRecovery`),
    /// returning early without a receipt if the same `(runId, resetAt)` was already configured
    /// and forcing `autoResume: false, snooze: false` if `thread.stop` already reached the run.
    pub async fn auto_arm_limit_recovery(
        self: &Arc<Self>,
        command_id: &str,
        thread_id: &str,
        limit_recovery: LimitRecoveryUpdate,
    ) {
        let threads = self.clone();
        let command_id_owned = command_id.to_owned();
        let thread_id_owned = thread_id.to_owned();
        let outcome = tokio::task::spawn_blocking(move || {
            threads.db.write(|transaction| {
                if let Some(Ok(thread)) = thread::read(transaction, &thread_id_owned)?
                    && already_armed(thread.get("limitRecovery"), &limit_recovery)
                {
                    return Ok(None);
                }
                let stopped = crate::turns::steer::stop_reached(
                    transaction,
                    &thread_id_owned,
                    &limit_recovery.run_id,
                )?;
                let effective = arm_update(limit_recovery, stopped);
                let command = Command {
                    command_id: command_id_owned,
                    thread_id: thread_id_owned,
                    kind: Kind::MetadataUpdate {
                        title: None,
                        regenerate_title: None,
                        limit_recovery: Some(Some(effective)),
                    },
                };
                threads
                    .run_in_transaction(transaction, &command, &HashSet::new(), None)
                    .map(Some)
            })
        })
        .await;

        match outcome {
            Ok(Ok(None)) => {}
            Ok(Ok(Some(Outcome::Accepted(_)))) => {
                self.run_effects_later(thread_id);
            }
            Ok(Ok(Some(Outcome::Failed(cause)))) => {
                tracing::warn!(
                    thread_id,
                    command_id,
                    cause = cause.message,
                    "orchestration-v2.limit-recovery.dispatch-failed"
                );
            }
            Ok(Ok(Some(Outcome::NotApplied(what)))) => {
                tracing::warn!(
                    thread_id,
                    command_id,
                    what,
                    "auto-arm limit recovery was not applied"
                );
            }
            Ok(Err(error)) => {
                tracing::warn!(thread_id, command_id, %error, "auto-arm limit recovery failed");
            }
            Ok(Ok(Some(Outcome::InterruptUnchanged { .. }))) => {}
            Err(error) => {
                tracing::warn!(thread_id, command_id, %error, "the limit recovery arm worker stopped");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tern_server_projection::limit_recovery::{Candidate, LimitRecovery};

    use super::thread::parse_millis;
    use super::*;

    const BASE_MS: i64 = 1_767_225_600_000; // 2026-01-01T00:00:00.000Z

    fn candidate() -> Candidate {
        Candidate {
            id: "thread-1".to_owned(),
            last_error_class: "usage_limit".to_owned(),
            usage_limit_reset_at: Some(thread::iso(BASE_MS + 60_000)),
            latest_run_id: "run-1".to_owned(),
            latest_run_completed_at: Some(thread::iso(BASE_MS)),
            updated_at: thread::iso(BASE_MS),
            archived_at: None,
            settled_override: None,
            limit_recovery: None,
            snoozed_until: None,
        }
    }

    #[test]
    fn poisoned_due_hint_cannot_suppress_sweeps() {
        let due = DueHint::new();
        let version = due.version();
        due.record(version, None, BASE_MS);
        assert!(due.is_idle(BASE_MS));

        let failed_writer = std::panic::catch_unwind(|| {
            let _state = due.state.lock().unwrap();
            panic!("synthetic due-hint writer interruption");
        });
        assert!(failed_writer.is_err());
        assert!(!due.is_idle(BASE_MS));
        due.invalidate();
        due.record(due.version(), None, BASE_MS);
        assert!(!due.is_idle(BASE_MS));
    }

    #[tokio::test]
    async fn recovery_arm_and_resume_do_not_repeat_after_reopening_the_database() {
        use crate::turns::intake::tests::{COORDINATOR, coordinator, steers};
        let fixture = coordinator(steers(), "failed", "failed");
        let reset_at = "2026-12-10T17:00:00.000Z";
        fixture
            .db
            .write::<_, rusqlite::Error>(|tx| {
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_turn_items
                     (turn_item_id, thread_id, run_id, node_id, ordinal, type, status,
                      updated_at, payload_json)
                     VALUES ('test-limit', ?1, 'r1', 'n1', 1, 'error', 'failed', ?2, ?3)",
                    rusqlite::params![
                        COORDINATOR,
                        reset_at,
                        json!({"type": "error", "status": "failed", "failure": {
                            "class": "usage_limit", "resetAt": reset_at,
                            "message": "Fixture usage limit", "code": null
                        }})
                        .to_string()
                    ],
                )
            })
            .unwrap();
        let dir = fixture.db.path().parent().unwrap();
        std::fs::write(
            dir.join("settings.json"),
            r#"{"providerInstances":{"claude":{"driver":"claudeAgent"}}}"#,
        )
        .unwrap();
        let reopen = || {
            let db = Arc::new(crate::db::Database::open(dir).unwrap());
            let settings = crate::settings::Settings::open(dir.join("settings.json"));
            let turns = crate::turns::Turns::new(db.clone(), settings, Arc::default());
            let registry = tern_server_provider::Registry::new();
            let adapter = registry.adapter(None);
            let (_, events) = tokio::sync::mpsc::channel(1);
            turns.attach(Arc::new(registry.route("claudeAgent", adapter)), events);
            Threads::new(
                db.clone(),
                crate::legacy::Legacy::new(db),
                dir.to_owned(),
                turns,
                crate::assets::Assets::new(dir, dir),
                Arc::new(tern_server_vcs::worktrees::Worktrees::new(
                    dir.join("worktrees").display().to_string(),
                    dir.display().to_string(),
                )),
            )
        };
        let update = LimitRecoveryUpdate {
            run_id: "r1".into(),
            reset_at: reset_at.into(),
            auto_resume: Some(true),
            snooze: Some(false),
        };

        let first = reopen();
        first
            .auto_arm_limit_recovery("first-arm", COORDINATOR, update.clone())
            .await;
        let committed = last_sequence(&first).unwrap();
        assert!(committed > 0);
        drop(first);

        let reopened = reopen();
        reopened
            .auto_arm_limit_recovery("retry-arm", COORDINATOR, update)
            .await;
        assert_eq!(last_sequence(&reopened).unwrap(), committed);
        let stored = reopened
            .db()
            .read::<_, rusqlite::Error>(|tx| thread::read(tx, COORDINATOR))
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.get("limitRecovery").unwrap()["requestId"],
            "first-arm"
        );

        let recovery = LimitRecovery::parse(stored.get("limitRecovery").unwrap()).unwrap();
        let mut stopped = candidate();
        stopped.id = COORDINATOR.into();
        stopped.latest_run_id = "r1".into();
        stopped.latest_run_completed_at = Some("2026-12-10T16:00:00.000Z".into());
        stopped.usage_limit_reset_at = Some(reset_at.into());
        stopped.limit_recovery = Some(recovery);
        let Some(RecoveryAction::Resume { command }) =
            limit_recovery_command(&stopped, true, parse_millis(reset_at).unwrap(), false)
        else {
            panic!("the fixture must be due for auto-resume");
        };
        let message_id = command["messageId"].as_str().unwrap();
        let command = crate::threads::command::decode(&command).unwrap();
        let record = |threads: &Threads| {
            threads
                .db()
                .write::<_, rusqlite::Error>(|tx| {
                    threads.run_in_transaction(tx, &command, &HashSet::new(), None)
                })
                .unwrap()
        };
        let Outcome::Accepted(sequence) = record(&reopened) else {
            panic!("the fixture resume must commit");
        };
        drop(reopened);
        let restarted = reopen();
        assert!(matches!(record(&restarted), Outcome::Accepted(replayed) if replayed == sequence));
        assert_eq!(last_sequence(&restarted).unwrap(), sequence);
        let messages: i64 = restarted
            .db()
            .read::<_, rusqlite::Error>(|tx| {
                tx.query_row(
                "SELECT COUNT(*) FROM orchestration_v2_projection_messages WHERE message_id = ?1",
                [message_id], |row| row.get(0),
            )
            })
            .unwrap();
        assert_eq!(messages, 1);
    }
}
