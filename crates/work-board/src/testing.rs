//! Fake threads and issues for the board's example, and for a debug build
//! run with `TERN_FAKE_WORK_BOARD` set, which shows them in place of the
//! server's. Behind the `testing` feature, or in a debug build.

use jiff::{Timestamp, ToSpan as _};
use serde_json::{Value, json};
use tern_protocol::shell::ThreadShell;
use tern_protocol::work_board::WorkBoardIssues;

/// The project the fake threads belong to.
pub const PROJECT: &str = "tern";

/// A thread of [`PROJECT`] in each state the board shows, around `now`.
pub fn threads(now: Timestamp) -> Vec<ThreadShell> {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    let ran = |minutes: i64, extra: Value| {
        let mut base = json!({
            "status": "completed",
            "latestRunId": "run-1",
            "latestRunCompletedAt": iso(minutes),
            "updatedAt": iso(minutes),
        });
        if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
            base.extend(extra);
        }
        base
    };
    vec![
        thread(
            "board-working",
            PROJECT,
            "Port the git service to Rust",
            ran(
                -2,
                json!({"status": "running", "latestRunStartedAt": iso(-12)}),
            ),
        ),
        thread(
            "board-ci",
            PROJECT,
            "Show the work board in the sidebar",
            ran(
                -4,
                json!({
                    "branch": "feat/work-board",
                    "worktreePath": "/Users/me/.t3/worktrees/tern/feat-work-board",
                    "pullRequests": [pull_request(203, "open", Some("pending"))],
                }),
            ),
        ),
        thread(
            "board-review",
            PROJECT,
            "Serve settings in own mode",
            ran(
                -9,
                json!({"pullRequests": [pull_request(198, "open", Some("passing"))]}),
            ),
        ),
        thread(
            "board-merge",
            PROJECT,
            "Show pull requests waiting to merge",
            ran(-7, json!({"pullRequests": [auto_merge_pull_request(204)]})),
        ),
        thread(
            "board-limit",
            PROJECT,
            "Record new protocol fixtures",
            ran(
                -15,
                json!({
                    "status": "failed",
                    "lastError": "You've hit your usage limit.",
                    "lastErrorClass": "usage_limit",
                    "branch": "feat/185-mcp-settings",
                }),
            ),
        ),
        thread(
            "board-failed",
            PROJECT,
            "Fix the list's scroll jump",
            ran(
                -21,
                json!({"pullRequests": [pull_request(196, "open", Some("failing"))]}),
            ),
        ),
        thread(
            "board-input",
            PROJECT,
            "Split the composer's menu",
            ran(
                -1,
                json!({
                    "status": "running",
                    "pendingRuntimeRequest": {"id": "request-1", "kind": "user_input", "createdAt": iso(-1)},
                }),
            ),
        ),
        thread(
            "board-done",
            PROJECT,
            "Verify upgrade credentials in Rust",
            ran(
                -40,
                json!({"pullRequests": [pull_request(197, "merged", Some("passing"))]}),
            ),
        ),
    ]
}

/// The open issues of [`PROJECT`]'s repository, in three groups, some
/// matched to [`threads`]: by a pull request, by a title, by a branch.
pub fn issues() -> WorkBoardIssues {
    let issue = |number: u64, title: &str, milestone: Option<(u64, &str)>, extra: Value| {
        let mut base = json!({
            "number": number,
            "title": title,
            "url": format!("https://github.com/example/tern/issues/{number}"),
            "milestone": milestone.map(|(number, title)| json!({
                "number": number, "title": title,
                "dueOn": (number == 1).then_some("2026-12-12T00:00:00Z"),
                "openIssues": if number == 1 { 3 } else { 2 },
                "closedIssues": if number == 1 { 9 } else { 1 },
            })),
        });
        if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
            base.extend(extra);
        }
        base
    };
    let release = Some((1, "1.20261212.0"));
    let next = Some((2, "1.20261219.0"));
    serde_json::from_value(json!({
        "repository": "example/tern",
        "url": "https://github.com/example/tern",
        "viewer": "me",
        "issues": [
            issue(180, "Show the work board in the sidebar", release, json!({
                "labels": [{"name": "app", "color": "1d76db"}, {"name": "feat", "color": "0e8a16"}],
                "assignees": ["me"],
                "pullRequests": [{"number": 203, "url": "https://github.com/example/tern/pull/203", "state": "open"}],
            })),
            issue(181, "Serve settings in own mode", release, json!({
                "labels": [{"name": "server", "color": "5319e7"}],
                "assignees": ["me"],
                "pullRequests": [{"number": 198, "url": "https://github.com/example/tern/pull/198", "state": "open"}],
            })),
            issue(185, "MCP servers and skills settings", release, json!({
                "labels": [{"name": "app", "color": "1d76db"}, {"name": "feat", "color": "0e8a16"}, {"name": "ui", "color": "fbca04"}],
            })),
            issue(190, "Scheduled tasks run on time after sleep", next, json!({
                "labels": [{"name": "bug", "color": "d73a4a"}],
                "assignees": ["someone"],
            })),
            issue(192, "Port orchestration's read path", next, json!({
                "labels": [{"name": "server", "color": "5319e7"}],
                "pullRequests": [{"number": 210, "url": "https://github.com/example/tern/pull/210", "state": "open"}],
            })),
            issue(170, "Web client spike", None, json!({})),
        ],
    }))
    .expect("fake issues read as the server's")
}

/// A pull request link in `state` (`open`, `merged` or `closed`), its checks
/// `checks` (`pending`, `passing` or `failing`) when given.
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

pub(crate) fn auto_merge_pull_request(number: u64) -> Value {
    let mut link = pull_request(number, "open", Some("passing"));
    link["snapshot"]["autoMergeEnabled"] = json!(true);
    link
}

/// A thread as the server sends it, with `extra`'s fields over the base.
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
