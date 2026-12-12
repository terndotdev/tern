//! The open GitHub issues of the project on screen, each with the thread
//! working on it, grouped by milestone in a fixed order. The server reads
//! the issues (`workBoard.issues`); this matches them to threads and orders
//! them. The rules are in `docs/work-board.md`.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use jiff::Timestamp;
use tern_core::is_settled;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::pull_request::{PullRequestState, ThreadPullRequestLink};
use tern_protocol::shell::ThreadShell;
use tern_protocol::work_board::{Issue, IssueLabel, IssuePullRequest, WorkBoardIssues};

use crate::read::{Problem, Reads};
use crate::work::{PullRequestMark, WorkState};

/// Which issues the board lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Filter {
    /// Every open issue.
    #[default]
    All,
    /// Those assigned to the account the server reads GitHub as.
    Mine,
}

/// An issue a thread was started from on the board, which the app keeps so
/// the thread stays matched before it has a pull request.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Started {
    /// `owner/name`, as the server names the repository.
    pub repository: String,
    pub number: u64,
}

/// How a thread was matched to an issue, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Match {
    /// Its pull request closes the issue.
    PullRequest,
    /// It was started from the issue's row.
    Started,
    /// Its title names the issue (`#543`).
    Title,
    /// A part of its branch is the issue's number (`feat/543-board`).
    Branch,
}

/// The thread working on an issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueThread {
    pub id: ThreadId,
    pub title: String,
    pub state: WorkState,
    pub matched: Match,
}

/// An issue as the board shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRow {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// Its labels, in GitHub's order.
    pub labels: Vec<IssueLabel>,
    pub assignees: Vec<String>,
    pub thread: Option<IssueThread>,
    /// The thread's pull request, or else the open pull request on GitHub
    /// that closes the issue.
    pub pull_request: Option<PullRequestMark>,
}

/// A group of issues, by milestone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// The milestone's title, `None` for the issues with none.
    pub milestone: Option<String>,
    pub issues: Vec<IssueRow>,
}

/// The Issues section as the board shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub groups: Vec<Group>,
    /// The open issues the last read found, before the filter.
    pub total: usize,
    pub filter: Filter,
    /// A read is under way.
    pub loading: bool,
    /// The first read is under way and there is no answer to show yet.
    pub first_read: bool,
    /// Why the last read failed, over the issues of the one before.
    pub problem: Option<Problem>,
    /// The repository has more open issues than the server read.
    pub truncated: bool,
}

impl Section {
    /// The section for what `reads` holds, or `None` when it has no
    /// section: a project without GitHub, a server that cannot list
    /// issues, or before the first read starts. The other arguments are
    /// [`groups`]'s.
    pub fn of<K: PartialEq + Clone>(
        reads: &Reads<K>,
        filter: Filter,
        threads: &[ThreadShell],
        project: &ProjectId,
        started: &BTreeMap<ThreadId, Started>,
        pull_request: impl Fn(&[ThreadPullRequestLink]) -> Option<&ThreadPullRequestLink>,
    ) -> Option<Self> {
        let first_read = reads.loading && reads.listing.is_none() && reads.problem.is_none();
        if reads.hidden || (!first_read && reads.listing.is_none() && reads.problem.is_none()) {
            return None;
        }
        let listing = reads.listing.as_ref();
        Some(Self {
            groups: listing.map_or_else(Vec::new, |listing| {
                groups(listing, filter, threads, project, started, pull_request)
            }),
            total: listing.map_or(0, |listing| listing.issues.len()),
            filter,
            loading: reads.loading,
            first_read,
            problem: reads.problem,
            truncated: listing.is_some_and(|listing| listing.truncated),
        })
    }

    /// Whether the board shows for this section alone: it has issues, or
    /// something to say.
    pub fn worth_showing(&self) -> bool {
        self.first_read || self.total > 0 || self.problem.is_some()
    }

    /// The issues the filter keeps.
    pub fn shown(&self) -> usize {
        self.groups.iter().map(|group| group.issues.len()).sum()
    }
}

