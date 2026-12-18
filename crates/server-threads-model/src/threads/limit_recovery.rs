//! What usage-limit recovery decides, ported from `UsageLimitRecoveryWorker.ts` (the command a
//! candidate gets and the events that change it), `scheduling/DueHint.ts` (when the sweep next
//! has work) and `OrchestratorV2.autoArmLimitRecovery` in `orchestration-v2/Orchestrator.ts`
//! (what an arm writes), from the settings, candidates and thread `tern-server-threads`'
//! `limit_recovery` reads and hands in: whether a candidate is armed or resumed and with which
//! command, which domain events make the sweep look again, when an idle sweep may skip the
//! database, and whether an arm writes anything and what.
//!
//! What reads the store or the settings, or runs the commands, stays there: the candidates and
//! wake-time queries, the event cursor, the settings, the lock around the hint, whether Stop
//! already reached the run, and the arm and resume themselves.

use serde_json::{Value, json};
use tern_server_projection_model::limit_recovery::{Candidate, LimitRecovery};
use tern_server_wire::time::parse_millis;

use super::decide::LimitRecoveryUpdate;

/// Maximum overdue age of a reset window for which background auto-arming still arms a thread.
pub const MAX_OVERDUE_ARM_MS: i64 = 24 * 60 * 60 * 1000;

/// Maximum lifetime of a cached `DueHint` before re-checking projection state (`DueHint.ts`).
pub const DUE_HINT_MAX_AGE_MS: i64 = 10 * 60 * 1000;

/// The text a resumed thread is sent.
pub const RESUME_TEXT: &str = "Continue where you left off.";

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

/// The settings a sweep reads: whether a limited thread resumes on its own once its window
/// resets, and whether it is snoozed until then. Either is off unless set to `true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Toggles {
    pub auto_resume: bool,
    pub snooze: bool,
}

impl Toggles {
    pub fn of(settings: &Value) -> Self {
        Self {
            auto_resume: settings["autoResumeLimitedThreads"]
                .as_bool()
                .unwrap_or(false),
            snooze: settings["snoozeLimitedThreads"].as_bool().unwrap_or(false),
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
        "text": RESUME_TEXT,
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

/// When the sweep next has work, so idle ticks skip the database (`DueHint.ts`). A change that
/// may matter bumps the version, so a wake time read before it is never recorded after it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DueHintState {
    version: u64,
    /// `(due_at_ms, checked_at_ms)`. `due_at_ms == None` represents `Infinity` (no future wake).
    hint: Option<(Option<i64>, i64)>,
}

impl DueHintState {
    pub fn invalidate(&mut self) {
        self.version = self.version.wrapping_add(1);
        self.hint = None;
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn is_idle(&self, now_ms: i64) -> bool {
        let Some((due_at_ms, checked_at_ms)) = self.hint else {
            return false;
        };
        let still_future = due_at_ms.is_none_or(|due| due > now_ms);
        still_future && now_ms.saturating_sub(checked_at_ms) < DUE_HINT_MAX_AGE_MS
    }

    pub fn record(&mut self, read_version: u64, due_at_ms: Option<i64>, now_ms: i64) {
        if self.version == read_version {
            self.hint = Some((due_at_ms, now_ms));
        }
    }
}

/// Whether the thread's stored `limitRecovery` already arms the update's window, so the arm
/// writes nothing and gives no receipt.
pub fn already_armed(stored: Option<&Value>, update: &LimitRecoveryUpdate) -> bool {
    stored
        .and_then(LimitRecovery::parse)
        .is_some_and(|existing| {
            existing.run_id == update.run_id && existing.reset_at == update.reset_at
        })
}

/// What an arm writes: the update as the sweep decided it, or, once `thread.stop` reached the
/// run, the same window with neither auto-resume nor snooze.
pub fn arm_update(update: LimitRecoveryUpdate, stopped: bool) -> LimitRecoveryUpdate {
    if stopped {
        LimitRecoveryUpdate {
            run_id: update.run_id,
            reset_at: update.reset_at,
            auto_resume: Some(false),
            snooze: Some(false),
        }
    } else {
        update
    }
}

#[cfg(test)]
mod tests {
    use tern_server_wire::time::iso;

    use super::*;

    const BASE_MS: i64 = 1_767_225_600_000; // 2026-01-01T00:00:00.000Z

    fn candidate() -> Candidate {
        Candidate {
            id: "thread-1".to_owned(),
            last_error_class: "usage_limit".to_owned(),
            usage_limit_reset_at: Some(iso(BASE_MS + 60_000)),
            latest_run_id: "run-1".to_owned(),
            latest_run_completed_at: Some(iso(BASE_MS)),
            updated_at: iso(BASE_MS),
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
                    reset_at: iso(reset_ms),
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
                    reset_at: iso(reset_ms),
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
            reset_at: iso(reset_ms),
            auto_resume: true,
            snooze: Some(true),
        });

        // Not due yet
        assert_eq!(limit_recovery_command(&c, true, reset_ms - 1, false), None);

        // Due, but still snoozed past reset
        c.snoozed_until = Some(iso(reset_ms + 30_000));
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
        let mut due = DueHintState::default();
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
