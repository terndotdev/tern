//! The counts over the wide work board: how many of the project's threads
//! run, wait on the user, wait on a pull request, or are done, and of its
//! open issues, how many are the viewer's, someone else's or nobody's, and
//! how far each milestone is. They come from the thread list the server
//! sends and the last read of the issues, so no agent is asked.

use tern_protocol::work_board::WorkBoardIssues;

use crate::issues::GroupKey;
use crate::work::{WorkRow, WorkState};

/// How the project's threads stand, by kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Threads {
    /// A run is under way or about to start.
    pub running: usize,
    /// Waits on the user: an input, a failure, a usage limit.
    pub needs_you: usize,
    /// No run goes, and its pull request is open: on CI, in review, or to
    /// merge.
    pub pull_requests: usize,
    pub done: usize,
}

impl Threads {
    pub fn of(rows: &[WorkRow]) -> Self {
        let mut threads = Self::default();
        for row in rows {
            let count = match row.state {
                WorkState::Working => &mut threads.running,
                WorkState::NeedsInput | WorkState::Failed | WorkState::UsageLimit => {
                    &mut threads.needs_you
                }
                WorkState::WaitingForReview
                | WorkState::WaitingOnCi
                | WorkState::WaitingToMerge => &mut threads.pull_requests,
                WorkState::Done => &mut threads.done,
            };
            *count += 1;
        }
        threads
    }
}

/// Who the open issues are assigned to. An issue assigned to the viewer
/// and to others counts as the viewer's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Assignees {
    /// Assigned to the account the server reads GitHub as. None when the
    /// server did not say which account that is.
    pub mine: Option<usize>,
    /// Assigned, and not to the viewer.
    pub others: usize,
    pub unassigned: usize,
}

/// How far a milestone is: its closed issues of all its issues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub title: String,
    pub closed: u64,
    pub total: u64,
}

impl Progress {
    /// The share closed, in whole percent, rounded down so a milestone
    /// shows 100% only once every issue is closed.
    pub fn percent(&self) -> u8 {
        if self.total == 0 {
            return 0;
        }
        (self.closed.min(self.total) * 100 / self.total) as u8
    }
}

/// What the last read of the issues counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Issues {
    /// The open issues read, before any filter.
    pub open: usize,
    pub assignees: Assignees,
    /// The milestones of the open issues, in the board's order, each with
    /// its closed share. One the server sent no counts for is left out.
    pub milestones: Vec<Progress>,
}

impl Issues {
    pub fn of(listing: &WorkBoardIssues) -> Self {
        let viewer = listing.viewer.as_deref();
        let mut assignees = Assignees {
            mine: viewer.map(|_| 0),
            ..Assignees::default()
        };
        let mut milestones: Vec<(GroupKey, Progress)> = Vec::new();
        for issue in &listing.issues {
            let mine = viewer.is_some_and(|viewer| {
                issue
                    .assignees
                    .iter()
                    .any(|login| login.eq_ignore_ascii_case(viewer))
            });
            match (&mut assignees.mine, mine) {
                (Some(count), true) => *count += 1,
                _ if issue.assignees.is_empty() => assignees.unassigned += 1,
                _ => assignees.others += 1,
            }
            let Some(milestone) = &issue.milestone else {
                continue;
            };
            let Some(closed) = milestone.closed_issues else {
                continue;
            };
            let key = GroupKey::of(issue);
            if milestones.iter().any(|(other, _)| *other == key) {
                continue;
            }
            // GitHub's count of open issues, else those read, which is
            // short only past the read's cap.
            let open = milestone.open_issues.unwrap_or_else(|| {
                listing
                    .issues
                    .iter()
                    .filter(|other| {
                        other.milestone.as_ref().map(|m| m.number) == Some(milestone.number)
                    })
                    .count() as u64
            });
            milestones.push((
                key,
                Progress {
                    title: milestone.title.clone(),
                    closed,
                    total: open + closed,
                },
            ));
        }
        milestones.sort_by(|(a, _), (b, _)| a.cmp(b));
        Self {
            open: listing.issues.len(),
            assignees,
            milestones: milestones
                .into_iter()
                .map(|(_, progress)| progress)
                .collect(),
        }
    }
}

