//! Automatic arming and resumption of usage-limit-stopped threads, ported from
//! `orchestration-v2/UsageLimitRecoveryWorker.ts`, `scheduling/DueHint.ts`, and
//! `OrchestratorV2.autoArmLimitRecovery` in `orchestration-v2/Orchestrator.ts`.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use jiff::Timestamp;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;

use super::command::{Command, Kind, LimitRecoveryUpdate};
use super::thread::{self, parse_millis};
use super::{Answer, Outcome, Threads};
use tern_server_projection::limit_recovery::{Candidate, LimitRecovery, candidates, wake_at};

/// Maximum overdue age of a reset window for which background auto-arming still arms a thread.
pub const MAX_OVERDUE_ARM_MS: i64 = 24 * 60 * 60 * 1000;

/// Maximum lifetime of a cached `DueHint` before re-checking projection state (`DueHint.ts`).
const DUE_HINT_MAX_AGE_MS: i64 = 10 * 60 * 1000;

/// How often the usage-limit recovery sweep runs (`Scheduler.ts`).
const SWEEP_INTERVAL: Duration = Duration::from_secs(5);

/// Command produced by [`limit_recovery_command`] for an eligible candidate.
#[derive(Debug, Clone, PartialEq)]
pub enum RecoveryAction {
    AutoArm {
        command_id: String,
        thread_id: String,
        limit_recovery: LimitRecoveryUpdate,
    },
    Resume {
        command: Value,
    },
}

#[derive(Default)]
struct DueHintState {
    version: u64,
    /// `(due_at_ms, checked_at_ms)`. `due_at_ms == None` represents `Infinity` (no future wake).
    hint: Option<(Option<i64>, i64)>,
}

/// Remembers when the worker next has work so idle scheduler ticks skip SQL (`DueHint.ts`).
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
            state.version = state.version.wrapping_add(1);
            state.hint = None;
        }
    }

    pub fn version(&self) -> u64 {
        // After poison, record ignores the version because the cache stays disabled.
        self.cached_state().map_or(0, |state| state.version)
    }

    pub fn is_idle(&self, now_ms: i64) -> bool {
        let Some((due_at_ms, checked_at_ms)) = self.cached_state().and_then(|state| state.hint)
        else {
            return false;
        };
        let still_future = due_at_ms.is_none_or(|due| due > now_ms);
        still_future && now_ms.saturating_sub(checked_at_ms) < DUE_HINT_MAX_AGE_MS
    }

    pub fn record(&self, read_version: u64, due_at_ms: Option<i64>, now_ms: i64) {
        if let Some(mut state) = self.cached_state()
            && state.version == read_version
        {
            state.hint = Some((due_at_ms, now_ms));
        }
    }
}

