//! The open pull requests of the project on screen, each with the thread
//! working on it, listed under the issues. The server reads them with
//! `pullRequests.list`, as the Pull Requests page does, for the project
//! alone; this matches them to threads. The rules are in
//! `docs/work-board.md`.

use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::pull_request::{
    ChecksState, PullRequestState, ReviewDecision, ThreadPullRequestLink,
};
use tern_protocol::pull_request_list::{PullRequestListEntry, PullRequestListResult};
use tern_protocol::shell::ThreadShell;
use tern_protocol::work_board::IssueLabel;

use crate::read::{Problem, Reads};
use crate::work::{Candidate, WorkState, candidates};

/// The thread working on a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullThread {
    pub id: ThreadId,
    pub title: String,
    /// Where its run stands, only when the agent's own: it runs, waits on
    /// the user, hit a usage limit or failed ([`WorkState::of_run`]).
    /// `None` when only the pull request could say more (on CI, in review,
    /// to merge, done), which the row shows from GitHub's own draft, checks
    /// and review instead.
    pub run: Option<WorkState>,
}

/// An open pull request as the board shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRow {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// The login of who opened it, `None` for a deleted account.
    pub author: Option<String>,
    pub draft: bool,
    /// Its checks summed up, `None` when GitHub has none to say.
    pub checks: Option<ChecksState>,
    pub review: Option<ReviewDecision>,
    /// Its labels, in GitHub's order.
    pub labels: Vec<IssueLabel>,
    pub thread: Option<PullThread>,
}

/// The Pull Requests section as the board shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// The open pull requests, the one updated last first, as GitHub
    /// lists them.
    pub rows: Vec<PullRow>,
    /// A read is under way.
    pub loading: bool,
    /// The first read is under way and there is no answer to show yet.
    pub first_read: bool,
    /// Why the last read failed, over the pull requests of the one before.
    pub problem: Option<Problem>,
    /// The repository has more open pull requests than the server read.
    pub truncated: bool,
}

impl Section {
    /// The section for what `reads` holds, or `None` when it has no
    /// section: a project without GitHub, a server that cannot list pull
    /// requests, or before the first read starts. The other arguments are
    /// [`rows`]'s.
    pub fn of<K: PartialEq + Clone>(
        reads: &Reads<K, PullRequestListResult>,
        threads: &[ThreadShell],
        project: &ProjectId,
        pull_request: impl Fn(&[ThreadPullRequestLink]) -> Option<&ThreadPullRequestLink>,
    ) -> Option<Self> {
        if !reads.has_section() {
            return None;
        }
        let listing = reads.listing.as_ref();
        Some(Self {
            rows: listing.map_or_else(Vec::new, |listing| {
                rows(listing, threads, project, pull_request)
            }),
            loading: reads.loading,
            first_read: reads.first_read(),
            problem: reads.problem,
            truncated: listing.is_some_and(|listing| listing.truncated),
        })
    }

    /// Whether the board shows for this section alone: it has pull
    /// requests, or something to say.
    pub fn worth_showing(&self) -> bool {
        self.first_read || !self.rows.is_empty() || self.problem.is_some()
    }
}

/// The open pull requests of `listing` in the order GitHub sent them, the
/// one updated last first, each with the thread working on it: a thread of
/// `project` that has it among its pull requests. `threads` are the
/// server's threads, and `pull_request` picks a thread's pull request as the
/// Pull Request tab does, for where the thread stands.
pub fn rows(
    listing: &PullRequestListResult,
    threads: &[ThreadShell],
    project: &ProjectId,
    pull_request: impl Fn(&[ThreadPullRequestLink]) -> Option<&ThreadPullRequestLink>,
) -> Vec<PullRow> {
    let candidates = candidates(threads, project, pull_request);
    listing
        .entries
        .iter()
        .filter(|entry| entry.state == PullRequestState::Open)
        .map(|entry| row(entry, &candidates))
        .collect()
}

