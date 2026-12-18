//! When the board reads the issues and the open pull requests, and what it
//! makes of each answer. Both follow the same clock, so a refresh or a new
//! project reads them together.

use std::time::{Duration, Instant};

use tern_core::RpcError;
use tern_protocol::pull_request_list::PullRequestListResult;
use tern_protocol::work_board::{IssuesFailureReason, WorkBoardIssues, WorkBoardIssuesFailure};

/// How often the issues and pull requests are read again while the board is
/// open.
pub const EVERY: Duration = Duration::from_secs(5 * 60);

/// How often the app asks [`Reads::due`].
pub const TICK: Duration = Duration::from_secs(1);

/// Why the board shows no fresh issues or pull requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Problem {
    SignedOut,
    NotFound,
    RateLimited,
    Failed,
}

/// What the board makes of an answer: `T` is what one read lists, the
/// issues ([`WorkBoardIssues`]) or the pull requests
/// ([`PullRequestListResult`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer<T = WorkBoardIssues> {
    Listing(T),
    /// The project has no GitHub repository, or the server cannot list
    /// them: the board has no section for them.
    Hide,
    Problem(Problem),
}

impl<T> Answer<T> {
    /// What a call that failed before the server answered for the
    /// repository says.
    fn of_error(error: RpcError) -> Self {
        match error {
            // An upstream server, or a tern older than the method, answers
            // an unknown method with a defect.
            RpcError::Defect(_) => Self::Hide,
            RpcError::Failed(_)
            | RpcError::Interrupted
            | RpcError::Closed(_)
            | RpcError::Decode(_)
            | RpcError::Encode(_) => Self::Problem(Problem::Failed),
        }
    }
}

impl Answer<PullRequestListResult> {
    /// What `pullRequests.list` for one project says. It answers for each
    /// host the project's repository is on: none for a project without a
    /// GitHub repository, one not signed in to, or an error for the
    /// project when GitHub could not be read.
    pub fn of_pulls(result: Result<PullRequestListResult, RpcError>) -> Self {
        let listing = match result {
            Ok(listing) => listing,
            Err(error) => return Self::of_error(error),
        };
        if listing
            .providers
            .iter()
            .any(|provider| !provider.configured)
        {
            return Self::Problem(Problem::SignedOut);
        }
        if !listing.errors.is_empty() {
            return Self::Problem(Problem::Failed);
        }
        if listing.providers.is_empty() && listing.entries.is_empty() {
            return Self::Hide;
        }
        Self::Listing(listing)
    }
}

impl Answer {
    pub fn of(result: Result<WorkBoardIssues, RpcError>) -> Self {
        let error = match result {
            Ok(listing) => return Self::Listing(listing),
            Err(error) => error,
        };
        match error {
            RpcError::Failed(value) => {
                match serde_json::from_value::<WorkBoardIssuesFailure>(value) {
                    Ok(failure) => match failure.reason {
                        IssuesFailureReason::NoRepository => Self::Hide,
                        IssuesFailureReason::SignedOut => Self::Problem(Problem::SignedOut),
                        IssuesFailureReason::NotFound => Self::Problem(Problem::NotFound),
                        IssuesFailureReason::RateLimited => Self::Problem(Problem::RateLimited),
                        IssuesFailureReason::Failed => Self::Problem(Problem::Failed),
                    },
                    Err(_) => Self::Problem(Problem::Failed),
                }
            }
            error => Self::of_error(error),
        }
    }
}

/// What the board holds of one read for one project, the issues or the pull
/// requests (`T`, as in [`Answer`]), and when to read them again.
#[derive(Debug, Clone)]
pub struct Reads<K, T = WorkBoardIssues> {
    /// The project the listing is of.
    key: Option<K>,
    pub listing: Option<T>,
    pub problem: Option<Problem>,
    /// No section, by the last answer.
    pub hidden: bool,
    /// A read is under way.
    pub loading: bool,
    /// When the last read started.
    started: Option<Instant>,
    /// A refresh asked for that has not started.
    asked: bool,
}

impl<K, T> Default for Reads<K, T> {
    fn default() -> Self {
        Self {
            key: None,
            listing: None,
            problem: None,
            hidden: false,
            loading: false,
            started: None,
            asked: false,
        }
    }
}

impl<K: PartialEq + Clone, T> Reads<K, T> {
    /// Whether to start a read now for `key`, the project on screen, with
    /// the board `open` somewhere or not. A new project forgets the last
    /// one's listing, and reads at once while the board is open, or else as
    /// soon as it opens: with no board showing, nothing shows the listing,
    /// so nothing is read, a refresh asked for included.
    pub fn due(&mut self, key: Option<&K>, open: bool, now: Instant) -> bool {
        if self.key.as_ref() != key {
            *self = Self {
                key: key.cloned(),
                ..Self::default()
            };
        }
        if key.is_none() || self.loading || !open {
            return false;
        }
        self.asked
            || self
                .started
                .is_none_or(|at| now.duration_since(at) >= EVERY)
    }

    /// Notes that a read for the current project started at `now`.
    pub fn start(&mut self, now: Instant) {
        self.loading = true;
        self.asked = false;
        self.started = Some(now);
    }

    /// Asks for a read on the next tick.
    pub fn refresh(&mut self) {
        self.asked = true;
    }

