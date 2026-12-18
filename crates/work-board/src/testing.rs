//! Fake threads, issues and pull requests for the board's example, and for a
//! debug build run with `TERN_FAKE_WORK_BOARD` set, which shows them in
//! place of the server's. Behind the `testing` feature, or in a debug build.

use jiff::{Timestamp, ToSpan as _};
#[cfg(test)]
use serde_json::{Value, json};
use tern_protocol::ids::{ProjectId, RunId, RuntimeRequestId};
use tern_protocol::pull_request::{
    ChecksState, PullRequestSnapshot, PullRequestState, ReviewDecision, ThreadPullRequestLink,
};
use tern_protocol::pull_request_list::{
    Mergeability, PullRequestActor, PullRequestLabel, PullRequestListEntry, PullRequestListResult,
    PullRequestProviderSummary,
};
use tern_protocol::shell::ThreadShell;
use tern_protocol::shell::{PendingRuntimeRequestSummary, ShellThreadStatus};
use tern_protocol::work_board::{Issue, IssueLabel, IssuePullRequest, Milestone, WorkBoardIssues};

/// The project the fake threads belong to.
pub const PROJECT: &str = "tern";

/// A thread of [`PROJECT`] in each state the board shows, around `now`,
/// some of them on the fake [`issues`] and [`pull_requests`].
pub fn threads(now: Timestamp) -> Vec<ThreadShell> {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    use ChecksState::{Failing, Passing, Pending};
    use PullRequestState::{Merged, Open};
    let ran = |id, title, minutes| ThreadShell {
        status: ShellThreadStatus::Completed,
        latest_run_id: Some(RunId("run-1".into())),
        latest_run_completed_at: Some(iso(minutes)),
        updated_at: iso(minutes),
        ..tern_core::testing::thread(id, PROJECT, title, "2026-11-29T00:00:00.000Z")
    };
    vec![
        ThreadShell {
            status: ShellThreadStatus::Running,
            latest_run_started_at: Some(iso(-12)),
            ..ran("board-working", "Port the git service to Rust", -2)
        },
        ThreadShell {
            branch: Some("feat/work-board".into()),
            worktree_path: Some("/Users/me/.t3/worktrees/tern/feat-work-board".into()),
            pull_requests: vec![link(203, Open, Pending, None)],
            ..ran("board-ci", "Show the work board in the sidebar", -4)
        },
        ThreadShell {
            pull_requests: vec![link(198, Open, Passing, None)],
            ..ran("board-review", "Serve settings in own mode", -9)
        },
        ThreadShell {
            pull_requests: vec![link(204, Open, Passing, Some(true))],
            ..ran("board-merge", "Show pull requests waiting to merge", -7)
        },
        ThreadShell {
            status: ShellThreadStatus::Failed,
            last_error: Some("You've hit your usage limit.".into()),
            last_error_class: Some("usage_limit".into()),
            branch: Some("feat/185-mcp-settings".into()),
            ..ran("board-limit", "Record new protocol fixtures", -15)
        },
        ThreadShell {
            pull_requests: vec![link(196, Open, Failing, None)],
            ..ran("board-failed", "Fix the list's scroll jump", -21)
        },
        ThreadShell {
            status: ShellThreadStatus::Running,
            pending_runtime_request: Some(PendingRuntimeRequestSummary {
                id: RuntimeRequestId("request-1".into()),
                kind: "user_input".into(),
                created_at: iso(-1),
            }),
            pull_requests: vec![link(212, Open, Pending, None)],
            ..ran("board-input", "Split the composer's menu", -1)
        },
        ThreadShell {
            status: ShellThreadStatus::Failed,
            last_error: Some("The provider stopped the turn.".into()),
            last_error_class: Some("provider_error".into()),
            pull_requests: vec![link(214, Open, Passing, None)],
            ..ran("board-agent-failed", "Trim the device panel's toolbar", -11)
        },
        ThreadShell {
            pull_requests: vec![link(197, Merged, Passing, None)],
            ..ran("board-done", "Verify upgrade credentials in Rust", -40)
        },
    ]
}

