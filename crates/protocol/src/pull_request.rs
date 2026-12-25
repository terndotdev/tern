//! A thread's pull requests, their checks, and checking one out for a new
//! thread.
//!
//! Ported from `ThreadPullRequestLink` and its snapshot in
//! `upstream/packages/contracts/src/threadPullRequest.ts`, `PullRequestCheck`
//! and `pullRequests.checks` in `pullRequest.ts`, and
//! `git.resolvePullRequest` and `git.preparePullRequestThread` in `git.ts`.
//! Only the fields tern reads or sends are here.

use serde::{Deserialize, Serialize};

use crate::ids::{ProjectId, ThreadId};

/// Takes a [`PullRequestRef`] and returns `Option<PullRequestChecks>`, `None`
/// when the host reports no checks.
pub const PULL_REQUESTS_CHECKS: &str = "pullRequests.checks";
/// Looks a pull request up by a reference the user typed. Takes a
/// [`PullRequestRefInput`] and returns a [`ResolvePullRequestResult`].
pub const GIT_RESOLVE_PULL_REQUEST: &str = "git.resolvePullRequest";
/// Checks a pull request's branch out, in the project's folder or a new
/// worktree, for a thread to work on it. Takes a
/// [`PreparePullRequestThreadInput`] and returns a
/// [`PreparePullRequestThreadResult`].
pub const GIT_PREPARE_PULL_REQUEST_THREAD: &str = "git.preparePullRequestThread";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PullRequestState {
    Open,
    Closed,
    Merged,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
    #[serde(other)]
    Unknown,
}

/// The checks of a pull request summed up in one state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChecksState {
    Passing,
    Failing,
    Pending,
    #[serde(other)]
    Unknown,
}

/// A pull request linked to a thread: by hand, made by the thread, or found
/// by the server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPullRequestLink {
    /// Such as `github.com`.
    pub host: String,
    /// Such as `owner/repo`.
    pub repository: String,
    pub number: u64,
    pub url: String,
    /// How it was linked. `stack-dismissed` marks one the user hid.
    pub source: String,
    /// ISO 8601.
    pub linked_at: String,
    /// What the server read of it last, `None` before the first read.
    pub snapshot: Option<PullRequestSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestSnapshot {
    pub state: PullRequestState,
    pub title: String,
    pub head_branch: String,
    pub base_branch: String,
    pub is_draft: bool,
    /// ISO 8601.
    pub updated_at: Option<String>,
    #[serde(default)]
    pub review_decision: Option<ReviewDecision>,
    #[serde(default)]
    pub checks_state: Option<ChecksState>,
    /// Whether the host reports auto-merge enabled for the pull request.
    #[serde(default)]
    pub auto_merge_enabled: Option<bool>,
    #[serde(default)]
    pub additions: Option<u64>,
    #[serde(default)]
    pub deletions: Option<u64>,
    #[serde(default)]
    pub changed_files: Option<u64>,
}

/// Names a pull request to the server.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestRef {
    pub project_id: ProjectId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub repository: String,
    pub number: u64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestChecks {
    pub state: PullRequestState,
    pub checks: Vec<PullRequestCheck>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckStatus {
    Pending,
    ActionRequired,
    Success,
    Failure,
    Skipped,
    Neutral,
    Cancelled,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestCheck {
    pub name: String,
    pub status: CheckStatus,
    pub description: Option<String>,
    pub url: Option<String>,
    /// Whether the base branch requires it to pass.
    #[serde(default)]
    pub required: Option<bool>,
    /// Not a check but a stand-in for ones the host could not list.
    #[serde(default)]
    pub placeholder: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestRefInput {
    /// The project's folder, whose remote the reference is looked up on.
    pub cwd: String,
    /// A URL, a checkout command or a number, as the user typed it.
    pub reference: String,
}

/// Where a pull request's branch is checked out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrepareMode {
    /// In the project's own folder.
    Local,
    /// In a new worktree.
    Worktree,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparePullRequestThreadInput {
    pub cwd: String,
    pub reference: String,
    pub mode: PrepareMode,
    /// The thread whose setup script runs in a new worktree.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedPullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub base_branch: String,
    pub head_branch: String,
    pub state: PullRequestState,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvePullRequestResult {
    pub pull_request: ResolvedPullRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparePullRequestThreadResult {
    pub pull_request: ResolvedPullRequest,
    /// The branch checked out.
    pub branch: String,
    /// The new worktree, or `None` when it was checked out in the project's
    /// folder.
    pub worktree_path: Option<String>,
    /// False when local work kept a reused worktree off the pull request's
    /// head.
    #[serde(default = "yes")]
    pub is_on_pull_request_head: bool,
}

fn yes() -> bool {
    true
}
