//! Fake pull requests, issues and threads for the pages' example, the tests,
//! and a debug build run with `TERN_FAKE_LISTINGS` set, which shows them in
//! place of the server's. Behind the `testing` feature, or in a debug build.

use tern_protocol::ids::ProjectId;
use tern_protocol::ids::RuntimeRequestId;
use tern_protocol::issue_list::{
    IssueComment, IssueLinkedPullRequest, IssueListEntry, IssueState, IssueTrackerSummary,
};
use tern_protocol::issue_list::{
    IssueDetail, IssueInvolvement, IssueListInput, IssueListResult, IssueListState,
    IssueStateCategory, ThreadIssueLink,
};
use tern_protocol::pull_request::PullRequestState;
use tern_protocol::pull_request::{
    CheckStatus, ChecksState, PullRequestCheck, ReviewDecision, ThreadPullRequestLink,
};
use tern_protocol::pull_request_list::{
    Mergeability, PullRequestActor, PullRequestDiffStat, PullRequestLabel,
    PullRequestProviderSummary,
};
use tern_protocol::pull_request_list::{
    PullRequestDetail, PullRequestInvolvement, PullRequestListEntry, PullRequestListInput,
    PullRequestListResult, PullRequestListState, PullRequestListStatsResult,
};
use tern_protocol::shell::{PendingRuntimeRequestSummary, ShellThreadStatus, ThreadShell};
use tern_protocol::work_board::Milestone;

/// The account the fake listings are read as.
pub const VIEWER: &str = "octocat";

/// Public GitHub pictures for the fake issues' people: the Octocat's and
/// the GitHub organization's.
const OCTOCAT_AVATAR: &str = "https://avatars.githubusercontent.com/u/583231?v=4";
const GITHUB_AVATAR: &str = "https://avatars.githubusercontent.com/u/9919?v=4";
/// A picture that never loads (`.invalid` never resolves), so the fake
/// issues show the initial in its place.
const FAILING_AVATAR: &str = "https://avatars.invalid/u/1?v=4";

fn label(name: &str, color: &str) -> PullRequestLabel {
    PullRequestLabel {
        name: name.into(),
        color: Some(color.into()),
        description: None,
    }
}
fn actor(login: &str) -> PullRequestActor {
    PullRequestActor {
        login: login.into(),
        name: None,
        avatar_url: None,
    }
}
fn dana() -> PullRequestActor {
    PullRequestActor {
        name: Some("Dana Kim".into()),
        avatar_url: Some(GITHUB_AVATAR.into()),
        ..actor("dana")
    }
}
fn pull(
    number: u64,
    (id, project_title, repository): (&str, &str, &str),
    title: &str,
    author: &str,
    created: &str,
    updated: &str,
    checks: ChecksState,
) -> PullRequestListEntry {
    PullRequestListEntry {
        provider: "github".into(),
        host: "github.com".into(),
        project_id: ProjectId(id.into()),
        project_title: project_title.into(),
        repository: repository.into(),
        number,
        title: title.into(),
        url: format!("https://github.com/{repository}/pull/{number}"),
        author: Some(actor(author)),
        head_branch: format!("feat/{number}"),
        base_branch: "main".into(),
        state: PullRequestState::Open,
        is_draft: false,
        mergeability: Mergeability::Mergeable,
        additions: 0,
        deletions: 0,
        created_at: created.into(),
        updated_at: updated.into(),
        viewer_review_requested: false,
        labels: vec![],
        review_decision: None,
        checks_state: Some(checks),
    }
}

const TERN: (&str, &str, &str) = ("tern", "tern", "terndotdev/tern");
const DEMO: (&str, &str, &str) = ("demo", "demo", "acme/demo");

