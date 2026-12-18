//! A fake server's projects and threads, archived ones too, for examples
//! that run without a server. Behind the `testing` feature.

use jiff::{Timestamp, ToSpan as _};
use tern_core::Shell;
use tern_protocol::ids::{ProjectId, RuntimeRequestId, ThreadId};
use tern_protocol::pull_request::ThreadPullRequestLink;
use tern_protocol::shell::{
    ArchivedShellSnapshot, ProjectShell, RelationshipToParent, ThreadShell,
};
use tern_protocol::shell::{PendingRuntimeRequestSummary, SettledOverride, ShellThreadStatus};

/// Two projects and their threads around `now`, one in each state a card
/// shows: at work, waiting on an approval or an answer, finished unseen,
/// failed, pinned, quiet, snoozed and settled.
pub fn shell(now: Timestamp) -> Shell {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    let projects = vec![
        project("tern", "tern", "/work/tern"),
        project("prism", "prism", "/work/prism"),
    ];
    let threads = vec![
        ThreadShell {
            status: ShellThreadStatus::Running,
            branch: Some("chore/crates-stage-11".into()),
            latest_run_requested_at: Some(iso(-4)),
            latest_run_started_at: Some(iso(-3)),
            latest_user_authored_message_at: Some(iso(-4)),
            ..tern_core::testing::thread(
                "working",
                "tern",
                "Port the sidebar to its own crate",
                "2026-11-29T00:00:00.000Z",
            )
        },
        ThreadShell {
            status: ShellThreadStatus::Running,
            branch: Some("fix/scroll-jump".into()),
            pending_runtime_request: Some(PendingRuntimeRequestSummary {
                id: RuntimeRequestId("request-1".into()),
                kind: "command".into(),
                created_at: iso(-1),
            }),
            latest_user_authored_message_at: Some(iso(-20)),
            ..tern_core::testing::thread(
                "approval",
                "tern",
                "Fix the list's scroll jump",
                "2026-11-29T00:00:00.000Z",
            )
        },
        ThreadShell {
            status: ShellThreadStatus::Completed,
            branch: Some("feat/usage-limits".into()),
            pull_requests: vec![ThreadPullRequestLink {
                host: "github.com".into(),
                repository: "example/tern".into(),
                number: 171,
                url: "https://github.com/example/tern/pull/171".into(),
                source: "agent".into(),
                linked_at: iso(-30),
                snapshot: None,
            }],
            latest_run_completed_at: Some(iso(-6)),
            last_visited_at: Some(Some(iso(-40))),
            latest_user_authored_message_at: Some(iso(-45)),
            ..tern_core::testing::thread(
                "done",
                "tern",
                "Review the pull request",
                "2026-11-29T00:00:00.000Z",
            )
        },
        ThreadShell {
            pinned_at: Some(iso(-600)),
            pin_order_key: Some("a0".into()),
            latest_run_completed_at: Some(iso(-150)),
            last_visited_at: Some(Some(iso(-120))),
            ..tern_core::testing::thread(
                "pinned",
                "prism",
                "Write the release notes",
                "2026-11-29T00:00:00.000Z",
            )
        },
        ThreadShell {
            status: ShellThreadStatus::Failed,
            latest_user_authored_message_at: Some(iso(-90)),
            ..tern_core::testing::thread(
                "failed",
                "prism",
                "Try the new model",
                "2026-11-29T00:00:00.000Z",
            )
        },
        ThreadShell {
            status: ShellThreadStatus::Running,
            pending_runtime_request: Some(PendingRuntimeRequestSummary {
                id: RuntimeRequestId("request-2".into()),
                kind: "user_input".into(),
                created_at: iso(-2),
            }),
            latest_user_authored_message_at: Some(iso(-12)),
            ..tern_core::testing::thread(
                "question",
                "prism",
                "Ask which schedule to keep",
                "2026-11-29T00:00:00.000Z",
            )
        },
        ThreadShell {
            latest_run_completed_at: Some(iso(-3 * 24 * 60)),
            last_visited_at: Some(Some(iso(-3 * 24 * 60 + 5))),
            latest_user_authored_message_at: Some(iso(-3 * 24 * 60 - 10)),
            ..tern_core::testing::thread(
                "quiet",
                "prism",
                "Sketch the settings page",
                "2026-11-29T00:00:00.000Z",
            )
        },
        ThreadShell {
            snoozed_until: Some(iso(18 * 60)),
            snoozed_at: Some(iso(-30)),
            ..tern_core::testing::thread(
                "snoozed",
                "tern",
                "Look at the flaky test",
                "2026-11-29T00:00:00.000Z",
            )
        },
        ThreadShell {
            settled_override: Some(SettledOverride::Settled),
            settled_at: Some(iso(-24 * 60)),
            ..tern_core::testing::thread(
                "settled",
                "tern",
                "Bump the baseline",
                "2026-11-29T00:00:00.000Z",
            )
        },
    ];
    Shell {
        projects,
        threads,
        synchronized: true,
        ..Shell::default()
    }
}

/// The archived threads of [`shell`]'s two projects around `now`, as the
/// archive reads them: three in one, two in the other, and a subagent the
/// archive leaves out.
pub fn archived(now: Timestamp) -> ArchivedShellSnapshot {
    let archived = |id: &str, project: &str, title: &str, minutes: i64| ThreadShell {
        archived_at: Some((now - minutes.minutes()).to_string()),
        ..tern_core::testing::thread(id, project, title, "2026-11-20T00:00:00.000Z")
    };
    let mut subagent = archived("subagent", "tern", "Read the crate graph", 30);
    subagent.lineage.parent_thread_id = Some(ThreadId("crates".into()));
    subagent.lineage.relationship_to_parent = Some(RelationshipToParent::Subagent);
    ArchivedShellSnapshot {
        threads: vec![
            archived("crates", "tern", "Split the app into crates", 40),
            archived("icons", "tern", "Redraw the toolbar icons", 3 * 60),
            archived(
                "onboarding",
                "tern",
                "Draft the first-run screen",
                2 * 24 * 60,
            ),
            archived("pricing", "prism", "Compare the pricing pages", 90),
            archived("notes", "prism", "Collect the meeting notes", 5 * 24 * 60),
            subagent,
        ],
    }
}

fn project(id: &str, title: &str, root: &str) -> ProjectShell {
    ProjectShell {
        id: ProjectId(id.into()),
        title: title.into(),
        workspace_root: root.into(),
        created_at: "2026-11-01T00:00:00.000Z".into(),
        updated_at: "2026-11-01T00:00:00.000Z".into(),
        archived_at: None,
        default_model_selection: None,
        default_thread_env_mode: None,
        fallback_model_selection: None,
        default_runtime_mode: None,
        repository_identity: None,
    }
}
