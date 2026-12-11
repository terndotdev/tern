//! The open issues of a project's GitHub repository, for the work board.
//!
//! tern's own method: upstream has no work board. An upstream server does
//! not know it and answers with a defect, which the board takes as a server
//! that cannot list issues.

use serde::{Deserialize, Serialize};

use crate::ids::ProjectId;
use crate::pull_request::PullRequestState;

/// Takes a [`WorkBoardIssuesInput`] and returns a [`WorkBoardIssues`], or
/// fails with a [`WorkBoardIssuesFailure`].
pub const WORK_BOARD_ISSUES: &str = "workBoard.issues";

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkBoardIssuesInput {
    pub project_id: ProjectId,
}

/// The open issues of the project's repository.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkBoardIssues {
    /// `owner/name`.
    pub repository: String,
    /// The repository's page.
    pub url: String,
    /// The login of the account the server reads GitHub as.
    #[serde(default)]
    pub viewer: Option<String>,
    pub issues: Vec<Issue>,
    /// Whether the repository has more open issues than the server read.
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub labels: Vec<IssueLabel>,
    #[serde(default)]
    pub milestone: Option<Milestone>,
    /// Logins.
    #[serde(default)]
    pub assignees: Vec<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    /// The pull requests that close it when they merge.
    #[serde(default)]
    pub pull_requests: Vec<IssuePullRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueLabel {
    pub name: String,
    /// Six hex digits, without `#`.
    #[serde(default)]
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Milestone {
    pub number: u64,
    pub title: String,
    #[serde(default)]
    pub due_on: Option<String>,
    /// How many of its issues are open and closed in all, the work board's
    /// completion count. An older server sends neither.
    #[serde(default)]
    pub open_issues: Option<u64>,
    #[serde(default)]
    pub closed_issues: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuePullRequest {
    pub number: u64,
    pub url: String,
    pub state: PullRequestState,
}

/// Why the server could not list the issues.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkBoardIssuesFailure {
    pub reason: IssuesFailureReason,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IssuesFailureReason {
    /// The project's folder is not a Git repository with a GitHub remote.
    NoRepository,
    /// No GitHub credential works for the repository's host.
    SignedOut,
    /// GitHub cannot find the repository, or the credential cannot see it.
    NotFound,
    /// GitHub's rate limit is spent.
    RateLimited,
    /// Anything else: the network, a timeout, an answer tern cannot read.
    #[serde(other)]
    Failed,
}