/// Five pull requests of two projects: two of the viewer's, one waiting on
/// their review, and two of others', one merged.
pub fn pull_requests() -> PullRequestListResult {
    let entries = vec![
        PullRequestListEntry {
            head_branch: "feat/github-labels-640".into(),
            review_decision: Some(ReviewDecision::ReviewRequired),
            labels: vec![label("ui", "1d76db")],
            ..pull(
                640,
                TERN,
                "Draw GitHub issue labels as GitHub label pills",
                VIEWER,
                "2026-12-10T01:00:00Z",
                "2026-12-11T09:00:00Z",
                ChecksState::Passing,
            )
        },
        PullRequestListEntry {
            review_decision: Some(ReviewDecision::Approved),
            viewer_review_requested: true,
            labels: vec![label("server", "5319e7"), label("enhancement", "a2eeef")],
            ..pull(
                633,
                TERN,
                "Support side chats in own mode",
                "alice",
                "2026-12-09T01:00:00Z",
                "2026-12-11T08:00:00Z",
                ChecksState::Passing,
            )
        },
        PullRequestListEntry {
            is_draft: true,
            labels: vec![label("bug", "d73a4a")],
            ..pull(
                41,
                DEMO,
                "Retry flaky uploads",
                "bob",
                "2026-12-11T01:00:00Z",
                "2026-12-10T12:00:00Z",
                ChecksState::Pending,
            )
        },
        PullRequestListEntry {
            review_decision: Some(ReviewDecision::ChangesRequested),
            mergeability: Mergeability::Conflicting,
            ..pull(
                612,
                TERN,
                "Split the bridge into Rust crates",
                VIEWER,
                "2026-12-05T01:00:00Z",
                "2026-12-09T10:00:00Z",
                ChecksState::Failing,
            )
        },
        PullRequestListEntry {
            review_decision: Some(ReviewDecision::Approved),
            state: PullRequestState::Merged,
            ..pull(
                598,
                TERN,
                "Read the work board's issues live",
                "carol",
                "2026-12-01T01:00:00Z",
                "2026-12-08T10:00:00Z",
                ChecksState::Passing,
            )
        },
    ];
    PullRequestListResult {
        viewers: [("github.com".into(), VIEWER.into())].into(),
        providers: vec![PullRequestProviderSummary {
            host: "github.com".into(),
            kind: "github".into(),
            project_count: 2,
            project_ids: vec![ProjectId("tern".into()), ProjectId("demo".into())],
            configured: true,
            detail: None,
        }],
        entries,
        errors: vec![],
        truncated: true,
        next_cursors: [("github.com 0".into(), "Y3Vyc29yOjU=".into())].into(),
    }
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
    let stats = rows
        .iter()
        .filter_map(|(number, additions, deletions)| {
            let entry = listed
                .entries
                .iter()
                .find(|entry| entry.number == *number)?;
            Some(PullRequestDiffStat {
                project_id: entry.project_id.clone(),
                host: Some(entry.host.clone()),
                repository: entry.repository.clone(),
                number: *number,
                additions: *additions,
                deletions: *deletions,
            })
        })
        .collect();
    PullRequestListStatsResult { stats }
}

/// The detail of a fake pull request, in the state, review and mergeability
/// its row shows.
pub fn pull_request_detail(entry: &PullRequestListEntry) -> PullRequestDetail {
    let check = |name: &str, status| PullRequestCheck {
        name: name.into(),
        status,
        description: None,
        url: None,
        required: None,
        placeholder: None,
    };
    PullRequestDetail{project_id:entry.project_id.clone(),repository:entry.repository.clone(),number:entry.number,title:entry.title.clone(),url:entry.url.clone(),state:entry.state,is_draft:entry.is_draft,head_branch:entry.head_branch.clone(),base_branch:entry.base_branch.clone(),author:entry.author.clone(),body:"## Summary\n\nDraws each label in its GitHub color, with text that stays readable in light and dark.\n\n- Sidebar issue rows\n- The wide board\n\nCloses #636".into(),additions:412,deletions:87,changed_files:9,mergeability:entry.mergeability,review_decision:entry.review_decision,labels:entry.labels.clone(),reviewers:vec![dana(),actor("alice")],checks:vec![check("check",CheckStatus::Success),check("macos",CheckStatus::Pending)],created_at:Some(entry.created_at.clone()),updated_at:entry.updated_at.clone(),merged_at:None,closed_at:None}
}