/// The issues the board lists, by group: milestones with a due date by that
/// date, then the others by title, then the issues with no milestone. In a
/// group, issues a thread works on come first, in the order the board lists
/// threads, then the rest by number. `threads` are the server's threads,
/// `started` the issues threads were started from on the board, and
/// `pull_request` picks a thread's pull request as the board's thread rows
/// do.
pub fn groups(
    listing: &WorkBoardIssues,
    filter: Filter,
    threads: &[ThreadShell],
    project: &ProjectId,
    started: &BTreeMap<ThreadId, Started>,
    pull_request: impl Fn(&[ThreadPullRequestLink]) -> Option<&ThreadPullRequestLink>,
) -> Vec<Group> {
    let candidates: Vec<Candidate<'_>> = threads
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
        .collect();
    let viewer = listing.viewer.as_deref();
    let mut groups: Vec<(GroupKey, Group)> = Vec::new();
    for issue in &listing.issues {
        let mine = viewer.is_some_and(|viewer| {
            issue
                .assignees
                .iter()
                .any(|login| login.eq_ignore_ascii_case(viewer))
        });
        if filter == Filter::Mine && !mine {
            continue;
        }
        let row = row(issue, &listing.repository, &candidates, started);
        let key = GroupKey::of(issue);
        match groups.iter_mut().find(|(other, _)| *other == key) {
            Some((_, group)) => group.issues.push(row),
            None => groups.push((
                key,
                Group {
                    milestone: issue.milestone.as_ref().map(|m| m.title.clone()),
                    issues: vec![row],
                },
            )),
        }
    }
    groups.sort_by(|(a, _), (b, _)| a.cmp(b));
    groups
        .into_iter()
        .map(|(_, mut group)| {
            group.issues.sort_by(order);
            group
        })
        .collect()
}

