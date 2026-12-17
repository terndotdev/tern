//! Fakes of a thread's changes and of a server's source control settings,
//! for tests and examples that run without a server. Behind the `testing`
//! feature.
//!
//! The patches were recorded with `git diff` in a scratch repository,
//! between three commits that stand for the checkpoints before a thread's
//! first turn and after each of its two turns.

use serde_json::json;
use tern_protocol::diff::TurnDiff;
use tern_protocol::ids::RunId;
use tern_protocol::server::{ServerProvider, ServerSettings};

use crate::changes::TurnChanges;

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