fn issue(
    number: u64,
    (id, project_title, repository): (&str, &str, &str),
    title: &str,
    created: &str,
    updated: &str,
) -> IssueListEntry {
    IssueListEntry {
        tracker: "github".into(),
        host: "github.com".into(),
        scope: repository.into(),
        key: number.to_string(),
        display_key: format!("#{number}"),
        title: title.into(),
        url: format!("https://github.com/{repository}/issues/{number}"),
        author: Some(dana()),
        state: IssueState {
            category: IssueStateCategory::Open,
            name: "Open".into(),
            close_reason: None,
        },
        created_at: created.into(),
        updated_at: updated.into(),
        closed_at: None,
        assignees: vec![],
        labels: vec![],
        comment_count: 0,
        milestone: None,
        project_id: ProjectId(id.into()),
        project_title: project_title.into(),
    }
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
    let viewer = PullRequestActor {
        name: Some("The Octocat".into()),
        avatar_url: Some(OCTOCAT_AVATAR.into()),
        ..actor(VIEWER)
    };
    let lee = PullRequestActor {
        avatar_url: Some(FAILING_AVATAR.into()),
        ..actor("lee")
    };
    let entries = vec![
        IssueListEntry {
            assignees: vec![viewer.clone(), dana(), lee.clone(), actor("sam")],
            comment_count: 3,
            milestone: Some(Milestone {
                number: 4,
                title: "1.20261212.0".into(),
                due_on: Some("2026-12-12T00:00:00Z".into()),
                open_issues: None,
                closed_issues: None,
            }),
            labels: vec![
                label("app", "0e8a16"),
                label("enhancement", "a2eeef"),
                label("feature", "fbca04"),
            ],
            ..issue(
                636,
                TERN,
                "Add workspace-wide Pull Requests and Issues pages",
                "2026-12-10T00:00:00Z",
                "2026-12-11T09:30:00Z",
            )
        },
        IssueListEntry {
            author: Some(lee),
            assignees: vec![dana()],
            comment_count: 1,
            milestone: Some(Milestone {
                number: 2,
                title: "Backlog".into(),
                due_on: None,
                open_issues: None,
                closed_issues: None,
            }),
            labels: vec![label("bug", "d73a4a")],
            ..issue(
                620,
                TERN,
                "Scroll jumps when a long answer streams in",
                "2026-12-08T00:00:00Z",
                "2026-12-10T15:00:00Z",
            )
        },
        IssueListEntry {
            author: Some(viewer),
            labels: vec![label("documentation", "0075ca")],
            ..issue(
                590,
                TERN,
                "Document the merge queue",
                "2026-12-02T00:00:00Z",
                "2026-12-04T15:00:00Z",
            )
        },
        IssueListEntry {
            // The author deleted their account.
            author: None,
            labels: vec![label("bug", "d73a4a")],
            ..issue(
                7,
                DEMO,
                "Uploads fail on slow networks",
                "2026-12-11T00:00:00Z",
                "2026-12-11T01:00:00Z",
            )
        },
    ];
    IssueListResult {
        viewers: [("github.com".into(), VIEWER.into())].into(),
        trackers: vec![IssueTrackerSummary {
            tracker: "github".into(),
            host: "github.com".into(),
            project_count: 2,
            configured: true,
            detail: None,
        }],
        entries,
        errors: vec![],
        next_cursors: Default::default(),
    }
}

/// The detail of a fake issue.
pub fn issue_detail(key: &str) -> Option<IssueDetail> {
    let entry = issues()
        .entries
        .into_iter()
        .find(|entry| entry.key == key)?;
    // The detail response only carries logins for these people.
    let mut summary = entry;
    summary.author = summary.author.map(|a| actor(&a.login));
    summary.assignees = summary.assignees.iter().map(|a| actor(&a.login)).collect();
    Some(IssueDetail{summary,body:"Upstream has workspace-wide Pull Requests and Issues pages. tern lists them per project only.\n\nAdd both pages, reachable from the sidebar and the command palette.".into(),comments:vec![IssueComment{id:"c1".into(),author:Some(actor("alice")),body:"The server half can land first.".into(),created_at:"2026-12-10T12:00:00Z".into(),url:None}],linked_pull_requests:vec![IssueLinkedPullRequest{repository:"terndotdev/tern".into(),number:640,title:"Draw GitHub issue labels as GitHub label pills".into(),url:"https://github.com/terndotdev/tern/pull/640".into(),state:PullRequestState::Open,is_draft:false}]})
}

