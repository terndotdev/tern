//! Where each thread of a project stands, from the shell the server sends:
//! whether it runs, waits on the user, on CI, on a review or to merge,
//! stopped, or is done. The board shows it on the issue or the pull request
//! a thread works on; the sidebar lists the threads themselves.

use std::cmp::Ordering;

use jiff::Timestamp;
use tern_core::is_settled;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::pull_request::{ChecksState, PullRequestState, ThreadPullRequestLink};
use tern_protocol::shell::{ShellThreadStatus, ThreadShell};

/// Where a thread stands. The board orders the issues threads work on in
/// this order: those that need the user first, then those at work, then
/// those done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkState {
    /// An approval or a question waits on the user.
    NeedsInput,
    /// The run failed, or the checks of its open pull request did.
    Failed,
    /// The run stopped on a usage limit.
    UsageLimit,
    /// No run goes, and its open pull request passed its checks without
    /// auto-merge enabled or has no checks.
    WaitingForReview,
    /// A run is under way or about to start.
    Working,
    /// No run goes, and the checks of its open pull request are not done.
    WaitingOnCi,
    /// No run goes, and its open pull request passed its checks with auto-merge enabled.
    WaitingToMerge,
    /// The thread ran, and nothing is left open: no run, no open pull
    /// request.
    Done,
}

impl WorkState {
    /// Where `thread` stands, given `pull_request`, the pull request it is
    /// about (the app picks it as the Pull Request tab does). `None` for a
    /// thread that never ran.
    pub fn of(thread: &ThreadShell, pull_request: Option<&ThreadPullRequestLink>) -> Option<Self> {
        if thread.pending_runtime_request.is_some() {
            return Some(Self::NeedsInput);
        }
        if thread.status.is_live() {
            return Some(Self::Working);
        }
        if thread.status == ShellThreadStatus::Failed {
            return Some(
                if thread.last_error_class.as_deref() == Some("usage_limit") {
                    Self::UsageLimit
                } else {
                    Self::Failed
                },
            );
        }
        if let Some(link) = pull_request {
            match &link.snapshot {
                // The server has not read it yet, so its checks have likely
                // just started.
                None => return Some(Self::WaitingOnCi),
                Some(snapshot) if snapshot.state == PullRequestState::Open => {
                    return Some(match snapshot.checks_state {
                        Some(ChecksState::Pending) => Self::WaitingOnCi,
                        Some(ChecksState::Failing) => Self::Failed,
                        Some(ChecksState::Passing) if snapshot.auto_merge_enabled == Some(true) => {
                            Self::WaitingToMerge
                        }
                        _ => Self::WaitingForReview,
                    });
                }
                Some(_) => {}
            }
        }
        let ran = thread.latest_run_id.is_some()
            || thread.latest_run_requested_at.is_some()
            || thread.latest_run_completed_at.is_some();
        ran.then_some(Self::Done)
    }
}

/// A pull request as the board shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestMark {
    pub number: u64,
    pub url: String,
    /// `Open` until the server first reads it.
    pub state: PullRequestState,
    /// Its checks summed up, `None` when the server has not said.
    pub checks: Option<ChecksState>,
}

impl PullRequestMark {
    pub(crate) fn of(link: &ThreadPullRequestLink) -> Self {
        Self {
            number: link.number,
            url: link.url.clone(),
            state: link
                .snapshot
                .as_ref()
                .map_or(PullRequestState::Open, |snapshot| snapshot.state),
            checks: link
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.checks_state),
        }
    }
}

/// A thread of the project that may work on an issue or a pull request on
/// the board, with where it stands.
pub(crate) struct Candidate<'a> {
    pub(crate) thread: &'a ThreadShell,
    pub(crate) state: WorkState,
    /// The pull request it is about, as `pull_request` picked it.
    pub(crate) link: Option<&'a ThreadPullRequestLink>,
    pub(crate) updated: Option<Timestamp>,
}

impl Candidate<'_> {
    /// Which of two threads on the same item the board names: the one whose
    /// state comes first, then the one changed last.
    pub(crate) fn order(&self, other: &Self) -> Ordering {
        self.state
            .cmp(&other.state)
            .then_with(|| other.updated.cmp(&self.updated))
            .then_with(|| self.thread.id.0.cmp(&other.thread.id.0))
    }
}

/// The threads of `project` that may work on an issue or a pull request: a
/// thread settled, archived, deleted, kept out of the sidebar (a subagent's,
/// a side chat) or that never ran is left out. `pull_request` picks a
/// thread's pull request from its links, as the Pull Request tab does.
pub(crate) fn candidates<'a>(
    threads: &'a [ThreadShell],
    project: &ProjectId,
    pull_request: impl Fn(&[ThreadPullRequestLink]) -> Option<&ThreadPullRequestLink>,
) -> Vec<Candidate<'a>> {
    threads
        .iter()
        .filter(|thread| {
            &thread.project_id == project
                && thread.lineage.is_listed()
                && thread.archived_at.is_none()
                && thread.deleted_at.is_none()
                && !is_settled(thread)
        })
        .filter_map(|thread| {
            let link = pull_request(&thread.pull_requests);
            Some(Candidate {
                thread,
                state: WorkState::of(thread, link)?,
                link,
                updated: thread.updated_at.parse().ok(),
            })
        })
        .collect()
}

