//! The notice over the composer while a usage limit holds a thread's run:
//! when the limit resets, and whether the run resumes or the thread sleeps
//! until then, which the user can change.
//!
//! Ported from `UsageLimitRecoveryBanner.tsx` in
//! `upstream/apps/web/src/components/chat`, and `limitRecoveryOwnsSnooze` in
//! `upstream/packages/client-runtime/src/state/threadExecution.ts`.

use jiff::Timestamp;
use tern_core::command::new_id;
use tern_core::is_usage_limited;
use tern_protocol::command::{Command, LimitRecoveryUpdate};
use tern_protocol::ids::RunId;
use tern_protocol::shell::{SettledOverride, ThreadShell};

/// What the notice reads of a thread a usage limit stopped.
#[derive(Debug, Clone, PartialEq)]
pub struct Recovery {
    pub thread: ThreadShell,
    /// The run the limit stopped.
    pub run: RunId,
    /// When the limit resets, if the provider said.
    pub reset_at: Option<String>,
    /// Whether the run and the reset leave anything to schedule. The server
    /// refuses changes while a request waits on the user, or once the thread
    /// is settled.
    pub can_schedule: bool,
    /// Whether the run resumes at the reset.
    pub resumes: bool,
    /// When the run resumes: the reset, or a snooze that ends later. `None` with `resumes` for
    /// a snooze without end, which holds the run until the user wakes the thread.
    pub display_at: Option<String>,
}

/// What the notice says of the reset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Description {
    /// The run resumes at this time, which is still to come.
    Resumes(String),
    /// The limit reset at this time, already past.
    Reset(String),
    /// The limit resets at this time.
    Resets(String),
    /// The provider did not say when.
    Unknown,
}

/// The first of the notice's two buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeAction {
    ResumeAtReset,
    CancelAutoResume,
    ResumeNow,
}

/// The second of the notice's two buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnoozeAction {
    SnoozeUntilReset,
    WakeNow,
}

/// The notice for `thread`, while a usage limit holds its latest run.
pub fn recovery(thread: &ThreadShell) -> Option<Recovery> {
    if !is_usage_limited(thread) {
        return None;
    }
    let run = thread.latest_run_id.clone()?;
    let reset_at = thread.usage_limit_reset_at.clone();
    let stopped_at = thread
        .latest_run_completed_at
        .as_deref()
        .unwrap_or(&thread.updated_at);
    let can_schedule = thread.settled_override != Some(SettledOverride::Settled)
        && thread.pending_runtime_request.is_none()
        && reset_at
            .as_deref()
            .zip(parse(Some(stopped_at)))
            .and_then(|(reset, stopped)| Some(parse(Some(reset))? > stopped))
            .unwrap_or(false);
    let resumes = can_schedule
        && thread.limit_recovery.as_ref().is_some_and(|recovery| {
            recovery.run_id == run
                && Some(&recovery.reset_at) == reset_at.as_ref()
                && recovery.auto_resume
        });
    let snooze_later = resumes
        && parse(thread.snoozed_until.as_deref())
            .zip(parse(reset_at.as_deref()))
            .is_some_and(|(snooze, reset)| snooze > reset);
    let display_at = if resumes && thread.snoozed_until.as_deref().is_some_and(is_without_end) {
        None
    } else if snooze_later {
        thread.snoozed_until.clone()
    } else {
        reset_at.clone()
    };
    Some(Recovery {
        thread: thread.clone(),
        run,
        reset_at,
        can_schedule,
        resumes,
        display_at,
    })
}

impl Recovery {
    /// Whether the limit has reset by `now`.
    pub fn reset_passed(&self, now: Timestamp) -> bool {
        parse(self.reset_at.as_deref()).is_some_and(|at| at <= now)
    }

