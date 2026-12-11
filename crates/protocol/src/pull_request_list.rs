//! The pull requests of every project in the workspace, for the Pull
//! Requests page.
//!
//! Ported from `PullRequestListInput`, `PullRequestListResult`,
//! `PullRequestListStatsInput`, `PullRequestListStatsResult` and
//! `PullRequestDetail` in
//! `upstream/packages/contracts/src/pullRequest.ts`. Only the fields tern
//! reads or sends are here.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::ProjectId;
use crate::pull_request::{ChecksState, PullRequestRef, PullRequestState, ReviewDecision};

/// Takes a [`PullRequestListInput`] and returns a [`PullRequestListResult`].
pub const PULL_REQUESTS_LIST: &str = "pullRequests.list";
/// Takes a [`PullRequestListStatsInput`] and returns a
/// [`PullRequestListStatsResult`]: the line counts a listing leaves at zero.
pub const PULL_REQUESTS_LIST_STATS: &str = "pullRequests.listStats";

/// Refs one `pullRequests.listStats` call takes at most.
pub const LIST_STATS_LIMIT: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PullRequestListState {
    All,
    #[default]
    Open,
    Closed,
    Merged,
}

/// Whose pull requests: every one, those the viewer wrote, or those waiting
/// on the viewer's review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PullRequestInvolvement {
    #[default]
    All,
    Reviewing,
    Authored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DraftFilter {
    Only,
    Hide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewFilter {
    Approved,
    ChangesRequested,
    ReviewRequired,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChecksFilter {
    Passing,
    Failing,
}

/// Narrows a listing past its state and involvement. Each is a GitHub
/// search qualifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestListFilters {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<DraftFilter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewFilter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<ChecksFilter>,
    /// Every group must match; any name within a group does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_labels: Vec<String>,
    /// A login, or `@me` for the viewer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
}

impl PullRequestListFilters {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestListInput {
    pub state: PullRequestListState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub involvement: Option<PullRequestInvolvement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<PullRequestListFilters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_ids: Option<Vec<ProjectId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Carry on from an earlier answer's `next_cursors`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursors: Option<BTreeMap<String, String>>,
    /// Free text the host matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestActor {
    pub login: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestLabel {
    pub name: String,
    /// Six hex digits, without `#`.
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mergeability {
    Mergeable,
    Conflicting,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestListEntry {
    #[serde(default)]
    pub provider: String,
    pub host: String,
    pub project_id: ProjectId,
    pub project_title: String,
    /// `owner/name`.
    pub repository: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub author: Option<PullRequestActor>,
    pub head_branch: String,
    pub base_branch: String,
    pub state: PullRequestState,
    #[serde(default)]
    pub is_draft: bool,
    #[serde(default)]
    pub mergeability: Mergeability,
    /// Zero until `pullRequests.listStats` reads them.
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
    /// ISO 8601.
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub viewer_review_requested: bool,
    #[serde(default)]
    pub labels: Vec<PullRequestLabel>,
    #[serde(default)]
    pub review_decision: Option<ReviewDecision>,
    #[serde(default)]
    pub checks_state: Option<ChecksState>,
}

/// One host the workspace has projects on, and whether it can be read.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestProviderSummary {
    pub host: String,
    pub kind: String,
    pub project_count: u64,
    #[serde(default)]
    pub project_ids: Vec<ProjectId>,
    pub configured: bool,
    #[serde(default)]
    pub detail: Option<String>,
}

/// A project whose pull requests could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListProjectError {
    pub project_id: ProjectId,
    pub project_title: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestListResult {
    /// The login the server reads each host as.
    #[serde(default)]
    pub viewers: BTreeMap<String, String>,
    #[serde(default)]
    pub providers: Vec<PullRequestProviderSummary>,
    /// Newest update first.
    pub entries: Vec<PullRequestListEntry>,
    #[serde(default)]
    pub errors: Vec<ListProjectError>,
    #[serde(default)]
    pub truncated: bool,
    /// Sent back as `cursors` for the next page. Empty once every read ran
    /// out.
    #[serde(default)]
    pub next_cursors: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestListStatsInput {
    pub refs: Vec<PullRequestRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestDiffStat {
    pub project_id: ProjectId,
    #[serde(default)]
    pub host: Option<String>,
    pub repository: String,
    pub number: u64,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestListStatsResult {
    pub stats: Vec<PullRequestDiffStat>,
}

/// Takes a [`PullRequestRef`] and returns a [`PullRequestDetail`].
pub const PULL_REQUESTS_DETAIL: &str = "pullRequests.detail";

/// A pull request as its detail panel shows it: the part of upstream's
/// `PullRequestDetail` tern reads.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestDetail {
    pub project_id: ProjectId,
    pub repository: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: PullRequestState,
    #[serde(default)]
    pub is_draft: bool,
    pub head_branch: String,
    pub base_branch: String,
    #[serde(default)]
    pub author: Option<PullRequestActor>,
    /// Markdown.
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
    #[serde(default)]
    pub changed_files: u64,
    #[serde(default)]
    pub mergeability: Mergeability,
    #[serde(default)]
    pub review_decision: Option<ReviewDecision>,
    #[serde(default)]
    pub labels: Vec<PullRequestLabel>,
    #[serde(default)]
    pub reviewers: Vec<PullRequestActor>,
    #[serde(default)]
    pub checks: Vec<crate::pull_request::PullRequestCheck>,
    /// ISO 8601.
    #[serde(default)]
    pub created_at: Option<String>,
    pub updated_at: String,
    #[serde(default)]
    pub merged_at: Option<String>,
    #[serde(default)]
    pub closed_at: Option<String>,
}
