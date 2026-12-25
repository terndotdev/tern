//! What a thread row says about its thread at the time's place: a status
//! such as working, or how long ago it was active.
//!
//! Ported from `resolveThreadStatus` in
//! `upstream/apps/web/src/components/Sidebar.logic.ts`, the status chip in
//! `upstream/apps/web/src/components/sidebar/SidebarThreadRow.tsx`, and the
//! durations in `upstream/packages/client-runtime/src/state/models.ts` and
//! `upstream/apps/web/src/timestampFormat.ts`.

use jiff::Timestamp;
use tern_protocol::shell::{ShellThreadStatus, ThreadShell};

use tern_core::{has_unseen_completion, is_usage_limited, waits_on_background_work};

/// A thread's status, where a row shows one in place of its time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// A request for permission waits on the user.
    Approval,
    /// A question waits on the user's answer.
    Input,
    /// A run is about to start.
    SettingUp,
    /// A run is under way, since this time when it is known.
    Working(Option<Timestamp>),
    /// The run, or the thread between runs, waits on something other than the
    /// user, such as the checks of a pull request it watches.
    Waiting,
    /// A usage limit stopped the latest run.
    Limited,
    Failed,
    /// A run finished since the user last saw the thread.
    Done,
}

impl Status {
    /// The status `thread` shows, or `None` when its row shows the time.
    pub fn of(thread: &ThreadShell) -> Option<Self> {
        if let Some(request) = &thread.pending_runtime_request {
            return Some(if request.kind == "user_input" {
                Self::Input
            } else {
                Self::Approval
            });
        }
        Some(match thread.status {
            ShellThreadStatus::Preparing
            | ShellThreadStatus::Queued
            | ShellThreadStatus::Starting => Self::SettingUp,
            ShellThreadStatus::Running => Self::Working(working_since(thread)),
            ShellThreadStatus::Waiting => Self::Waiting,
            ShellThreadStatus::Failed if is_usage_limited(thread) => Self::Limited,
            ShellThreadStatus::Failed => Self::Failed,
            // The run ended, but the thread goes on once what it left does.
            _ if waits_on_background_work(thread) => Self::Waiting,
            _ if has_unseen_completion(thread) => Self::Done,
            _ => return None,
        })
    }
}

/// Whether `thread` is at work with nothing to ask the user, which puts it
/// on the working shelf. One that waits on work it left in the background
/// stays there.
///
/// Ported from `isThreadWorking` in
/// `upstream/packages/client-runtime/src/state/threadInbox.ts`.
pub fn is_working(thread: &ThreadShell) -> bool {
    thread.pending_runtime_request.is_none()
        && (thread.status.is_live() || waits_on_background_work(thread))
}

/// When the work under way began: the activity's start when the server
/// gives one, else the latest run's while it has not ended.
pub fn working_since(thread: &ThreadShell) -> Option<Timestamp> {
    if let Some(at) = parse(thread.activity_run_started_at.as_deref()) {
        return Some(at);
    }
    if thread.latest_run_completed_at.is_some() {
        return None;
    }
    parse(thread.latest_run_started_at.as_deref())
        .or_else(|| parse(thread.latest_run_requested_at.as_deref()))
}

/// When `thread` was last active: the latest of the user's message and its
/// latest run's request, start and end, else its last update.
///
/// Ported from `resolveThreadActivityTimestamp` in
/// `upstream/packages/client-runtime/src/state/threadSort.ts`.
pub fn active_at(thread: &ThreadShell) -> Option<Timestamp> {
    [
        &thread.latest_user_message_at,
        &thread.latest_run_requested_at,
        &thread.latest_run_started_at,
        &thread.latest_run_completed_at,
    ]
    .into_iter()
    .filter_map(|at| parse(at.as_deref()))
    .max()
    .or_else(|| parse(Some(&thread.updated_at)))
}

fn parse(at: Option<&str>) -> Option<Timestamp> {
    at?.parse().ok()
}