    /// The next time the notice reads differently, when there is one to come.
    pub fn next_change(&self, now: Timestamp) -> Option<Timestamp> {
        [
            parse(self.reset_at.as_deref()),
            parse(self.display_at.as_deref()),
        ]
        .into_iter()
        .flatten()
        .filter(|at| *at > now)
        .min()
    }

    /// What the notice says of the reset at `now`, with `format` showing a
    /// time.
    pub fn description(
        &self,
        now: Timestamp,
        format: impl Fn(&str) -> Option<String>,
    ) -> Description {
        let display_passed = parse(self.display_at.as_deref()).is_some_and(|at| at <= now);
        let upcoming = self.resumes && self.display_at.is_some() && !display_passed;
        let shown = if upcoming {
            self.display_at.as_deref()
        } else {
            self.reset_at.as_deref()
        };
        let Some(time) = shown.and_then(format) else {
            return Description::Unknown;
        };
        if upcoming {
            Description::Resumes(time)
        } else if self.reset_passed(now) {
            Description::Reset(time)
        } else {
            Description::Resets(time)
        }
    }

    /// Whether the user's choice to resume at this reset stands.
    fn scheduled(&self) -> bool {
        self.thread.limit_recovery.as_ref().is_some_and(|recovery| {
            recovery.run_id == self.run
                && Some(&recovery.reset_at) == self.reset_at.as_ref()
                && recovery.auto_resume
        })
    }

    /// Whether the thread sleeps until this reset because the notice put it
    /// to sleep, and the reset is still to come at `now`. The server leaves
    /// the snooze in place after it wakes the thread.
    pub fn snoozed(&self, now: Timestamp) -> bool {
        owns_snooze(&self.thread, &self.run, self.reset_at.as_deref()) && !self.reset_passed(now)
    }

    pub fn resume_action(&self, now: Timestamp) -> ResumeAction {
        if self.scheduled() {
            ResumeAction::CancelAutoResume
        } else if self.reset_passed(now) {
            ResumeAction::ResumeNow
        } else {
            ResumeAction::ResumeAtReset
        }
    }

    pub fn snooze_action(&self, now: Timestamp) -> SnoozeAction {
        if self.snoozed(now) {
            SnoozeAction::WakeNow
        } else {
            SnoozeAction::SnoozeUntilReset
        }
    }

    /// Whether the snooze button does nothing at `now`: a reset already past
    /// leaves nothing to sleep until.
    pub fn snooze_disabled(&self, now: Timestamp) -> bool {
        !self.snoozed(now) && self.reset_passed(now)
    }

    /// The command the resume button sends: it turns resuming at the reset
    /// on, or off when it is on.
    pub fn toggle_resume(&self) -> Option<Command> {
        self.update(Some(!self.scheduled()), None)
    }

    /// The command the snooze button sends at `now`, or `None` when the
    /// reset has passed and there is nothing to sleep until.
    pub fn toggle_snooze(&self, now: Timestamp) -> Option<Command> {
        let snoozed = self.snoozed(now);
        if !snoozed && self.reset_passed(now) {
            return None;
        }
        self.update(None, Some(!snoozed))
    }

    fn update(&self, auto_resume: Option<bool>, snooze: Option<bool>) -> Option<Command> {
        Some(Command::ThreadMetadataUpdate {
            command_id: new_id(),
            thread_id: self.thread.id.clone(),
            limit_recovery: LimitRecoveryUpdate {
                run_id: self.run.clone(),
                reset_at: self.reset_at.clone()?,
                auto_resume,
                snooze,
            },
        })
    }
}

/// Whether a usage-limit recovery holds `thread`'s snooze: it snoozed the
/// thread until the reset of the limit that stopped `run`.
pub fn owns_snooze(thread: &ThreadShell, run: &RunId, reset_at: Option<&str>) -> bool {
    let Some(recovery) = &thread.limit_recovery else {
        return false;
    };
    recovery.snooze == Some(true)
        && &recovery.run_id == run
        && Some(recovery.reset_at.as_str()) == reset_at
        && parse(thread.snoozed_until.as_deref())
            .zip(parse(reset_at))
            .is_some_and(|(until, reset)| until == reset)
}