/// The counts the wide board shows over its lists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub threads: Threads,
    /// `None` until a read of the issues landed, or for a project with no
    /// Issues section.
    pub issues: Option<Issues>,
}

impl Summary {
    pub fn of(rows: &[WorkRow], listing: Option<&WorkBoardIssues>) -> Self {
        Self {
            threads: Threads::of(rows),
            issues: listing.map(Issues::of),
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use serde_json::json;
    use tern_protocol::ids::ProjectId;

    use super::*;
    use crate::testing;
    use crate::work;

    #[test]
    fn threads_count_by_what_they_wait_on() {
        let threads = testing::threads(Timestamp::now());
        let rows = work::rows(&threads, &ProjectId(testing::PROJECT.into()), <[_]>::first);
        let counts = Threads::of(&rows);
        let by = |states: &[WorkState]| {
            rows.iter()
                .filter(|row| states.contains(&row.state))
                .count()
        };
        assert_eq!(counts.running, by(&[WorkState::Working]));
        assert_eq!(
            counts.needs_you,
            by(&[
                WorkState::NeedsInput,
                WorkState::Failed,
                WorkState::UsageLimit
            ])
        );
        assert_eq!(
            counts.pull_requests,
            by(&[
                WorkState::WaitingForReview,
                WorkState::WaitingOnCi,
                WorkState::WaitingToMerge
            ])
        );
        assert_eq!(counts.done, by(&[WorkState::Done]));
        assert_eq!(
            counts.running + counts.needs_you + counts.pull_requests + counts.done,
            rows.len()
        );
    }

    #[test]
    fn issues_count_by_assignee_and_milestones_by_their_order() {
        let counts = Issues::of(&testing::issues());
        assert_eq!(counts.open, 6);
        assert_eq!(
            counts.assignees,
            Assignees {
                mine: Some(2),
                others: 1,
                unassigned: 3
            }
        );
        assert_eq!(
            counts.milestones,
            [
                Progress {
                    title: "1.20261212.0".into(),
                    closed: 9,
                    total: 12
                },
                Progress {
                    title: "1.20261219.0".into(),
                    closed: 1,
                    total: 3
                },
            ]
        );
        assert_eq!(counts.milestones[0].percent(), 75);
        assert_eq!(counts.milestones[1].percent(), 33);
    }

    fn listing(viewer: Option<&str>, issues: serde_json::Value) -> WorkBoardIssues {
        serde_json::from_value(json!({
            "repository": "example/tern", "url": "u", "viewer": viewer, "issues": issues,
        }))
        .expect("a listing as the server sends it")
    }

    #[test]
    fn without_a_viewer_no_issue_is_mine() {
        let counts = Issues::of(&listing(
            None,
            json!([
                {"number": 1, "title": "a", "url": "u", "assignees": ["me"]},
                {"number": 2, "title": "b", "url": "u"},
            ]),
        ));
        assert_eq!(
            counts.assignees,
            Assignees {
                mine: None,
                others: 1,
                unassigned: 1
            }
        );
    }

    #[test]
    fn a_milestone_without_counts_is_left_out_and_one_without_open_counts_counts_those_read() {
        let counts = Issues::of(&listing(
            Some("Me"),
            json!([
                {"number": 1, "title": "a", "url": "u", "assignees": ["me", "you"],
                 "milestone": {"number": 1, "title": "old server"}},
                {"number": 2, "title": "b", "url": "u",
                 "milestone": {"number": 2, "title": "partial", "closedIssues": 2}},
                {"number": 3, "title": "c", "url": "u",
                 "milestone": {"number": 2, "title": "partial", "closedIssues": 2}},
            ]),
        ));
        assert_eq!(counts.assignees.mine, Some(1));
        assert_eq!(
            counts.milestones,
            [Progress {
                title: "partial".into(),
                closed: 2,
                total: 4
            }]
        );
    }

    #[test]
    fn a_share_rounds_down_until_every_issue_is_closed() {
        let progress = |closed, total| Progress {
            title: String::new(),
            closed,
            total,
        };
        assert_eq!(progress(199, 200).percent(), 99);
        assert_eq!(progress(200, 200).percent(), 100);
        assert_eq!(progress(0, 0).percent(), 0);
    }

    #[test]
    fn no_read_has_no_issue_counts() {
        assert_eq!(Summary::of(&[], None).issues, None);
    }
}
