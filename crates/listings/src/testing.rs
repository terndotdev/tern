//! Fake pull requests, issues and threads for the pages' example, the tests,
//! and a debug build run with `TERN_FAKE_LISTINGS` set, which shows them in
//! place of the server's. Behind the `testing` feature, or in a debug build.

use serde_json::{Value, json};
use tern_protocol::issue_list::{
    IssueDetail, IssueInvolvement, IssueListInput, IssueListResult, IssueListState,
    IssueStateCategory,
};
use tern_protocol::pull_request::PullRequestState;
use tern_protocol::pull_request_list::{
    PullRequestDetail, PullRequestInvolvement, PullRequestListEntry, PullRequestListInput,
    PullRequestListResult, PullRequestListState, PullRequestListStatsResult,
};
use tern_protocol::shell::ThreadShell;

/// The account the fake listings are read as.
pub const VIEWER: &str = "octocat";

/// Public GitHub pictures for the fake issues' people: the Octocat's and
/// the GitHub organization's.
const OCTOCAT_AVATAR: &str = "https://avatars.githubusercontent.com/u/583231?v=4";
const GITHUB_AVATAR: &str = "https://avatars.githubusercontent.com/u/9919?v=4";
/// A picture that never loads (`.invalid` never resolves), so the fake
/// issues show the initial in its place.
const FAILING_AVATAR: &str = "https://avatars.invalid/u/1?v=4";

fn label(name: &str, color: &str) -> Value {
    json!({"name": name, "color": color})
}

fn pull(
    number: u64,
    project: (&str, &str, &str),
    title: &str,
    author: &str,
    extra: Value,
) -> Value {
    let (id, project_title, repository) = project;
    let mut base = json!({
        "provider": "github", "host": "github.com",
        "projectId": id, "projectTitle": project_title, "repository": repository,
        "number": number, "title": title,
        "url": format!("https://github.com/{repository}/pull/{number}"),
        "author": {"login": author, "name": null, "avatarUrl": null},
        "headBranch": format!("feat/{number}"), "baseBranch": "main",
        "state": "open", "isDraft": false, "mergeability": "mergeable",
        "additions": 0, "deletions": 0,
        "createdAt": "2026-12-01T00:00:00Z", "updatedAt": "2026-12-01T00:00:00Z",
        "viewerReviewRequested": false, "labels": [],
    });
    if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
        base.extend(extra);
    }
    base
}

const TERN: (&str, &str, &str) = ("tern", "tern", "terndotdev/tern");
const DEMO: (&str, &str, &str) = ("demo", "demo", "acme/demo");

/// Five pull requests of two projects: two of the viewer's, one waiting on
/// their review, and two of others', one merged.
pub fn pull_requests() -> PullRequestListResult {
    let entries = vec![
        pull(
            640,
            TERN,
            "Draw GitHub issue labels as GitHub label pills",
            VIEWER,
            json!({
                "headBranch": "feat/github-labels-640",
                "updatedAt": "2026-12-11T09:00:00Z", "createdAt": "2026-12-10T01:00:00Z",
                "checksState": "passing", "reviewDecision": "review-required",
                "labels": [label("ui", "1d76db")],
            }),
        ),
        pull(
            633,
            TERN,
            "Support side chats in own mode",
            "alice",
            json!({
                "updatedAt": "2026-12-11T08:00:00Z", "createdAt": "2026-12-09T01:00:00Z",
                "checksState": "passing", "reviewDecision": "approved",
                "viewerReviewRequested": true,
                "labels": [label("server", "5319e7"), label("enhancement", "a2eeef")],
            }),
        ),
        pull(
            41,
            DEMO,
            "Retry flaky uploads",
            "bob",
            json!({
                "updatedAt": "2026-12-10T12:00:00Z", "createdAt": "2026-12-11T01:00:00Z",
                "checksState": "pending", "isDraft": true,
                "labels": [label("bug", "d73a4a")],
            }),
        ),
        pull(
            612,
            TERN,
            "Split the bridge into Rust crates",
            VIEWER,
            json!({
                "updatedAt": "2026-12-09T10:00:00Z", "createdAt": "2026-12-05T01:00:00Z",
                "checksState": "failing", "mergeability": "conflicting",
                "reviewDecision": "changes-requested",
            }),
        ),
        pull(
            598,
            TERN,
            "Read the work board's issues live",
            "carol",
            json!({
                "updatedAt": "2026-12-08T10:00:00Z", "createdAt": "2026-12-01T01:00:00Z",
                "state": "merged", "checksState": "passing", "reviewDecision": "approved",
            }),
        ),
    ];
    serde_json::from_value(json!({
        "viewers": {"github.com": VIEWER},
        "providers": [{"host": "github.com", "kind": "github", "projectCount": 2,
            "projectIds": ["tern", "demo"], "configured": true}],
        "entries": entries,
        "errors": [],
        "truncated": true,
        "nextCursors": {"github.com 0": "Y3Vyc29yOjU="},
    }))
    .expect("fake pull requests read as the server's")
}

