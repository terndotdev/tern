//! Fakes of a thread's changes, of a folder's stashes, branches and status,
//! of a thread's pull request and of a server's source control settings, for
//! tests and examples that run without a server or a repository. Behind the
//! `testing` feature.
//!
//! The patches were recorded with `git diff` in a scratch repository,
//! between three commits that stand for the checkpoints before a thread's
//! first turn and after each of its two turns.

use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use tern_protocol::diff::TurnDiff;
use tern_protocol::ids::RunId;
use tern_protocol::pull_request::ThreadPullRequestLink;
use tern_protocol::server::{ServerProvider, ServerSettings};
use tern_protocol::vcs::{VcsRef, VcsStatus};

use crate::branches::{self, Refs};
use crate::changes::TurnChanges;
use crate::stash::Stash;

/// A thread's two turns, latest first, as the recorded patches count them.
pub fn turns() -> Vec<TurnChanges> {
    vec![
        TurnChanges {
            run_id: RunId("run-2".into()),
            turn_count: 2,
            files: 3,
            additions: 3,
            deletions: 1,
        },
        TurnChanges {
            run_id: RunId("run-1".into()),
            turn_count: 1,
            files: 3,
            additions: 18,
            deletions: 2,
        },
    ]
}

/// What the server sends for the changes between two turn counts of
/// [`turns`], or `None` for a range it holds no patch of.
pub fn turn_diff(range: (u64, u64)) -> Option<TurnDiff> {
    let diff = match range {
        (0, 1) => include_str!("testing/turn-1.patch"),
        (1, 2) => include_str!("testing/turn-2.patch"),
        (0, 2) => include_str!("testing/thread.patch"),
        _ => return None,
    };
    Some(TurnDiff {
        diff: diff.to_owned(),
        repositories: Vec::new(),
    })
}

/// A folder's stashes as `git stash list` reads them, latest first: one
/// stashed with a message three days before `now`, one without a message
/// on another branch, and an older one.
pub fn stashes(now: Timestamp) -> Vec<Stash> {
    let days = |days: i64| Some(now - SignedDuration::from_hours(24 * days));
    vec![
        Stash {
            index: 0,
            oid: "8a7120a85525a1a91d7d67444f7aeeb1d7088167".into(),
            branch: Some("main".into()),
            message: "Spanish greeting and release notes".into(),
            untitled: false,
            created: days(3),
        },
        Stash {
            index: 1,
            oid: "0f2f7e639634dac5c63a2ec61e1c0b6119327ad3".into(),
            branch: Some("feature/settings".into()),
            message: "Initial commit".into(),
            untitled: true,
            created: days(40),
        },
        Stash {
            index: 2,
            oid: "522fbe2e37fa997074e9227cb3f601b5bc293c7d".into(),
            branch: Some("main".into()),
            message: "Try a friendlier greeting".into(),
            untitled: false,
            created: days(290),
        },
    ]
}

/// A project's branches as the server lists them, in the picker's order:
/// `main`, checked out and the default, a branch checked out in another
/// worktree, one only on the remote, and the remote's copy of `main`.
pub fn branches() -> Refs {
    let branch = |name: &str, current: bool, worktree_path: Option<&str>| VcsRef {
        name: name.to_owned(),
        is_remote: false,
        remote_name: None,
        current,
        is_default: name == "main",
        worktree_path: worktree_path.map(str::to_owned),
    };
    let remote = |name: &str| VcsRef {
        name: format!("origin/{name}"),
        is_remote: true,
        remote_name: Some("origin".into()),
        current: false,
        is_default: false,
        worktree_path: None,
    };
    Refs {
        is_repo: true,
        refs: branches::sort(vec![
            branch("main", true, Some("/Users/me/projects/greeter")),
            branch(
                "feature/spanish-greeting",
                false,
                Some("/Users/me/.tern/worktrees/greeter/spanish-greeting"),
            ),
            branch("fix/trailing-newline", false, None),
            remote("main"),
            remote("feature/settings"),
        ]),
    }
}

/// A server's settings as the Source Control section shows them: GitHub and
/// an Enterprise host with a saved token, the writing style that follows the
/// repository, and the server's text generation model.
pub fn source_control_settings() -> ServerSettings {
    serde_json::from_value(json!({
        "sourceControlHosts": {
            "github": {
                "hosts": {
                    "github.com": {"enabled": true},
                    "github.example.com": {"enabled": true},
                },
                "tokens": {"github.example.com": "saved"},
            },
        },
        "sourceControlWritingStyle": {"mode": "repo_conventions"},
        "textGenerationModelSelection": {"instanceId": "codex", "model": "gpt-5-mini"},
    }))
    .unwrap_or_default()
}

/// The providers whose models can write commits and pull requests, as the
/// Source Control section's model picker lists them.
pub fn writer_providers() -> Vec<ServerProvider> {
    serde_json::from_value(json!([
        {
            "instanceId": "codex",
            "driver": "codex",
            "displayName": "Codex",
            "enabled": true,
            "installed": true,
            "status": "ready",
            "models": [
                {"slug": "gpt-5", "name": "GPT-5"},
                {"slug": "gpt-5-mini", "name": "GPT-5 mini"},
            ],
        },
        {
            "instanceId": "claudeAgent",
            "driver": "claudeAgent",
            "displayName": "Claude",
            "enabled": true,
            "installed": true,
            "status": "ready",
            "models": [{"slug": "claude-haiku-5-5", "name": "Haiku 5.5"}],
        },
    ]))
    .unwrap_or_default()
}

/// A folder's status: the branch `feat/greeting`, two commits ahead of its
/// upstream, with three files changed, or with none when `changed` is
/// false. With no upstream, the branch is not on its remote yet.
pub fn status(upstream: bool, changed: bool) -> VcsStatus {
    let files: Vec<_> = ["src/main.rs", "src/greeting.rs", "README.md"]
        .into_iter()
        .filter(|_| changed)
        .map(|path| json!({ "path": path }))
        .collect();
    serde_json::from_value(json!({
        "isRepo": true,
        "hasPrimaryRemote": true,
        "isDefaultRef": false,
        "refName": "feat/greeting",
        "hasWorkingTreeChanges": changed,
        "workingTree": {
            "files": files,
            "insertions": if changed { 24 } else { 0 },
            "deletions": if changed { 7 } else { 0 },
        },
        "hasUpstream": upstream,
        "aheadCount": 2,
        "behindCount": 0,
    }))
    .unwrap_or_default()
}

/// The open pull request of a thread, as the server last read it.
pub fn pull_request() -> Option<ThreadPullRequestLink> {
    serde_json::from_value(json!({
        "host": "github.com",
        "repository": "acme/greeter",
        "number": 42,
        "url": "https://github.com/acme/greeter/pull/42",
        "source": "thread",
        "linkedAt": "2026-12-01T12:00:00.000Z",
        "snapshot": {
            "state": "open",
            "title": "Greet the user by name",
            "headBranch": "feat/greeting",
            "baseBranch": "main",
            "isDraft": false,
            "updatedAt": "2026-12-01T12:00:00.000Z",
        },
    }))
    .ok()
}