    /// Takes the answer to a read of `key`. An answer for a project no
    /// longer on screen is dropped. A problem keeps the last listing.
    pub fn finish(&mut self, key: &K, answer: Answer<T>) -> bool {
        if self.key.as_ref() != Some(key) {
            return false;
        }
        self.loading = false;
        match answer {
            Answer::Listing(listing) => {
                self.listing = Some(listing);
                self.problem = None;
                self.hidden = false;
            }
            Answer::Hide => {
                self.listing = None;
                self.problem = None;
                self.hidden = true;
            }
            Answer::Problem(problem) => {
                self.problem = Some(problem);
                self.hidden = false;
            }
        }
        true
    }

    /// The first read is under way and there is no answer to show yet.
    pub fn first_read(&self) -> bool {
        self.loading && self.listing.is_none() && self.problem.is_none()
    }

    /// Whether the board has a section for the listing: a read is under way
    /// or answered, and the last answer did not hide it.
    pub fn has_section(&self) -> bool {
        !self.hidden && (self.first_read() || self.listing.is_some() || self.problem.is_some())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_new_project_reads_at_once_and_then_every_five_minutes_while_open() {
        let now = Instant::now();
        let mut reads = Reads::<&str>::default();
        assert!(!reads.due(None, true, now));
        assert!(reads.due(Some(&"tern"), true, now));
        reads.start(now);
        assert!(
            !reads.due(Some(&"tern"), true, now + EVERY),
            "one read at a time"
        );
        assert!(reads.finish(&"tern", Answer::Problem(Problem::Failed)));
        assert!(!reads.due(Some(&"tern"), true, now + EVERY / 2));
        assert!(!reads.due(Some(&"tern"), false, now + EVERY), "folded");
        assert!(reads.due(Some(&"tern"), true, now + EVERY));
        reads.refresh();
        assert!(!reads.due(Some(&"tern"), false, now), "closed");
        assert!(reads.due(Some(&"tern"), true, now));
        // An answer about a project that left the screen is dropped.
        assert!(reads.due(Some(&"other"), true, now));
        assert!(!reads.finish(&"tern", Answer::Hide));
        assert!(!reads.hidden);
    }

    #[test]
    fn a_closed_board_reads_a_new_project_only_once_it_opens() {
        let now = Instant::now();
        let mut reads = Reads::<&str>::default();
        assert!(reads.due(Some(&"tern"), true, now));
        reads.start(now);
        assert!(reads.finish(&"tern", Answer::Listing(WorkBoardIssues::default())));
        // Another project comes on screen with no board showing: the last
        // project's issues go, and no read starts.
        assert!(!reads.due(Some(&"other"), false, now));
        assert!(reads.listing.is_none());
        assert!(!reads.due(Some(&"other"), false, now + EVERY));
        // The board opens: the project's issues are read at once.
        assert!(reads.due(Some(&"other"), true, now + EVERY));
    }

    #[test]
    fn a_problem_keeps_the_last_issues_and_a_listing_clears_it() {
        let now = Instant::now();
        let mut reads = Reads::<&str>::default();
        reads.due(Some(&"tern"), true, now);
        reads.start(now);
        reads.finish(&"tern", Answer::Listing(WorkBoardIssues::default()));
        reads.start(now);
        reads.finish(&"tern", Answer::Problem(Problem::RateLimited));
        assert!(reads.listing.is_some());
        assert_eq!(reads.problem, Some(Problem::RateLimited));
        reads.start(now);
        reads.finish(&"tern", Answer::Listing(WorkBoardIssues::default()));
        assert_eq!(reads.problem, None);
    }

    #[test]
    fn a_server_without_the_method_or_a_project_without_github_hides_the_section() {
        let failed = |reason: &str| {
            Answer::of(Err(RpcError::Failed(
                json!({"_tag": "WorkBoardIssuesError", "reason": reason, "message": "m"}),
            )))
        };
        assert_eq!(failed("no-repository"), Answer::Hide);
        assert_eq!(failed("signed-out"), Answer::Problem(Problem::SignedOut));
        assert_eq!(failed("something-new"), Answer::Problem(Problem::Failed));
        assert_eq!(
            Answer::of(Err(RpcError::Defect(json!("unknown method")))),
            Answer::Hide
        );
        assert_eq!(
            Answer::of(Err(RpcError::Closed("gone".into()))),
            Answer::Problem(Problem::Failed)
        );
    }

    #[test]
    fn a_pull_request_listing_hides_without_github_and_says_why_it_failed() {
        let pulls = |value: serde_json::Value| {
            Answer::of_pulls(Ok(serde_json::from_value(value).expect("a listing")))
        };
        let provider = |configured: bool| {
            json!({"host": "github.com", "kind": "github", "projectCount": 1,
                   "configured": configured})
        };
        assert_eq!(pulls(json!({"entries": []})), Answer::Hide);
        assert!(matches!(
            pulls(json!({"providers": [provider(true)], "entries": []})),
            Answer::Listing(_)
        ));
        assert_eq!(
            pulls(json!({"providers": [provider(false)], "entries": []})),
            Answer::Problem(Problem::SignedOut)
        );
        assert_eq!(
            pulls(json!({
                "providers": [provider(true)], "entries": [],
                "errors": [{"projectId": "tern", "projectTitle": "tern", "message": "m"}],
            })),
            Answer::Problem(Problem::Failed)
        );
        assert_eq!(
            Answer::of_pulls(Err(RpcError::Defect(json!("unknown method")))),
            Answer::Hide
        );
        assert_eq!(
            Answer::of_pulls(Err(RpcError::Failed(
                json!({"_tag": "PullRequestOperationError"})
            ))),
            Answer::Problem(Problem::Failed)
        );
    }
}