/// The link of a thread to a fake issue.
pub fn issue_link(entry: &IssueListEntry) -> ThreadIssueLink {
    ThreadIssueLink {
        tracker: entry.tracker.clone(),
        host: entry.host.clone(),
        scope: entry.scope.clone(),
        key: entry.key.clone(),
    }
}

/// Threads of the fake project tern, each in the agent state its row shows:
/// one linked to pull request 640 and running, one on its branch waiting on an
/// approval, one whose title names issue 636 stopped on a usage limit, one
/// archived (with an approval the row never shows), one naming issue 620 that
/// failed, one on pull request 612's branch that failed, one linked to pull
/// request 633 and running, one naming issue 590 that finished, and one linked
/// to the other project's issue 7 and running.
pub fn threads() -> Vec<ThreadShell> {
    let thread = |id, title, updated: &str| ThreadShell {
        updated_at: updated.into(),
        ..tern_core::testing::thread(id, "tern", title, "2026-12-01T00:00:00.000Z")
    };
    let link = |number: u64| ThreadPullRequestLink {
        host: "github.com".into(),
        repository: "terndotdev/tern".into(),
        number,
        url: format!("https://github.com/terndotdev/tern/pull/{number}"),
        source: "agent".into(),
        linked_at: "2026-12-01T00:00:00.000Z".into(),
        snapshot: None,
    };
    let approval = || PendingRuntimeRequestSummary {
        id: RuntimeRequestId("r".into()),
        kind: "command".into(),
        created_at: "2026-12-11T00:00:00.000Z".into(),
    };
    vec![
        ThreadShell {
            status: ShellThreadStatus::Running,
            pull_requests: vec![link(640)],
            ..thread("t-linked", "Labels as pills", "2026-12-10T00:00:00.000Z")
        },
        ThreadShell {
            status: ShellThreadStatus::Waiting,
            pending_runtime_request: Some(approval()),
            branch: Some("feat/github-labels-640".into()),
            ..thread("t-branch", "Label colors", "2026-12-11T00:00:00.000Z")
        },
        ThreadShell {
            status: ShellThreadStatus::Failed,
            last_error_class: Some("usage_limit".into()),
            ..thread(
                "t-title",
                "Resolve #636: workspace pages",
                "2026-12-10T12:00:00.000Z",
            )
        },
        ThreadShell {
            archived_at: Some("2026-12-11T11:00:00.000Z".into()),
            pending_runtime_request: Some(approval()),
            pull_requests: vec![link(640)],
            ..thread("t-archived", "Old try at #636", "2026-12-11T10:00:00.000Z")
        },
        ThreadShell {
            status: ShellThreadStatus::Failed,
            last_error_class: Some("provider_error".into()),
            ..thread("t-failed", "Resolve #620", "2026-12-09T00:00:00.000Z")
        },
        ThreadShell {
            status: ShellThreadStatus::Failed,
            branch: Some("feat/612".into()),
            ..thread("t-bridge", "Split the bridge", "2026-12-09T10:00:00.000Z")
        },
        ThreadShell {
            status: ShellThreadStatus::Running,
            pull_requests: vec![link(633)],
            ..thread("t-side", "Side chats", "2026-12-11T08:00:00.000Z")
        },
        ThreadShell {
            status: ShellThreadStatus::Completed,
            ..thread("t-done", "Resolve #590", "2026-12-08T00:00:00.000Z")
        },
        ThreadShell {
            status: ShellThreadStatus::Running,
            issues: issues()
                .entries
                .iter()
                .filter(|entry| entry.key == "7")
                .map(issue_link)
                .collect(),
            ..thread("t-issue", "Retry slow uploads", "2026-12-11T09:00:00.000Z")
        },
    ]
}
