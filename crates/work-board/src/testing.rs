//! Fake threads and a queue for the board's example, and for a debug build
//! run with `TERN_FAKE_WORK_BOARD` set, which shows them in place of the
//! server's. Behind the `testing` feature, or in a debug build.

use jiff::{Timestamp, ToSpan as _};
use serde_json::{Value, json};
use tern_protocol::shell::ThreadShell;

use crate::queue::{Item, Queue};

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

/// A queue with two slots and a dozen items, so places reach two digits.
pub fn queue() -> Queue {
    let item = |title: &str, kind: Option<&str>, note: Option<&str>, slot: Option<&str>| Item {
        title: title.into(),
        kind: kind.map(Into::into),
        note: note.map(Into::into),
        slot: slot.map(Into::into),
    };
    Queue::Items(vec![
        item(
            "MCP servers and skills settings",
            Some("ui"),
            Some("After the work board merges"),
            Some("Next"),
        ),
        item(
            "Port orchestration's read path",
            Some("server"),
            None,
            Some("Next"),
        ),
        item(
            "Scheduled tasks run on time after sleep",
            Some("bug"),
            Some("Seen on a MacBook that slept overnight"),
            Some("Later"),
        ),
        item("Web client spike", None, None, Some("Later")),
        item("Preview panel", Some("ui"), None, Some("Later")),
        item(
            "Notification permission and Dock badge",
            Some("ui"),
            None,
            Some("Later"),
        ),
        item(
            "Settings tabs as a sidebar",
            Some("ui"),
            None,
            Some("Later"),
        ),
        item("Theme tab", Some("ui"), None, Some("Later")),
        item("MCP connections tab", Some("ui"), None, Some("Later")),
        item("Restore after a crash", Some("server"), None, Some("Later")),
        item("Git and review", Some("server"), None, Some("Later")),
        item("Issue auth tokens", Some("server"), None, Some("Later")),
    ])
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
