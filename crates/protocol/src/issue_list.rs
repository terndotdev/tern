//! The issues of every project in the workspace, for the Issues page.
//!
//! Ported from `IssueListInput`, `IssueListResult` and `IssueListEntry` in
//! `upstream/packages/contracts/src/issue.ts`. tern reads GitHub's issues
//! only, so a tracker is always `github`. Only the fields tern reads or sends
//! are here.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::ProjectId;
use crate::pull_request_list::{ListProjectError, PullRequestActor, PullRequestLabel};
use crate::work_board::Milestone;

/// Takes an [`IssueListInput`] and returns an [`IssueListResult`].
pub const ISSUES_LIST: &str = "issues.list";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IssueListState {
    All,
    #[default]
    Open,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IssueInvolvement {
    #[default]
    All,
    Assigned,
    Authored,
    Mentioned,
}

/// Newest first by the named date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IssueListSort {
    #[default]
    Updated,
    Created,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueListInput {
    pub state: IssueListState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub involvement: Option<IssueInvolvement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    /// Projects left out of the listing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_project_ids: Vec<ProjectId>,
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
    /// Label names an issue must carry, every one of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// A login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<IssueListSort>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IssueStateCategory {
    Open,
    #[serde(other)]
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueState {
    pub category: IssueStateCategory,
    /// The tracker's own name for it, such as "Open".
    pub name: String,
    /// How a closed issue ended: `completed`, `not_planned` or `duplicate`.
    #[serde(default)]
    pub close_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueListEntry {
    pub tracker: String,
    pub host: String,
    /// `owner/name`.
    pub scope: String,
    /// The issue's number, as text.
    pub key: String,
    /// `#123`.
    pub display_key: String,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub author: Option<PullRequestActor>,
    pub state: IssueState,
    /// ISO 8601.
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub closed_at: Option<String>,
    #[serde(default)]
    pub assignees: Vec<PullRequestActor>,
    #[serde(default)]
    pub labels: Vec<PullRequestLabel>,
    #[serde(default)]
    pub comment_count: u64,
    /// tern's own: the milestone the issue is in. Upstream's issues carry
    /// none, and a server older than this field leaves it out.
    #[serde(default)]
    pub milestone: Option<Milestone>,
    pub project_id: ProjectId,
    pub project_title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueTrackerSummary {
    pub tracker: String,
    pub host: String,
    pub project_count: u64,
    pub configured: bool,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueListResult {
    /// The login the server reads each host as.
    #[serde(default)]
    pub viewers: BTreeMap<String, String>,
    #[serde(default)]
    pub trackers: Vec<IssueTrackerSummary>,
    /// Newest first by the requested sort.
    pub entries: Vec<IssueListEntry>,
    #[serde(default)]
    pub errors: Vec<ListProjectError>,
    #[serde(default)]
    pub next_cursors: BTreeMap<String, String>,
}

/// Takes an [`IssueRef`] and returns an [`IssueDetail`].
pub const ISSUES_DETAIL: &str = "issues.detail";

/// Names one issue to the server.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueRef {
    /// The project whose credential reads it.
    pub project_id: ProjectId,
    pub tracker: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// `owner/name`.
    pub scope: String,
    pub key: String,
}

/// An issue linked to a thread by hand or by its agent (`link_issue`): the part
/// of upstream's `ThreadIssueLink` tern reads.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadIssueLink {
    pub tracker: String,
    /// Such as `github.com`.
    pub host: String,
    /// `owner/name`.
    pub scope: String,
    /// The issue's number, as text.
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueComment {
    pub id: String,
    #[serde(default)]
    pub author: Option<PullRequestActor>,
    /// Markdown.
    #[serde(default)]
    pub body: String,
    pub created_at: String,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueLinkedPullRequest {
    pub repository: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: crate::pull_request::PullRequestState,
    #[serde(default)]
    pub is_draft: bool,
}

/// An issue as its detail panel shows it: the part of upstream's
/// `IssueDetail` tern reads.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueDetail {
    #[serde(flatten)]
    pub summary: IssueListEntry,
    /// Markdown.
    #[serde(default)]
    pub body: String,
    /// The latest comments, oldest first.
    #[serde(default)]
    pub comments: Vec<IssueComment>,
    #[serde(default)]
    pub linked_pull_requests: Vec<IssueLinkedPullRequest>,
}