/// The fake pull requests a host would answer `input` with: those in its
/// state, involvement, project, labels and text, and nothing past the first
/// page.
pub fn pull_requests_for(input: &PullRequestListInput) -> PullRequestListResult {
    let mut result = pull_requests();
    let all = result.entries.len();
    if input.cursors.is_some() {
        result.entries.clear();
    }
    let text = input.query.as_deref().unwrap_or_default().to_lowercase();
    let labels = input
        .filters
        .as_ref()
        .map(|filters| filters.labels.clone())
        .unwrap_or_default();
    result.entries.retain(|entry| {
        let state = match input.state {
            PullRequestListState::All => true,
            PullRequestListState::Open => entry.state == PullRequestState::Open,
            PullRequestListState::Closed => entry.state == PullRequestState::Closed,
            PullRequestListState::Merged => entry.state == PullRequestState::Merged,
        };
        let involvement = match input.involvement.unwrap_or_default() {
            PullRequestInvolvement::All => true,
            PullRequestInvolvement::Reviewing => entry.viewer_review_requested,
            PullRequestInvolvement::Authored => entry
                .author
                .as_ref()
                .is_some_and(|author| author.login == VIEWER),
        };
        let project = input
            .project_id
            .as_ref()
            .is_none_or(|project| entry.project_id == *project);
        let labelled = labels.iter().all(|any| {
            any.iter().any(|name| {
                entry
                    .labels
                    .iter()
                    .any(|label| label.name.eq_ignore_ascii_case(name))
            })
        });
        state && involvement && project && labelled && entry.title.to_lowercase().contains(&text)
    });
    // Only the whole first page says there is more.
    if input.cursors.is_some() || result.entries.len() < all {
        result.truncated = false;
        result.next_cursors.clear();
    }
    result
}

/// Line counts for `(number, additions, deletions)` of the fake pull
/// requests.
pub fn stats(rows: &[(u64, u64, u64)]) -> PullRequestListStatsResult {
    let listed = pull_requests();
    let stats: Vec<Value> = rows
        .iter()
        .filter_map(|(number, additions, deletions)| {
            let entry = listed
                .entries
                .iter()
                .find(|entry| entry.number == *number)?;
            Some(json!({
                "projectId": entry.project_id, "host": entry.host,
                "repository": entry.repository, "number": number,
                "additions": additions, "deletions": deletions,
            }))
        })
        .collect();
    serde_json::from_value(json!({ "stats": stats })).expect("fake stats read as the server's")
}

/// The detail of a fake pull request, in the state, review and mergeability
/// its row shows.
pub fn pull_request_detail(entry: &PullRequestListEntry) -> PullRequestDetail {
    let detail: PullRequestDetail = serde_json::from_value(json!({
        "projectId": entry.project_id, "repository": entry.repository,
        "number": entry.number, "title": entry.title, "url": entry.url,
        "state": "open", "isDraft": entry.is_draft,
        "headBranch": entry.head_branch, "baseBranch": entry.base_branch,
        "author": entry.author,
        "body": "## Summary\n\nDraws each label in its GitHub color, with text that stays readable in light and dark.\n\n- Sidebar issue rows\n- The wide board\n\nCloses #636",
        "additions": 412, "deletions": 87, "changedFiles": 9,
        "mergeability": "mergeable", "reviewDecision": "review-required",
        "labels": entry.labels,
        "reviewers": [
            {"login": "dana", "name": "Dana Kim", "avatarUrl": GITHUB_AVATAR},
            {"login": "alice", "name": null, "avatarUrl": null},
        ],
        "checks": [
            {"name": "check", "status": "success", "description": null, "url": null},
            {"name": "macos", "status": "pending", "description": null, "url": null},
        ],
        "createdAt": entry.created_at, "updatedAt": entry.updated_at,
    }))
    .expect("a fake pull request detail reads as the server's");
    PullRequestDetail {
        state: entry.state,
        mergeability: entry.mergeability,
        review_decision: entry.review_decision,
        ..detail
    }
}