fn parse(at: Option<&str>) -> Option<Timestamp> {
    at?.parse().ok()
}

/// Whether a snooze until `until` never ends by itself: that wake time lies past what a
/// `Timestamp` holds, so it does not parse.
pub(crate) fn is_without_end(until: &str) -> bool {
    until.starts_with("9999-")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const STOPPED: &str = "2026-12-02T03:00:00Z";
    const RESET: &str = "2026-12-02T05:00:00Z";

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn limited(extra: serde_json::Value) -> ThreadShell {
        let mut value = json!({
            "id": "t",
            "projectId": "p",
            "title": "T",
            "modelSelection": {"instanceId": "claude", "model": "m"},
            "runtimeMode": "full-access",
            "interactionMode": "default",
            "lineage": {"parentThreadId": null, "relationshipToParent": null, "rootThreadId": "t"},
            "status": "failed",
            "pendingRuntimeRequest": null,
            "latestVisibleMessage": null,
            "createdAt": "2026-12-02T01:00:00Z",
            "updatedAt": STOPPED,
            "archivedAt": null,
            "deletedAt": null,
            "latestRunId": "run",
            "latestRunCompletedAt": STOPPED,
            "lastErrorClass": "usage_limit",
            "usageLimitResetAt": RESET,
        });
        for (key, field) in extra.as_object().unwrap() {
            value[key] = field.clone();
        }
        serde_json::from_value(value).unwrap()
    }

    fn recovery_of(extra: serde_json::Value) -> Recovery {
        recovery(&limited(extra)).unwrap()
    }

    fn sent(command: Option<Command>) -> (Option<bool>, Option<bool>) {
        match command {
            Some(Command::ThreadMetadataUpdate { limit_recovery, .. }) => {
                assert_eq!(limit_recovery.run_id, RunId("run".into()));
                assert_eq!(limit_recovery.reset_at, RESET);
                (limit_recovery.auto_resume, limit_recovery.snooze)
            }
            other => panic!("expected a metadata update, got {other:?}"),
        }
    }

    #[test]
    fn only_a_usage_limit_shows_the_notice() {
        assert!(recovery(&limited(json!({"lastErrorClass": "provider_error"}))).is_none());
        assert!(recovery(&limited(json!({"status": "idle"}))).is_none());
        assert!(recovery(&limited(json!({}))).is_some());
    }

    #[test]
    fn nothing_is_scheduled_without_a_reset_to_come_or_while_the_server_refuses() {
        assert!(recovery_of(json!({})).can_schedule);
        assert!(!recovery_of(json!({"usageLimitResetAt": null})).can_schedule);
        // A reset at or before the stop is not one to wait for.
        assert!(!recovery_of(json!({"usageLimitResetAt": STOPPED})).can_schedule);
        assert!(!recovery_of(json!({"settledOverride": "settled"})).can_schedule);
        assert!(
            !recovery_of(json!({"pendingRuntimeRequest": {
                "id": "r", "kind": "user_input", "createdAt": STOPPED
            }}))
            .can_schedule
        );
    }

    #[test]
    fn the_resume_button_turns_resuming_on_and_off() {
        let before = at("2026-12-02T04:00:00Z");
        let idle = recovery_of(json!({}));
        assert_eq!(idle.resume_action(before), ResumeAction::ResumeAtReset);
        assert_eq!(sent(idle.toggle_resume()), (Some(true), None));

        let on = recovery_of(json!({"limitRecovery": {
            "runId": "run", "resetAt": RESET, "autoResume": true
        }}));
        assert!(on.resumes);
        assert_eq!(on.resume_action(before), ResumeAction::CancelAutoResume);
        assert_eq!(sent(on.toggle_resume()), (Some(false), None));

        // A choice made for an earlier limit does not stand for this one.
        let stale = recovery_of(json!({"limitRecovery": {
            "runId": "older", "resetAt": RESET, "autoResume": true
        }}));
        assert!(!stale.resumes);
        assert_eq!(stale.resume_action(before), ResumeAction::ResumeAtReset);

        // Once the limit reset, the button resumes the run at once.
        assert_eq!(
            idle.resume_action(at("2026-12-02T06:00:00Z")),
            ResumeAction::ResumeNow
        );
    }

    #[test]
    fn the_snooze_button_wakes_only_a_snooze_it_set_and_not_after_the_reset() {
        let before = at("2026-12-02T04:00:00Z");
        let after = at("2026-12-02T06:00:00Z");
        let idle = recovery_of(json!({}));
        assert_eq!(idle.snooze_action(before), SnoozeAction::SnoozeUntilReset);
        assert_eq!(sent(idle.toggle_snooze(before)), (None, Some(true)));
        assert!(idle.toggle_snooze(after).is_none());
        assert!(idle.snooze_disabled(after));

        let snoozed = recovery_of(json!({
            "snoozedUntil": RESET,
            "limitRecovery": {"runId": "run", "resetAt": RESET, "autoResume": false, "snooze": true}
        }));
        assert_eq!(snoozed.snooze_action(before), SnoozeAction::WakeNow);
        assert_eq!(sent(snoozed.toggle_snooze(before)), (None, Some(false)));
        // The server leaves the snooze in place once the reset woke the thread.
        assert_eq!(snoozed.snooze_action(after), SnoozeAction::SnoozeUntilReset);

        // A snooze the user set by hand is not the notice's to wake.
        let by_hand = recovery_of(json!({
            "snoozedUntil": "2026-12-02T09:00:00Z",
            "limitRecovery": {"runId": "run", "resetAt": RESET, "autoResume": false, "snooze": true}
        }));
        assert_eq!(
            by_hand.snooze_action(before),
            SnoozeAction::SnoozeUntilReset
        );
    }

    #[test]
    fn the_notice_says_when_the_run_resumes_or_the_limit_resets() {
        let format = |at: &str| Some(at.to_owned());
        let before = at("2026-12-02T04:00:00Z");
        let after = at("2026-12-02T06:00:00Z");
        let idle = recovery_of(json!({}));
        assert_eq!(
            idle.description(before, format),
            Description::Resets(RESET.into())
        );
        assert_eq!(
            idle.description(after, format),
            Description::Reset(RESET.into())
        );
        assert_eq!(
            recovery_of(json!({"usageLimitResetAt": null})).description(before, format),
            Description::Unknown
        );

        // Resuming after a snooze that ends later waits for the snooze.
        let later = "2026-12-02T07:00:00Z";
        let resumes = recovery_of(json!({
            "snoozedUntil": later,
            "limitRecovery": {"runId": "run", "resetAt": RESET, "autoResume": true}
        }));
        assert_eq!(
            resumes.description(before, format),
            Description::Resumes(later.into())
        );
        assert_eq!(resumes.next_change(before), Some(at(RESET)));
        assert_eq!(resumes.next_change(after), Some(at(later)));
        // A snooze without end holds the run past the reset, so no time is given for it.
        let held = recovery_of(json!({
            "snoozedUntil": "9999-12-31T23:59:59.000Z",
            "limitRecovery": {"runId": "run", "resetAt": RESET, "autoResume": true}
        }));
        assert_eq!(
            held.description(before, format),
            Description::Resets(RESET.into())
        );
        assert_eq!(
            held.description(after, format),
            Description::Reset(RESET.into())
        );
        assert_eq!(held.resume_action(before), ResumeAction::CancelAutoResume);
        // Past the resume, it says when the limit reset.
        assert_eq!(
            resumes.description(at("2026-12-02T08:00:00Z"), format),
            Description::Reset(RESET.into())
        );
    }
}