/// A thread on the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkRow {
    pub id: ThreadId,
    pub title: String,
    pub state: WorkState,
    pub pull_request: Option<PullRequestMark>,
}

/// The threads of `project` the board lists, in its order: by state, then
/// the one changed last first. A thread settled, archived, deleted, kept
/// out of the sidebar (a subagent's, a side chat) or that never ran is left
/// out. `pull_request` picks a thread's pull request from its links.
pub fn rows(
    threads: &[ThreadShell],
    project: &ProjectId,
    pull_request: impl Fn(&[ThreadPullRequestLink]) -> Option<&ThreadPullRequestLink>,
) -> Vec<WorkRow> {
    let mut rows: Vec<(WorkRow, Option<Timestamp>)> = threads
        .iter()
        .filter(|thread| {
            &thread.project_id == project
                && thread.lineage.is_listed()
                && thread.archived_at.is_none()
                && thread.deleted_at.is_none()
                && !is_settled(thread)
        })
        .filter_map(|thread| {
            let link = pull_request(&thread.pull_requests);
            let state = WorkState::of(thread, link)?;
            let row = WorkRow {
                id: thread.id.clone(),
                title: thread.title.clone(),
                state,
                pull_request: link.map(PullRequestMark::of),
            };
            Some((row, thread.updated_at.parse().ok()))
        })
        .collect();
    rows.sort_by(|(a, a_at), (b, b_at)| {
        a.state
            .cmp(&b.state)
            .then_with(|| b_at.cmp(a_at))
            .then_with(|| a.id.0.cmp(&b.id.0))
    });
    rows.into_iter().map(|(row, _)| row).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::testing::{auto_merge_pull_request, pull_request, thread};

    /// The first link, as a stand-in for the app's pick.
    fn first(links: &[ThreadPullRequestLink]) -> Option<&ThreadPullRequestLink> {
        links.first()
    }

    fn state(extra: Value) -> Option<WorkState> {
        let thread = thread("t", "tern", "A thread", extra);
        WorkState::of(&thread, first(&thread.pull_requests))
    }

    const RAN: &str = "2026-12-01T00:00:00.000Z";

    #[test]
    fn a_wait_on_the_user_outranks_a_run() {
        let request = json!({"id": "r", "kind": "command", "createdAt": RAN});
        assert_eq!(
            state(json!({"status": "running", "pendingRuntimeRequest": request})),
            Some(WorkState::NeedsInput)
        );
        let question = json!({"id": "r", "kind": "user_input", "createdAt": RAN});
        assert_eq!(
            state(json!({"status": "waiting", "pendingRuntimeRequest": question})),
            Some(WorkState::NeedsInput)
        );
    }

    #[test]
    fn a_live_run_is_working_whatever_its_pull_request_says() {
        for status in ["queued", "preparing", "starting", "running", "waiting"] {
            assert_eq!(
                state(json!({
                    "status": status,
                    "pullRequests": [auto_merge_pull_request(7)],
                })),
                Some(WorkState::Working),
                "{status}"
            );
        }
    }

    #[test]
    fn a_failed_run_tells_a_usage_limit_from_other_failures() {
        assert_eq!(
            state(json!({"status": "failed", "lastErrorClass": "usage_limit"})),
            Some(WorkState::UsageLimit)
        );
        assert_eq!(
            state(json!({"status": "failed", "lastErrorClass": "provider_error"})),
            Some(WorkState::Failed)
        );
        assert_eq!(state(json!({"status": "failed"})), Some(WorkState::Failed));
    }

    #[test]
    fn an_open_pull_request_waits_on_its_checks_then_on_a_review() {
        let with = |checks: Option<&str>| {
            state(json!({
                "status": "completed",
                "latestRunCompletedAt": RAN,
                "pullRequests": [pull_request(7, "open", checks)],
            }))
        };
        assert_eq!(with(Some("pending")), Some(WorkState::WaitingOnCi));
        assert_eq!(with(Some("passing")), Some(WorkState::WaitingForReview));
        assert_eq!(with(Some("failing")), Some(WorkState::Failed));
        // A repository without checks has nothing to wait on.
        assert_eq!(with(None), Some(WorkState::WaitingForReview));
        // One the server has not read yet has its checks just started.
        let mut unread = pull_request(7, "open", None);
        unread["snapshot"] = Value::Null;
        assert_eq!(
            state(json!({"status": "idle", "pullRequests": [unread]})),
            Some(WorkState::WaitingOnCi)
        );
    }

    #[test]
    fn an_open_pull_request_waits_to_merge_only_after_passing_with_auto_merge() {
        let with = |checks: Option<&str>, auto_merge_enabled: bool| {
            let mut pr = pull_request(7, "open", checks);
            pr["snapshot"]["autoMergeEnabled"] = json!(auto_merge_enabled);
            state(json!({
                "status": "completed",
                "latestRunCompletedAt": RAN,
                "pullRequests": [pr],
            }))
        };
        assert_eq!(with(Some("passing"), true), Some(WorkState::WaitingToMerge));
        assert_eq!(
            with(Some("passing"), false),
            Some(WorkState::WaitingForReview)
        );
        assert_eq!(with(Some("pending"), true), Some(WorkState::WaitingOnCi));
        assert_eq!(with(Some("failing"), true), Some(WorkState::Failed));
        assert_eq!(with(None, true), Some(WorkState::WaitingForReview));
    }

    #[test]
    fn a_thread_that_ran_with_nothing_open_is_done() {
        for status in ["completed", "interrupted", "cancelled", "idle"] {
            assert_eq!(
                state(json!({"status": status, "latestRunCompletedAt": RAN})),
                Some(WorkState::Done),
                "{status}"
            );
        }
        for pr in ["merged", "closed"] {
            assert_eq!(
                state(json!({
                    "status": "completed",
                    "latestRunCompletedAt": RAN,
                    "pullRequests": [pull_request(7, pr, Some("pending"))],
                })),
                Some(WorkState::Done),
                "{pr}"
            );
        }
        // A thread that never ran has nothing to show.
        assert_eq!(state(json!({"status": "idle"})), None);
    }

    #[test]
    fn only_the_projects_listed_threads_that_ran_and_are_not_put_away_can_work_on_an_item() {
        let ran = |id: &str, project: &str, extra: Value| {
            let mut base = json!({"status": "completed", "latestRunCompletedAt": RAN});
            if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
                base.extend(extra);
            }
            thread(id, project, id, base)
        };
        let threads = vec![
            ran("kept", "tern", json!({})),
            ran("elsewhere", "prism", json!({})),
            ran("settled", "tern", json!({"settledOverride": "settled"})),
            ran("archived", "tern", json!({"archivedAt": RAN})),
            ran("deleted", "tern", json!({"deletedAt": RAN})),
            ran(
                "subagent",
                "tern",
                json!({"lineage": {"relationshipToParent": "subagent"}}),
            ),
            thread("never-ran", "tern", "never-ran", json!({"status": "idle"})),
        ];
        let kept: Vec<&str> = candidates(&threads, &ProjectId("tern".into()), first)
            .iter()
            .map(|candidate| candidate.thread.id.0.as_str())
            .collect();
        assert_eq!(kept, ["kept"]);
    }

    #[test]
    fn the_board_lists_the_projects_open_threads_by_state_then_newest() {
        let at = |minute: u32| format!("2026-12-01T00:{minute:02}:00.000Z");
        let done = |id: &str, project: &str, minute: u32, extra: Value| {
            let mut base = json!({
                "status": "completed",
                "latestRunCompletedAt": RAN,
                "updatedAt": at(minute),
            });
            if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
                base.extend(extra);
            }
            thread(id, project, id, base)
        };
        let threads = vec![
            done("old-done", "tern", 1, json!({})),
            done("new-done", "tern", 5, json!({})),
            done("working", "tern", 2, json!({"status": "running"})),
            done("asks", "tern", 0, json!({"status": "failed"})),
            done("elsewhere", "prism", 9, json!({"status": "running"})),
            done("settled", "tern", 9, json!({"settledOverride": "settled"})),
            done("archived", "tern", 9, json!({"archivedAt": at(9)})),
            done(
                "subagent",
                "tern",
                9,
                json!({"lineage": {"relationshipToParent": "subagent"}}),
            ),
            done(
                "review",
                "tern",
                3,
                json!({"pullRequests": [pull_request(201, "open", Some("passing"))]}),
            ),
            done(
                "ci",
                "tern",
                4,
                json!({"pullRequests": [pull_request(202, "open", Some("pending"))]}),
            ),
            done(
                "merge",
                "tern",
                8,
                json!({"pullRequests": [auto_merge_pull_request(203)]}),
            ),
        ];
        let rows = rows(&threads, &ProjectId("tern".into()), first);
        let ids: Vec<&str> = rows.iter().map(|row| row.id.0.as_str()).collect();
        assert_eq!(
            ids,
            [
                "asks", "review", "working", "ci", "merge", "new-done", "old-done"
            ]
        );
        assert_eq!(
            rows[1].pull_request,
            Some(PullRequestMark {
                number: 201,
                url: "https://github.com/example/tern/pull/201".into(),
                state: PullRequestState::Open,
                checks: Some(ChecksState::Passing),
            })
        );
        assert_eq!(rows[2].pull_request, None);
    }
}