/// Computes the next `thread.metadata.update` (arm) or `message.dispatch` (resume) command for a
/// usage-limit candidate, or `None` when nothing should fire yet.
pub fn limit_recovery_command(
    candidate: &Candidate,
    auto_resume: bool,
    now_ms: i64,
    snooze: bool,
) -> Option<RecoveryAction> {
    if candidate.last_error_class != "usage_limit"
        || candidate.latest_run_id.is_empty()
        || candidate.archived_at.is_some()
        || candidate.settled_override.as_deref() == Some("settled")
    {
        return None;
    }
    let reset_at = candidate.usage_limit_reset_at.as_deref()?;
    let reset_ms = parse_millis(reset_at)?;
    let baseline_ms = candidate
        .latest_run_completed_at
        .as_deref()
        .and_then(parse_millis)
        .or_else(|| parse_millis(&candidate.updated_at))?;
    // An already-expired window reported with a fresh failure cannot start a retry loop.
    if reset_ms <= baseline_ms {
        return None;
    }

    let identity = format!("{}:{}:{}", candidate.id, candidate.latest_run_id, reset_ms);
    let matches_current = candidate.limit_recovery.as_ref().is_some_and(|recovery| {
        recovery.run_id == candidate.latest_run_id && recovery.reset_at == reset_at
    });
    if !matches_current {
        if now_ms - reset_ms > MAX_OVERDUE_ARM_MS {
            return None;
        }
        if !auto_resume && (!snooze || reset_ms <= now_ms) {
            return None;
        }
        return Some(RecoveryAction::AutoArm {
            command_id: format!("limit-arm:{identity}"),
            thread_id: candidate.id.clone(),
            limit_recovery: LimitRecoveryUpdate {
                run_id: candidate.latest_run_id.clone(),
                reset_at: reset_at.to_owned(),
                auto_resume: Some(auto_resume),
                snooze: Some(snooze && reset_ms > now_ms),
            },
        });
    }

    let recovery = candidate.limit_recovery.as_ref()?;
    if !recovery.auto_resume || reset_ms > now_ms {
        return None;
    }
    if candidate
        .snoozed_until
        .as_deref()
        .and_then(parse_millis)
        .is_some_and(|until| until > now_ms)
    {
        return None;
    }

    let request_part = recovery.request_id.as_deref().unwrap_or("legacy");
    let delivery_identity = format!("{identity}:{request_part}");
    let command_id = format!("limit-resume:{delivery_identity}");
    let mut command = json!({
        "type": "message.dispatch",
        "commandId": command_id,
        "messageId": format!("limit-resume:{delivery_identity}"),
        "threadId": candidate.id,
        "usageLimitContinuationOfRunId": candidate.latest_run_id,
        "text": "Continue where you left off.",
        "attachments": [],
        "dispatchMode": { "type": "start_immediately" },
        "createdBy": "agent",
        "creationSource": "server",
    });
    if let Some(request_id) = &recovery.request_id {
        command["usageLimitRecoveryRequestId"] = json!(request_id);
    }
    Some(RecoveryAction::Resume { command })
}