fn issue(
    number: u64,
    project: (&str, &str, &str),
    title: &str,
    created: &str,
    updated: &str,
    extra: Value,
) -> Value {
    let (id, project_title, repository) = project;
    let mut base = json!({
        "tracker": "github", "host": "github.com", "scope": repository,
        "key": number.to_string(), "displayKey": format!("#{number}"),
        "title": title,
        "url": format!("https://github.com/{repository}/issues/{number}"),
        "author": {"login": "dana", "name": "Dana Kim", "avatarUrl": GITHUB_AVATAR},
        "state": {"category": "open", "name": "Open"},
        "createdAt": created, "updatedAt": updated, "closedAt": null,
        "assignees": [], "labels": [], "commentCount": 0,
        "projectId": id, "projectTitle": project_title,
    });
    if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
        base.extend(extra);
    }
    base
}

/// The fake issues a host would answer `input` with: those in its state,
/// involvement, project, labels, assignee and text, and nothing past the
/// first page. Nobody is mentioned in them.
pub fn issues_for(input: &IssueListInput) -> IssueListResult {
    let mut result = issues();
    if input.cursors.is_some() {
        result.entries.clear();
    }
    let text = input.query.as_deref().unwrap_or_default().to_lowercase();
    let login = |name: &str| {
        if name == "@me" {
            VIEWER.to_owned()
        } else {
            name.to_owned()
        }
    };
    let assignee = input.assignee.as_deref().map(login);
    result.entries.retain(|entry| {
        let state = match input.state {
            IssueListState::All => true,
            IssueListState::Open => entry.state.category == IssueStateCategory::Open,
            IssueListState::Closed => entry.state.category == IssueStateCategory::Closed,
        };
        let assigned = |who: &str| entry.assignees.iter().any(|a| a.login == who);
        let involvement = match input.involvement.unwrap_or_default() {
            IssueInvolvement::All => true,
            IssueInvolvement::Assigned => assigned(VIEWER),
            IssueInvolvement::Authored => entry.author.as_ref().is_some_and(|a| a.login == VIEWER),
            IssueInvolvement::Mentioned => false,
        };
        let project = input
            .project_id
            .as_ref()
            .is_none_or(|project| entry.project_id == *project);
        let labelled = input.labels.iter().all(|name| {
            entry
                .labels
                .iter()
                .any(|label| label.name.eq_ignore_ascii_case(name))
        });
        let assignee = assignee.as_deref().is_none_or(assigned);
        state
            && involvement
            && project
            && labelled
            && assignee
            && entry.title.to_lowercase().contains(&text)
    });
    result.next_cursors.clear();
    result
}

/// Four open issues of two projects.
pub fn issues() -> IssueListResult {
    let entries = vec![
        issue(
            636,
            TERN,
            "Add workspace-wide Pull Requests and Issues pages",
            "2026-12-10T00:00:00Z",
            "2026-12-11T09:30:00Z",
            json!({
                "labels": [label("app", "0e8a16"), label("enhancement", "a2eeef"), label("feature", "fbca04")],
                "assignees": [
                    {"login": VIEWER, "name": "The Octocat", "avatarUrl": OCTOCAT_AVATAR},
                    {"login": "dana", "name": "Dana Kim", "avatarUrl": GITHUB_AVATAR},
                    {"login": "lee", "name": null, "avatarUrl": FAILING_AVATAR},
                    {"login": "sam", "name": null, "avatarUrl": null},
                ],
                "commentCount": 3,
                "milestone": {"number": 4, "title": "1.20261212.0", "dueOn": "2026-12-12T00:00:00Z"},
            }),
        ),
        issue(
            620,
            TERN,
            "Scroll jumps when a long answer streams in",
            "2026-12-08T00:00:00Z",
            "2026-12-10T15:00:00Z",
            json!({
                "author": {"login": "lee", "name": null, "avatarUrl": FAILING_AVATAR},
                "assignees": [{"login": "dana", "name": "Dana Kim", "avatarUrl": GITHUB_AVATAR}],
                "labels": [label("bug", "d73a4a")], "commentCount": 1,
                "milestone": {"number": 2, "title": "Backlog", "dueOn": null},
            }),
        ),
        issue(
            590,
            TERN,
            "Document the merge queue",
            "2026-12-02T00:00:00Z",
            "2026-12-04T15:00:00Z",
            json!({
                "author": {"login": VIEWER, "name": "The Octocat", "avatarUrl": OCTOCAT_AVATAR},
                "labels": [label("documentation", "0075ca")],
            }),
        ),
        issue(
            7,
            DEMO,
            "Uploads fail on slow networks",
            "2026-12-11T00:00:00Z",
            "2026-12-11T01:00:00Z",
            // Its author's account was deleted.
            json!({"author": null, "labels": [label("bug", "d73a4a")]}),
        ),
    ];
    serde_json::from_value(json!({
        "viewers": {"github.com": VIEWER},
        "trackers": [{"tracker": "github", "host": "github.com", "projectCount": 2, "configured": true}],
        "entries": entries,
        "errors": [],
        "nextCursors": {},
    }))
    .expect("fake issues read as the server's")
}