fn row(entry: &PullRequestListEntry, candidates: &[Candidate<'_>]) -> PullRow {
    let thread = candidates
        .iter()
        .filter(|candidate| works_on(candidate.thread, entry))
        // The thread named is picked by its whole state, the pull
        // request's part included, as an issue's is.
        .min_by(|a, b| a.order(b))
        .map(|candidate| PullThread {
            id: candidate.thread.id.clone(),
            title: candidate.thread.title.clone(),
            run: WorkState::of_run(candidate.thread),
        });
    PullRow {
        number: entry.number,
        title: entry.title.clone(),
        url: entry.url.clone(),
        author: entry.author.as_ref().map(|author| author.login.clone()),
        draft: entry.is_draft,
        checks: entry.checks_state,
        review: entry.review_decision,
        labels: entry
            .labels
            .iter()
            .map(|label| IssueLabel {
                name: label.name.clone(),
                color: label.color.clone(),
            })
            .collect(),
        thread,
    }
}

/// Whether `thread` has `entry` among its pull requests: the same number in
/// the same repository, whatever its letters' case.
fn works_on(thread: &ThreadShell, entry: &PullRequestListEntry) -> bool {
    thread.pull_requests.iter().any(|link| {
        link.number == entry.number && link.repository.eq_ignore_ascii_case(&entry.repository)
    })
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use serde_json::{Value, json};

    use super::*;
    use crate::read::Answer;
    use crate::testing::{pull_request, thread};

    const RAN: &str = "2026-12-01T00:00:00.000Z";

    fn entry(number: u64, extra: Value) -> Value {
        let mut base = json!({
            "host": "github.com", "projectId": "tern", "projectTitle": "tern",
            "repository": "example/tern", "number": number,
            "title": format!("Pull request {number}"),
            "url": format!("https://github.com/example/tern/pull/{number}"),
            "headBranch": "feat/a", "baseBranch": "main", "state": "open",
            "createdAt": RAN, "updatedAt": RAN,
        });
        if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
            base.extend(extra);
        }
        base
    }

    fn listing(entries: Value) -> PullRequestListResult {
        serde_json::from_value(json!({
            "providers": [{"host": "github.com", "kind": "github", "projectCount": 1,
                           "configured": true}],
            "entries": entries,
        }))
        .expect("a listing as the server sends it")
    }

    fn ran(id: &str, extra: Value) -> ThreadShell {
        let mut base = json!({"status": "completed", "latestRunCompletedAt": RAN});
        if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
            base.extend(extra);
        }
        thread(id, "tern", id, base)
    }

    fn board(listing: &PullRequestListResult, threads: &[ThreadShell]) -> Vec<PullRow> {
        rows(listing, threads, &ProjectId("tern".into()), <[_]>::first)
    }

    #[test]
    fn open_pull_requests_keep_githubs_order_and_say_what_the_row_shows() {
        let listing = listing(json!([
            entry(
                12,
                json!({
                    "isDraft": true,
                    "author": {"login": "me"},
                    "labels": [{"name": "app", "color": "1d76db", "description": "d"}],
                })
            ),
            entry(
                9,
                json!({"checksState": "failing", "reviewDecision": "approved"})
            ),
            entry(7, json!({"state": "merged"})),
        ]));
        let rows = board(&listing, &[]);
        let numbers: Vec<u64> = rows.iter().map(|row| row.number).collect();
        assert_eq!(
            numbers,
            [12, 9],
            "a pull request no longer open is left out"
        );
        assert!(rows[0].draft);
        assert_eq!(rows[0].author.as_deref(), Some("me"));
        assert_eq!(
            rows[0].labels,
            [IssueLabel {
                name: "app".into(),
                color: Some("1d76db".into()),
            }]
        );
        assert_eq!(rows[1].checks, Some(ChecksState::Failing));
        assert_eq!(rows[1].review, Some(ReviewDecision::Approved));
        assert_eq!(rows[1].thread, None);
    }

    #[test]
    fn a_pull_request_names_the_thread_that_has_it_first_by_state() {
        let listing = listing(json!([entry(70, json!({"repository": "Example/Tern"}))]));
        let mut other_repository = pull_request(70, "open", None);
        other_repository["repository"] = json!("example/other");
        let threads = [
            ran(
                "waits",
                json!({"pullRequests": [pull_request(70, "open", Some("pending"))]}),
            ),
            ran(
                "fails",
                json!({"status": "failed", "pullRequests": [pull_request(70, "open", None)]}),
            ),
            ran(
                "settled",
                json!({"status": "failed", "settledOverride": "settled",
                       "pullRequests": [pull_request(70, "open", None)]}),
            ),
            ran("elsewhere", json!({"pullRequests": [other_repository]})),
        ];
        let rows = board(&listing, &threads);
        assert_eq!(
            rows[0].thread,
            Some(PullThread {
                id: ThreadId("fails".into()),
                title: "fails".into(),
                run: Some(WorkState::Failed),
            })
        );
        let rows = board(&listing, &threads[2..]);
        assert_eq!(rows[0].thread, None, "settled, or of another repository");
    }

    #[test]
    fn a_pull_request_names_only_the_agents_own_state_of_its_thread() {
        let listing = listing(json!([entry(70, json!({}))]));
        let run = |extra: Value| {
            let mut link = pull_request(70, "open", Some("failing"));
            if let Some(checks) = extra.get("checks") {
                link["snapshot"]["checksState"] = checks.clone();
            }
            let mut thread = json!({"pullRequests": [link]});
            if let (Value::Object(thread), Value::Object(extra)) = (&mut thread, extra) {
                thread.extend(extra.into_iter().filter(|(key, _)| key != "checks"));
            }
            let rows = board(&listing, &[ran("t", thread)]);
            let thread = rows[0].thread.clone().expect("the thread stays linked");
            thread.run
        };
        // The pull request's checks failing is GitHub's to say, not the
        // agent's: the thread stays linked with no state of its own.
        assert_eq!(run(json!({})), None);
        for checks in ["pending", "passing"] {
            assert_eq!(run(json!({"checks": checks})), None, "{checks}");
        }
        assert_eq!(run(json!({"status": "running"})), Some(WorkState::Working));
        assert_eq!(
            run(json!({"status": "failed"})),
            Some(WorkState::Failed),
            "a failed turn is the agent's"
        );
        assert_eq!(
            run(json!({"status": "failed", "lastErrorClass": "usage_limit"})),
            Some(WorkState::UsageLimit)
        );
        let request = json!({"id": "r", "kind": "command", "createdAt": RAN});
        assert_eq!(
            run(json!({"status": "waiting", "pendingRuntimeRequest": request})),
            Some(WorkState::NeedsInput)
        );
    }

    #[test]
    fn the_section_tells_a_first_read_from_an_empty_answer_and_a_failure() {
        let project = ProjectId("tern".into());
        let section = |reads: &Reads<&str, PullRequestListResult>| {
            Section::of(reads, &[], &project, <[_]>::first)
        };
        let now = Instant::now();
        let mut reads = Reads::default();
        assert!(section(&reads).is_none());
        assert!(reads.due(Some(&"tern"), true, now));
        reads.start(now);
        let pending = section(&reads).unwrap();
        assert!(pending.first_read && pending.worth_showing());

        reads.finish(&"tern", Answer::Listing(listing(json!([]))));
        let empty = section(&reads).unwrap();
        assert!(!empty.first_read && !empty.worth_showing());

        reads.start(now);
        reads.finish(&"tern", Answer::Problem(Problem::SignedOut));
        let failed = section(&reads).unwrap();
        assert!(failed.worth_showing());
        assert_eq!(failed.problem, Some(Problem::SignedOut));

        reads.start(now);
        reads.finish(&"tern", Answer::Hide);
        assert!(section(&reads).is_none());
    }
}
