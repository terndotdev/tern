//! A project's branches: listing them, switching to one, and creating one,
//! and the state of a folder's repository.
//!
//! Ported from `VcsRef`, `VcsListRefs*`, `VcsSwitchRef*`, `VcsCreateRef*` and
//! `VcsStatus*` in `upstream/packages/contracts/src/git.ts`. Only the fields
//! tern reads or sends are here.

use serde::{Deserialize, Serialize};

use crate::pull_request::PullRequestState;

/// Takes a [`ListRefsInput`] and returns a [`ListRefsResult`].
pub const VCS_LIST_REFS: &str = "vcs.listRefs";
/// Checks a branch out. Takes a [`SwitchRefInput`] and returns a
/// [`SwitchRefResult`].
pub const VCS_SWITCH_REF: &str = "vcs.switchRef";
/// Takes a [`CreateRefInput`] and returns a [`CreateRefResult`].
pub const VCS_CREATE_REF: &str = "vcs.createRef";

/// Reads a folder's repository state again, with its remote. Takes a
/// [`StatusInput`] and returns a [`VcsStatus`].
pub const VCS_REFRESH_STATUS: &str = "vcs.refreshStatus";

/// The most refs one listing returns.
pub const LIST_REFS_MAX_LIMIT: u32 = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListRefsInput {
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListRefsResult {
    pub refs: Vec<VcsRef>,
    /// False for a folder that is not in a repository, which lists no refs.
    pub is_repo: bool,
    /// How many refs there are, past those listed.
    #[serde(default)]
    pub total_count: u32,
}

/// A branch, local or on a remote.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsRef {
    /// Such as `main`, or `origin/main` for a remote branch.
    pub name: String,
    #[serde(default)]
    pub is_remote: bool,
    /// The remote a remote branch is on, such as `origin`.
    #[serde(default)]
    pub remote_name: Option<String>,
    /// Whether it is checked out in the folder listed.
    pub current: bool,
    /// Whether it is the repository's default branch.
    pub is_default: bool,
    /// The checkout it is checked out in, if any.
    pub worktree_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchRefInput {
    pub cwd: String,
    pub ref_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchRefResult {
    /// The branch checked out now. A remote branch checks out as a local one.
    pub ref_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRefInput {
    pub cwd: String,
    pub ref_name: String,
    /// Check the new branch out, too.
    pub switch_ref: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRefResult {
    pub ref_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusInput {
    pub cwd: String,
    /// Read the checkout without fetching or looking up a pull request.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub local_only: bool,
}

/// A folder's repository: its branch, its uncommitted changes, and how it
/// stands against its remote.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsStatus {
    pub is_repo: bool,
    /// Whether the repository has a remote to push to, such as `origin`.
    pub has_primary_remote: bool,
    /// Whether the branch checked out is the repository's default one.
    pub is_default_ref: bool,
    /// The branch checked out, or `None` for a detached HEAD.
    pub ref_name: Option<String>,
    pub has_working_tree_changes: bool,
    /// The uncommitted changes, file by file. Older servers leave it out.
    #[serde(default)]
    pub working_tree: WorkingTree,
    /// Whether the branch tracks a branch on a remote.
    pub has_upstream: bool,
    /// Commits the branch has that its upstream does not.
    pub ahead_count: u32,
    /// Commits its upstream has that the branch does not.
    pub behind_count: u32,
    /// Commits the branch has that the default branch does not. Older
    /// servers leave it out.
    #[serde(default)]
    pub ahead_of_default_count: Option<u32>,
    /// The open or last pull request of the branch, if the forge has one.
    #[serde(default)]
    pub pr: Option<StatusPullRequest>,
}

/// The uncommitted changes of a folder's repository: the files changed and
/// the lines added and removed across them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingTree {
    pub files: Vec<WorkingTreeFile>,
    pub insertions: u32,
    pub deletions: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingTreeFile {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPullRequest {
    pub number: u64,
    pub url: String,
    pub state: PullRequestState,
}