/// The issue with the thread working on it and its pull request.
fn row(
    issue: &Issue,
    repository: &str,
    candidates: &[Candidate<'_>],
    started: &BTreeMap<ThreadId, Started>,
) -> IssueRow {
    let best = candidates
        .iter()
        .filter_map(|candidate| {
            matched(issue, repository, candidate.thread, started).map(|how| (candidate, how))
        })
        .min_by(|(a, a_how), (b, b_how)| {
            a_how
                .cmp(b_how)
                .then_with(|| a.state.cmp(&b.state))
                .then_with(|| b.updated.cmp(&a.updated))
                .then_with(|| a.thread.id.0.cmp(&b.thread.id.0))
        });
    let pull_request = best
        .and_then(|(candidate, _)| candidate.link.map(PullRequestMark::of))
        .or_else(|| open_pull_request(&issue.pull_requests));
    IssueRow {
        number: issue.number,
        title: issue.title.clone(),
        url: issue.url.clone(),
        labels: issue.labels.clone(),
        assignees: issue.assignees.clone(),
        thread: best.map(|(candidate, how)| IssueThread {
            id: candidate.thread.id.clone(),
            title: candidate.thread.title.clone(),
            state: candidate.state,
            matched: how,
        }),
        pull_request,
    }
}

/// What a new thread's composer holds once the user starts it from an
/// issue: `prompt`, the request to resolve the issue, under the unsent
/// `draft` it already held, so starting from an issue never loses what the
/// user typed. A draft that already holds the prompt, from an earlier click,
/// stays as it is.
pub fn with_prompt(draft: &str, prompt: &str) -> String {
    if draft.trim().is_empty() {
        prompt.to_owned()
    } else if draft.contains(prompt) {
        draft.to_owned()
    } else {
        format!("{}\n\n{prompt}", draft.trim_end())
    }
}

/// How `thread` is matched to `issue`, or `None` when it is not.
pub fn matched(
    issue: &Issue,
    repository: &str,
    thread: &ThreadShell,
    started: &BTreeMap<ThreadId, Started>,
) -> Option<Match> {
    let closes = thread.pull_requests.iter().any(|link| {
        link.repository.eq_ignore_ascii_case(repository)
            && issue
                .pull_requests
                .iter()
                .any(|pr| pr.number == link.number)
    });
    if closes {
        return Some(Match::PullRequest);
    }
    if started.get(&thread.id).is_some_and(|started| {
        started.number == issue.number && started.repository.eq_ignore_ascii_case(repository)
    }) {
        return Some(Match::Started);
    }
    if names(&thread.title, issue.number) {
        return Some(Match::Title);
    }
    let in_branch = thread.branch.as_deref().is_some_and(|branch| {
        branch
            .split(['/', '-', '_', '.'])
            .any(|part| part.parse::<u64>().ok() == Some(issue.number))
    });
    in_branch.then_some(Match::Branch)
}

/// Whether `title` names issue `number` as `#number`, not as the start of a
/// longer number.
fn names(title: &str, number: u64) -> bool {
    let wanted = format!("#{number}");
    title.match_indices(&wanted).any(|(at, _)| {
        let after = title[at + wanted.len()..].chars().next();
        let before = title[..at].chars().next_back();
        !after.is_some_and(|c| c.is_ascii_alphanumeric())
            && !before.is_some_and(|c| c.is_ascii_alphanumeric())
    })
}

/// The first open pull request GitHub says closes the issue.
fn open_pull_request(pull_requests: &[IssuePullRequest]) -> Option<PullRequestMark> {
    pull_requests
        .iter()
        .filter(|pr| pr.state == PullRequestState::Open)
        .min_by_key(|pr| pr.number)
        .map(|pr| PullRequestMark {
            number: pr.number,
            url: pr.url.clone(),
            state: pr.state,
            checks: None,
        })
}

/// Issues a thread works on first, by its state, then the others by number.
fn order(a: &IssueRow, b: &IssueRow) -> Ordering {
    let state = |row: &IssueRow| row.thread.as_ref().map(|thread| thread.state);
    match (state(a), state(b)) {
        (Some(a_state), Some(b_state)) => a_state.cmp(&b_state),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
    .then_with(|| a.number.cmp(&b.number))
}

struct Candidate<'a> {
    thread: &'a ThreadShell,
    state: WorkState,
    link: Option<&'a ThreadPullRequestLink>,
    updated: Option<Timestamp>,
}

/// Where a group goes: milestones due first by date, then the others by
/// title, then no milestone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GroupKey {
    Due(Timestamp, String, u64),
    Undated(String, u64),
    None,
}

impl GroupKey {
    pub(crate) fn of(issue: &Issue) -> Self {
        let Some(milestone) = &issue.milestone else {
            return Self::None;
        };
        match milestone
            .due_on
            .as_deref()
            .and_then(|due| due.parse::<Timestamp>().ok())
        {
            Some(due) => Self::Due(due, milestone.title.clone(), milestone.number),
            None => Self::Undated(milestone.title.clone(), milestone.number),
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Due(..) => 0,
            Self::Undated(..) => 1,
            Self::None => 2,
        }
    }
}