fn link(
    number: u64,
    state: PullRequestState,
    checks: ChecksState,
    auto_merge_enabled: Option<bool>,
) -> ThreadPullRequestLink {
    ThreadPullRequestLink {
        host: "github.com".into(),
        repository: "example/tern".into(),
        number,
        url: format!("https://github.com/example/tern/pull/{number}"),
        source: "agent".into(),
        linked_at: "2026-12-01T00:00:00.000Z".into(),
        snapshot: Some(PullRequestSnapshot {
            state,
            title: "A pull request".into(),
            head_branch: "feat/a".into(),
            base_branch: "main".into(),
            is_draft: false,
            updated_at: Some("2026-12-01T00:00:00.000Z".into()),
            checks_state: Some(checks),
            auto_merge_enabled,
            review_decision: None,
            additions: None,
            deletions: None,
            changed_files: None,
        }),
    }
}

/// The open issues of [`PROJECT`]'s repository, in three groups, some
/// matched to [`threads`]: by a pull request, by a title, by a branch.
pub fn issues() -> WorkBoardIssues {
    let url = "https://github.com/example/tern";
    let issue = |number, title: &str, milestone| Issue {
        number,
        title: title.to_owned(),
        url: format!("{url}/issues/{number}"),
        labels: Vec::new(),
        milestone,
        assignees: Vec::new(),
        updated_at: None,
        pull_requests: Vec::new(),
    };
    let label = |name: &str, color: &str| IssueLabel {
        name: name.to_owned(),
        color: Some(color.to_owned()),
    };
    let pull_request = |number| IssuePullRequest {
        number,
        url: format!("{url}/pull/{number}"),
        state: PullRequestState::Open,
    };
    let release = Milestone {
        number: 1,
        title: "1.20261212.0".to_owned(),
        due_on: Some("2026-12-12T00:00:00Z".to_owned()),
        open_issues: Some(3),
        closed_issues: Some(9),
    };
    let next = Milestone {
        number: 2,
        title: "1.20261219.0".to_owned(),
        due_on: None,
        open_issues: Some(2),
        closed_issues: Some(1),
    };

    WorkBoardIssues {
        repository: "example/tern".to_owned(),
        url: url.to_owned(),
        viewer: Some("me".to_owned()),
        issues: vec![
            Issue {
                labels: vec![label("app", "1d76db"), label("feat", "0e8a16")],
                assignees: vec!["me".to_owned()],
                pull_requests: vec![pull_request(203)],
                ..issue(
                    180,
                    "Show the work board in the sidebar",
                    Some(release.clone()),
                )
            },
            Issue {
                labels: vec![label("server", "5319e7")],
                assignees: vec!["me".to_owned()],
                pull_requests: vec![pull_request(198)],
                ..issue(181, "Serve settings in own mode", Some(release.clone()))
            },
            Issue {
                labels: vec![
                    label("app", "1d76db"),
                    label("feat", "0e8a16"),
                    label("ui", "fbca04"),
                ],
                ..issue(185, "MCP servers and skills settings", Some(release))
            },
            Issue {
                labels: vec![label("bug", "d73a4a")],
                assignees: vec!["someone".to_owned()],
                ..issue(
                    190,
                    "Scheduled tasks run on time after sleep",
                    Some(next.clone()),
                )
            },
            Issue {
                labels: vec![label("server", "5319e7")],
                pull_requests: vec![pull_request(210)],
                ..issue(192, "Port orchestration's read path", Some(next))
            },
            issue(170, "Web client spike", None),
        ],
        truncated: false,
    }
}