/// Whether a domain event can make a thread a usage-limit candidate or change its command.
pub fn affects_limit_recovery(event_type: &str, payload: &Value) -> bool {
    event_type.starts_with("thread.")
        || matches!(
            event_type,
            "run.created" | "run.updated" | "runtime-request.updated"
        )
        || event_type.starts_with("provider-session.")
        || (event_type == "turn-item.updated"
            && payload.get("type").and_then(Value::as_str) == Some("error"))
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
        let settings = self.turns.settings();
        let auto_resume = settings["autoResumeLimitedThreads"]
            .as_bool()
            .unwrap_or(false);
        let snooze = settings["snoozeLimitedThreads"].as_bool().unwrap_or(false);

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
                    && let Some(existing) =
                        thread.get("limitRecovery").and_then(LimitRecovery::parse)
                    && existing.run_id == limit_recovery.run_id
                    && existing.reset_at == limit_recovery.reset_at
                {
                    return Ok(None);
                }
                let stopped = crate::turns::steer::stop_reached(
                    transaction,
                    &thread_id_owned,
                    &limit_recovery.run_id,
                )?;
                let effective = if stopped {
                    LimitRecoveryUpdate {
                        run_id: limit_recovery.run_id,
                        reset_at: limit_recovery.reset_at,
                        auto_resume: Some(false),
                        snooze: Some(false),
                    }
                } else {
                    limit_recovery
                };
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
    fn arms_unarmed_candidate_within_24h_overdue_window() {
        let mut c = candidate();
        let reset_ms = BASE_MS + 60_000;
        // Before reset: auto_resume=true, snooze=true -> arms with snooze=true
        let action = limit_recovery_command(&c, true, BASE_MS + 10_000, true).unwrap();
        assert_eq!(
            action,
            RecoveryAction::AutoArm {
                command_id: format!("limit-arm:thread-1:run-1:{reset_ms}"),
                thread_id: "thread-1".to_owned(),
                limit_recovery: LimitRecoveryUpdate {
                    run_id: "run-1".to_owned(),
                    reset_at: thread::iso(reset_ms),
                    auto_resume: Some(true),
                    snooze: Some(true),
                },
            }
        );

        // Snooze only before reset -> arms with auto_resume=false, snooze=true
        let action = limit_recovery_command(&c, false, BASE_MS + 10_000, true).unwrap();
        assert_eq!(
            action,
            RecoveryAction::AutoArm {
                command_id: format!("limit-arm:thread-1:run-1:{reset_ms}"),
                thread_id: "thread-1".to_owned(),
                limit_recovery: LimitRecoveryUpdate {
                    run_id: "run-1".to_owned(),
                    reset_at: thread::iso(reset_ms),
                    auto_resume: Some(false),
                    snooze: Some(true),
                },
            }
        );

        // Snooze only AFTER reset -> returns None (nothing to snooze)
        assert_eq!(
            limit_recovery_command(&c, false, reset_ms + 1_000, true),
            None
        );

        // Past MAX_OVERDUE_ARM_MS -> returns None
        assert_eq!(
            limit_recovery_command(&c, true, reset_ms + MAX_OVERDUE_ARM_MS + 1, true),
            None
        );

        // Settled/archived -> returns None
        c.settled_override = Some("settled".to_owned());
        assert_eq!(
            limit_recovery_command(&c, true, BASE_MS + 10_000, true),
            None
        );
    }

    #[test]
    fn dispatches_resume_only_when_armed_due_and_not_snoozed() {
        let mut c = candidate();
        let reset_ms = BASE_MS + 60_000;
        c.limit_recovery = Some(LimitRecovery {
            request_id: Some("req-abc".to_owned()),
            run_id: "run-1".to_owned(),
            reset_at: thread::iso(reset_ms),
            auto_resume: true,
            snooze: Some(true),
        });

        // Not due yet
        assert_eq!(limit_recovery_command(&c, true, reset_ms - 1, false), None);

        // Due, but still snoozed past reset
        c.snoozed_until = Some(thread::iso(reset_ms + 30_000));
        assert_eq!(
            limit_recovery_command(&c, true, reset_ms + 5_000, false),
            None
        );

        // Once snooze expires too
        let action = limit_recovery_command(&c, true, reset_ms + 30_000, false).unwrap();
        assert_eq!(
            action,
            RecoveryAction::Resume {
                command: json!({
                    "type": "message.dispatch",
                    "commandId": format!("limit-resume:thread-1:run-1:{reset_ms}:req-abc"),
                    "messageId": format!("limit-resume:thread-1:run-1:{reset_ms}:req-abc"),
                    "threadId": "thread-1",
                    "usageLimitContinuationOfRunId": "run-1",
                    "usageLimitRecoveryRequestId": "req-abc",
                    "text": "Continue where you left off.",
                    "attachments": [],
                    "dispatchMode": { "type": "start_immediately" },
                    "createdBy": "agent",
                    "creationSource": "server",
                }),
            }
        );
    }

    #[test]
    fn due_hint_skips_until_due_age_or_invalidation() {
        let due = DueHint::new();
        assert!(!due.is_idle(BASE_MS));

        let v = due.version();
        due.record(v, Some(BASE_MS + 30_000), BASE_MS);
        assert!(due.is_idle(BASE_MS + 29_999));
        assert!(!due.is_idle(BASE_MS + 30_000));

        // 10-minute backstop even if wake is far in the future
        due.record(v, Some(BASE_MS + 60 * 60_000), BASE_MS);
        assert!(due.is_idle(BASE_MS + DUE_HINT_MAX_AGE_MS - 1));
        assert!(!due.is_idle(BASE_MS + DUE_HINT_MAX_AGE_MS));

        // Invalidation clears hint and blocks stale record
        let old_v = due.version();
        due.invalidate();
        assert!(!due.is_idle(BASE_MS));
        due.record(old_v, None, BASE_MS);
        assert!(!due.is_idle(BASE_MS));

        // Matching version records Infinity (None)
        due.record(due.version(), None, BASE_MS);
        assert!(due.is_idle(BASE_MS + 60_000));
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

    #[test]
    fn affects_limit_recovery_filters_events() {
        assert!(affects_limit_recovery(
            "thread.metadata-updated",
            &json!({})
        ));
        assert!(affects_limit_recovery("run.created", &json!({})));
        assert!(affects_limit_recovery("run.updated", &json!({})));
        assert!(affects_limit_recovery(
            "runtime-request.updated",
            &json!({})
        ));
        assert!(affects_limit_recovery(
            "provider-session.updated",
            &json!({})
        ));
        assert!(affects_limit_recovery(
            "turn-item.updated",
            &json!({ "type": "error" })
        ));
        assert!(!affects_limit_recovery(
            "turn-item.updated",
            &json!({ "type": "assistant_message" })
        ));
        assert!(!affects_limit_recovery("message.updated", &json!({})));
    }
}