impl PartialOrd for GroupKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for GroupKey {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Due(a, a_title, a_n), Self::Due(b, b_title, b_n)) => a
                .cmp(b)
                .then_with(|| a_title.cmp(b_title))
                .then(a_n.cmp(b_n)),
            (Self::Undated(a_title, a_n), Self::Undated(b_title, b_n)) => {
                a_title.cmp(b_title).then(a_n.cmp(b_n))
            }
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::testing::{pull_request, thread};

    const RAN: &str = "2026-12-01T00:00:00.000Z";

    fn listing(issues: Value) -> WorkBoardIssues {
        serde_json::from_value(json!({
            "repository": "example/tern",
            "url": "https://github.com/example/tern",
            "viewer": "me",
            "issues": issues,
        }))
        .unwrap()
    }

    fn issue(number: u64, milestone: Option<(&str, Option<&str>)>, extra: Value) -> Value {
        let mut base = json!({
            "number": number,
            "title": format!("Issue {number}"),
            "url": format!("https://github.com/example/tern/issues/{number}"),
            "milestone": milestone.map(|(title, due)| json!({
                "number": title.len(), "title": title, "dueOn": due,
            })),
        });
        if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
            base.extend(extra);
        }
        base
    }

    fn ran(id: &str, extra: Value) -> ThreadShell {
        let mut base = json!({"status": "completed", "latestRunCompletedAt": RAN});
        if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
            base.extend(extra);
        }
        thread(id, "tern", id, base)
    }

    fn shape(groups: &[Group]) -> Vec<(Option<&str>, Vec<u64>)> {
        groups
            .iter()
            .map(|group| {
                (
                    group.milestone.as_deref(),
                    group.issues.iter().map(|issue| issue.number).collect(),
                )
            })
            .collect()
    }

    fn board(listing: &WorkBoardIssues, filter: Filter, threads: &[ThreadShell]) -> Vec<Group> {
        groups(
            listing,
            filter,
            threads,
            &ProjectId("tern".into()),
            &BTreeMap::new(),
            <[_]>::first,
        )
    }

    #[test]
    fn first_issue_read_is_distinct_from_refresh_empty_and_failure() {
        use crate::read::Answer;
        use std::time::Instant;

        let mut reads = Reads::default();
        let now = Instant::now();
        let project = ProjectId("tern".into());
        let section = |reads: &Reads<&str>| {
            Section::of(
                reads,
                Filter::All,
                &[],
                &project,
                &BTreeMap::new(),
                <[_]>::first,
            )
        };

        assert!(section(&reads).is_none());
        assert!(reads.due(Some(&"tern"), true, now));
        reads.start(now);
        let pending = section(&reads).unwrap();
        assert!(pending.first_read && pending.worth_showing());

        reads.finish(
            &"tern",
            Answer::Listing(listing(json!([issue(1, None, json!({}))]))),
        );
        reads.start(now);
        let refreshing = section(&reads).unwrap();
        assert!(refreshing.loading && !refreshing.first_read);
        assert_eq!(refreshing.shown(), 1);

        reads.finish(&"tern", Answer::Listing(listing(json!([]))));
        reads.start(now);
        let empty = section(&reads).unwrap();
        assert!(empty.loading && !empty.first_read && !empty.worth_showing());

        reads.finish(&"tern", Answer::Problem(Problem::RateLimited));
        reads.start(now);
        let failed = section(&reads).unwrap();
        assert!(!failed.first_read && failed.worth_showing());
        assert_eq!(failed.problem, Some(Problem::RateLimited));

        reads.finish(&"tern", Answer::Hide);
        reads.start(now);
        assert!(section(&reads).is_none());
    }

    #[test]
    fn starting_from_an_issue_keeps_the_unsent_draft_above_the_request() {
        let prompt = "Resolve GitHub issue #5: Fix it\n\nhttps://x/5";
        assert_eq!(with_prompt("", prompt), prompt);
        assert_eq!(with_prompt(" \n", prompt), prompt);
        assert_eq!(
            with_prompt("half a thought\n", prompt),
            format!("half a thought\n\n{prompt}")
        );
        let held = format!("note\n\n{prompt}");
        assert_eq!(with_prompt(&held, prompt), held);
    }

    #[test]
    fn milestones_due_come_first_by_date_then_undated_by_title_then_none() {
        let listing = listing(json!([
            issue(1, None, json!({})),
            issue(2, Some(("Later", None)), json!({})),
            issue(
                3,
                Some(("1.20261219.0", Some("2026-12-19T00:00:00Z"))),
                json!({})
            ),
            issue(
                4,
                Some(("1.20261212.0", Some("2026-12-12T00:00:00Z"))),
                json!({})
            ),
            issue(5, Some(("Backlog", None)), json!({})),
            issue(
                6,
                Some(("1.20261212.0", Some("2026-12-12T00:00:00Z"))),
                json!({})
            ),
        ]));
        assert_eq!(
            shape(&board(&listing, Filter::All, &[])),
            [
                (Some("1.20261212.0"), vec![4, 6]),
                (Some("1.20261219.0"), vec![3]),
                (Some("Backlog"), vec![5]),
                (Some("Later"), vec![2]),
                (None, vec![1]),
            ]
        );
    }

    #[test]
    fn issues_at_work_come_first_by_the_threads_state_then_the_rest_by_number() {
        let listing = listing(json!([
            issue(9, None, json!({})),
            issue(3, None, json!({})),
            issue(
                7,
                None,
                json!({"pullRequests": [{"number": 70, "url": "u", "state": "open"}]})
            ),
            issue(8, None, json!({})),
        ]));
        let threads = [
            ran(
                "fixing-7",
                json!({"status": "running", "pullRequests": [pull_request(70, "open", None)]}),
            ),
            ran(
                "fixing-8",
                json!({"title": "Fix #8 now", "status": "failed"}),
            ),
        ];
        let groups = board(&listing, Filter::All, &threads);
        assert_eq!(shape(&groups), [(None, vec![8, 7, 3, 9])]);
        let failed = groups[0].issues[0].thread.as_ref().unwrap();
        assert_eq!(
            (failed.state, failed.matched),
            (WorkState::Failed, Match::Title)
        );
        let working = &groups[0].issues[1];
        assert_eq!(working.thread.as_ref().unwrap().matched, Match::PullRequest);
        assert_eq!(working.pull_request.as_ref().map(|pr| pr.number), Some(70));
    }

    #[test]
    fn mine_keeps_the_issues_assigned_to_the_viewer() {
        let listing = listing(json!([
            issue(1, None, json!({"assignees": ["Me"]})),
            issue(2, None, json!({"assignees": ["someone"]})),
            issue(3, None, json!({})),
        ]));
        assert_eq!(
            shape(&board(&listing, Filter::Mine, &[])),
            [(None, vec![1])]
        );
        assert_eq!(
            shape(&board(&listing, Filter::All, &[])),
            [(None, vec![1, 2, 3])]
        );
    }

    #[test]
    fn a_thread_matches_by_its_pull_request_then_its_start_then_title_then_branch() {
        let listing = listing(json!([issue(
            543,
            None,
            json!({"pullRequests": [{"number": 600, "url": "u", "state": "open"}]})
        )]));
        let issue = &listing.issues[0];
        let started = BTreeMap::from([(
            ThreadId("from-card".into()),
            Started {
                repository: "Example/Tern".into(),
                number: 543,
            },
        )]);
        let how = |thread: ThreadShell| matched(issue, "example/tern", &thread, &started);
        assert_eq!(
            how(ran(
                "pr",
                json!({"pullRequests": [pull_request(600, "open", None)]})
            )),
            Some(Match::PullRequest)
        );
        assert_eq!(how(ran("from-card", json!({}))), Some(Match::Started));
        assert_eq!(
            how(ran("t", json!({"title": "Board (#543)"}))),
            Some(Match::Title)
        );
        assert_eq!(how(ran("t", json!({"title": "#5430 and a#543"}))), None);
        assert_eq!(
            how(ran("b", json!({"branch": "feat/543-board"}))),
            Some(Match::Branch)
        );
        assert_eq!(how(ran("b", json!({"branch": "feat/5430-board"}))), None);
        // A pull request of another repository with the same number.
        let mut other = pull_request(600, "open", None);
        other["repository"] = json!("example/other");
        assert_eq!(how(ran("o", json!({"pullRequests": [other]}))), None);
    }

    #[test]
    fn the_strongest_match_wins_and_settled_threads_are_left_out() {
        let listing = listing(json!([issue(
            5,
            None,
            json!({"pullRequests": [{"number": 50, "url": "u", "state": "open"}]})
        )]));
        let threads = [
            ran("by-title", json!({"title": "#5", "status": "running"})),
            ran(
                "by-pr",
                json!({"pullRequests": [pull_request(50, "open", Some("passing"))]}),
            ),
            ran(
                "settled",
                json!({"title": "#5", "status": "failed", "settledOverride": "settled"}),
            ),
        ];
        let groups = board(&listing, Filter::All, &threads);
        let thread = groups[0].issues[0].thread.as_ref().unwrap();
        assert_eq!(thread.id.0, "by-pr");
        assert_eq!(thread.state, WorkState::WaitingForReview);
    }
}