/// The open pull requests of [`PROJECT`]'s repository, the one updated last
/// first, as `pullRequests.list` sends them: some of [`threads`]', one that
/// closes an issue of [`issues`] with no thread on it, and drafts.
pub fn pull_requests() -> PullRequestListResult {
    let entry = |number: u64, title: &str, minutes: i64| PullRequestListEntry {
        provider: "github".to_owned(),
        host: "github.com".to_owned(),
        project_id: ProjectId(PROJECT.to_owned()),
        project_title: PROJECT.to_owned(),
        repository: "example/tern".to_owned(),
        number,
        title: title.to_owned(),
        url: format!("https://github.com/example/tern/pull/{number}"),
        author: Some(PullRequestActor {
            login: "me".to_owned(),
            name: None,
            avatar_url: None,
        }),
        head_branch: "feat/a".to_owned(),
        base_branch: "main".to_owned(),
        state: PullRequestState::Open,
        is_draft: false,
        mergeability: Mergeability::Mergeable,
        additions: 0,
        deletions: 0,
        created_at: "2026-12-01T00:00:00.000Z".to_owned(),
        updated_at: format!("2026-12-01T00:{:02}:00.000Z", 59 - minutes),
        viewer_review_requested: false,
        labels: Vec::new(),
        review_decision: Some(ReviewDecision::ReviewRequired),
        checks_state: Some(ChecksState::Passing),
    };
    let label = |name: &str, color: &str| PullRequestLabel {
        name: name.to_owned(),
        color: Some(color.to_owned()),
        description: None,
    };
    PullRequestListResult {
        viewers: [("github.com".to_owned(), "me".to_owned())].into(),
        providers: vec![PullRequestProviderSummary {
            host: "github.com".to_owned(),
            kind: "github".to_owned(),
            project_count: 1,
            project_ids: vec![ProjectId(PROJECT.to_owned())],
            configured: true,
            detail: None,
        }],
        entries: vec![
            PullRequestListEntry {
                checks_state: Some(ChecksState::Pending),
                review_decision: None,
                ..entry(212, "refactor(composer-view): split the composer's menu", 1)
            },
            PullRequestListEntry {
                checks_state: Some(ChecksState::Pending),
                labels: vec![label("app", "1d76db"), label("feat", "0e8a16")],
                ..entry(203, "feat(app): show the work board in the sidebar", 4)
            },
            PullRequestListEntry {
                review_decision: Some(ReviewDecision::Approved),
                ..entry(204, "feat(app): show pull requests waiting to merge", 7)
            },
            PullRequestListEntry {
                labels: vec![label("server", "5319e7")],
                ..entry(198, "feat(server): serve settings in own mode", 9)
            },
            PullRequestListEntry {
                labels: vec![label("ui", "fbca04")],
                ..entry(
                    214,
                    "fix(devices-view): trim the device panel's toolbar",
                    11,
                )
            },
            PullRequestListEntry {
                is_draft: true,
                checks_state: None,
                review_decision: None,
                author: Some(PullRequestActor {
                    login: "someone".to_owned(),
                    name: None,
                    avatar_url: None,
                }),
                labels: vec![label("server", "5319e7")],
                ..entry(210, "feat(server): port orchestration's read path", 12)
            },
            PullRequestListEntry {
                checks_state: Some(ChecksState::Failing),
                review_decision: Some(ReviewDecision::ChangesRequested),
                labels: vec![label("bug", "d73a4a")],
                ..entry(196, "fix(app): keep the list's scroll in place", 21)
            },
            PullRequestListEntry {
                is_draft: true,
                checks_state: Some(ChecksState::Pending),
                review_decision: None,
                ..entry(211, "chore(ci): split the bundle job", 30)
            },
        ],
        errors: Vec::new(),
        truncated: false,
        next_cursors: Default::default(),
    }
}

/// A pull request link in `state` (`open`, `merged` or `closed`), its checks
/// `checks` (`pending`, `passing` or `failing`) when given.
#[cfg(test)]
pub fn pull_request(number: u64, state: &str, checks: Option<&str>) -> Value {
    json!({
        "host": "github.com",
        "repository": "example/tern",
        "number": number,
        "url": format!("https://github.com/example/tern/pull/{number}"),
        "source": "agent",
        "linkedAt": "2026-12-01T00:00:00.000Z",
        "snapshot": {
            "state": state,
            "title": "A pull request",
            "headBranch": "feat/a",
            "baseBranch": "main",
            "isDraft": false,
            "updatedAt": "2026-12-01T00:00:00.000Z",
            "checksState": checks,
        },
    })
}

#[cfg(test)]
pub(crate) fn auto_merge_pull_request(number: u64) -> Value {
    let mut link = pull_request(number, "open", Some("passing"));
    link["snapshot"]["autoMergeEnabled"] = json!(true);
    link
}

/// A thread as the server sends it, with `extra`'s fields over the base.
#[cfg(test)]
pub fn thread(id: &str, project: &str, title: &str, extra: Value) -> ThreadShell {
    let mut base = json!({
        "id": id, "projectId": project, "title": title,
        "modelSelection": {"instanceId": "codex", "model": "gpt-5"},
        "runtimeMode": "full-access", "interactionMode": "default",
        "lineage": {"relationshipToParent": null}, "status": "idle",
        "pendingRuntimeRequest": null, "latestVisibleMessage": null,
        "createdAt": "2026-11-29T00:00:00.000Z", "updatedAt": "2026-11-29T00:00:00.000Z",
        "archivedAt": null, "deletedAt": null,
    });
    if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
        base.extend(extra);
    }
    serde_json::from_value(base).expect("a fake thread reads as the server's")
}