/// The detail of a fake issue.
pub fn issue_detail(key: &str) -> Option<IssueDetail> {
    let entry = issues()
        .entries
        .into_iter()
        .find(|entry| entry.key == key)?;
    let value = json!({
            "tracker": entry.tracker, "host": entry.host, "scope": entry.scope,
            "key": entry.key, "displayKey": entry.display_key, "title": entry.title,
            "url": entry.url, "author": entry.author.as_ref().map(|a| json!({"login": a.login})),
            "state": {"category": "open", "name": "Open"},
            "createdAt": entry.created_at, "updatedAt": entry.updated_at,
            "assignees": entry.assignees.iter().map(|a| json!({"login": a.login})).collect::<Vec<_>>(),
            "labels": entry.labels.iter().map(|l| json!({"name": l.name, "color": l.color})).collect::<Vec<_>>(),
            "commentCount": entry.comment_count,
            "milestone": entry.milestone.as_ref().map(|m| json!({"number": m.number, "title": m.title, "dueOn": m.due_on})),
            "projectId": entry.project_id, "projectTitle": entry.project_title,
            "body": "Upstream has workspace-wide Pull Requests and Issues pages. tern lists them per project only.\n\nAdd both pages, reachable from the sidebar and the command palette.",
            "comments": [{
                "id": "c1", "author": {"login": "alice"},
                "body": "The server half can land first.", "createdAt": "2026-12-10T12:00:00Z",
            }],
            "linkedPullRequests": [{
                "repository": "terndotdev/tern", "number": 640,
                "title": "Draw GitHub issue labels as GitHub label pills",
                "url": "https://github.com/terndotdev/tern/pull/640", "state": "open",
            }],
    });
    serde_json::from_value(value).ok()
}

fn merge(mut base: Value, extra: Value) -> Value {
    if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
        base.extend(extra);
    }
    base
}

/// Threads of the fake projects: one linked to pull request 640, one on its
/// branch, one whose title names issue 636, and one archived.
pub fn threads() -> Vec<ThreadShell> {
    let thread = |id: &str, title: &str, updated: &str, extra: Value| -> ThreadShell {
        let base = json!({
            "id": id, "projectId": "tern", "title": title,
            "modelSelection": {"instanceId": "codex", "model": "gpt-5"},
            "runtimeMode": "full-access", "interactionMode": "default",
            "lineage": {"relationshipToParent": null}, "status": "idle",
            "pendingRuntimeRequest": null, "latestVisibleMessage": null,
            "createdAt": "2026-12-01T00:00:00.000Z", "updatedAt": updated,
            "archivedAt": null, "deletedAt": null,
        });
        serde_json::from_value(merge(base, extra)).expect("a fake thread reads as the server's")
    };
    let link = |number: u64| {
        json!({
            "host": "github.com", "repository": "terndotdev/tern", "number": number,
            "url": format!("https://github.com/terndotdev/tern/pull/{number}"),
            "source": "agent", "linkedAt": "2026-12-01T00:00:00.000Z", "snapshot": null,
        })
    };
    vec![
        thread(
            "t-linked",
            "Labels as pills",
            "2026-12-10T00:00:00.000Z",
            json!({"pullRequests": [link(640)]}),
        ),
        thread(
            "t-branch",
            "Label colors",
            "2026-12-11T00:00:00.000Z",
            json!({"branch": "feat/github-labels-640"}),
        ),
        thread(
            "t-title",
            "Resolve #636: workspace pages",
            "2026-12-10T12:00:00.000Z",
            json!({}),
        ),
        thread(
            "t-archived",
            "Old try at #636",
            "2026-12-11T10:00:00.000Z",
            json!({"archivedAt": "2026-12-11T11:00:00.000Z", "pullRequests": [link(640)]}),
        ),
    ]
}
