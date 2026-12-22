//! Retrying a turn a server restart or shutdown cancelled: the notice that
//! says so offers to continue it, the way the server continues such a run on
//! its own when the project lets it.
//!
//! The checks are upstream's for that continuation: `continueRestartedRun`
//! and `restartContinuationBlocked` in
//! `upstream/apps/server/src/orchestration-v2/RestartContinuation.ts`, and
//! what `Orchestrator.dispatchMessage` checks of a message that continues a
//! run. The server checks them again when the retry arrives.

use jiff::Timestamp;
use tern_protocol::ids::{RunId, TurnItemId};
use tern_protocol::thread::{
    ResponseCapabilityKind, Run, RunStatus, RuntimeRequestKind, RuntimeRequestStatus,
    ThreadProjection, TurnItemContent,
};

use super::Thread;
use super::queue::stop_requested;
use crate::limit_recovery::is_without_end;
use crate::timeline;

/// The notice to offer a retry on, and the run the retry continues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartRetry<'a> {
    pub notice: &'a TurnItemId,
    pub run: &'a RunId,
}

impl Thread {
    /// The latest notice that a server restart or shutdown cancelled a turn,
    /// while the thread is idle and that turn may still be continued: no run
    /// started since, the user did not stop it, nothing waits on the user,
    /// and the thread is not archived, settled or snoozed as of `now`.
    pub fn restart_retry(&self, now: Timestamp) -> Option<RestartRetry<'_>> {
        let projection = self.projection.as_ref()?;
        let (notice, run) = projection.visible_turn_items.iter().rev().find_map(|row| {
            let item = &row.item;
            match &item.content {
                TurnItemContent::SystemNotice { message, .. }
                    if timeline::cancelled_by_restart(message) =>
                {
                    Some((&item.id, item.run_id.as_ref()?))
                }
                _ => None,
            }
        })?;
        let source = projection
            .runs
            .iter()
            .find(|candidate| &candidate.id == run)?;
        // `isRestartContinuationSource`, for a run the restart cancelled.
        if source.status != RunStatus::Cancelled || self.is_working() {
            return None;
        }
        // A run that started since supersedes it.
        if projection.runs.iter().any(|other| {
            other.id != source.id
                && other.status != RunStatus::Queued
                && !cancelled_before_start(other)
                && ran_after(other, source)
        }) {
            return None;
        }
        if blocked(projection, source, now)
            || projection.thread.provider_instance_id != source.provider_instance_id
            || stop_requested(projection, source)
        {
            return None;
        }
        Some(RestartRetry { notice, run })
    }
}

/// `restartContinuationBlocked`, for a run the restart cancelled.
fn blocked(projection: &ThreadProjection, source: &Run, now: Timestamp) -> bool {
    let thread = &projection.thread;
    let snoozed = thread.snoozed_until.as_deref().is_some_and(|until| {
        is_without_end(until) || until.parse::<Timestamp>().is_ok_and(|until| until > now)
    });
    if thread.archived_at.is_some()
        || thread.deleted_at.is_some()
        || thread.settled_override.as_deref() == Some("settled")
        || snoozed
    {
        return true;
    }
    // `latestProviderTurnForAttempt`.
    let turn = source.active_attempt_id.as_ref().and_then(|attempt| {
        projection
            .provider_turns
            .iter()
            .filter(|turn| turn.run_attempt_id.as_ref() == Some(attempt))
            .max_by_key(|turn| turn.ordinal)
    });
    // The turn ended before the restart, so there is nothing to continue.
    if turn
        .is_some_and(|turn| matches!(turn.status.as_str(), "completed" | "failed" | "interrupted"))
    {
        return true;
    }
    projection.runtime_requests.iter().any(|request| {
        let capability = request.response_capability.kind;
        !matches!(
            request.kind,
            RuntimeRequestKind::DynamicToolCall | RuntimeRequestKind::AuthRefresh
        ) && capability != ResponseCapabilityKind::Message
            && (request.status == RuntimeRequestStatus::Pending
                || (matches!(
                    request.status,
                    RuntimeRequestStatus::Expired | RuntimeRequestStatus::Cancelled
                ) && capability == ResponseCapabilityKind::NotResumable
                    && turn
                        .is_some_and(|turn| request.provider_turn_id.as_ref() == Some(&turn.id))))
    })
}

/// `cancelledBeforeStart`: a run cancelled before it started supersedes
/// nothing. A continuation counts as started.
fn cancelled_before_start(run: &Run) -> bool {
    run.status == RunStatus::Cancelled
        && run.started_at.is_none()
        && run.restart_continuation_of_run_id.is_none()
}

/// `runRanAfter`: whether `run` ended after `other`, an unfinished run last,
/// then by ordinal.
fn ran_after(run: &Run, other: &Run) -> bool {
    let end = |candidate: &Run| {
        candidate
            .completed_at
            .as_deref()
            .and_then(|at| at.parse::<Timestamp>().ok())
            .map_or(i64::MAX, |at| at.as_millisecond())
    };
    match end(run).cmp(&end(other)) {
        std::cmp::Ordering::Equal => run.ordinal > other.ordinal,
        order => order.is_gt(),
    }
}
