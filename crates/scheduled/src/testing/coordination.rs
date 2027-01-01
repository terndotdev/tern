//! A fake server's coordinators with their workers.

use jiff::{Timestamp, ToSpan as _};
use serde_json::json;
use tern_core::server_events::{ConnectionStatus, CoordinationEvent};
use tern_protocol::coordination::{
    CoordinationAsk, CoordinationAskKind, CoordinationGraph, CoordinationIssue, CoordinationItem,
    CoordinationOrigin, CoordinationStatus, CoordinationThread, CoordinationWait,
};
use tern_protocol::ids::{ProjectId, RuntimeRequestId, ThreadId};
use tern_protocol::issue_list::{IssueState, IssueStateCategory};
use tern_protocol::pull_request::{
    ChecksState, PullRequestSnapshot, PullRequestState, ReviewDecision, ThreadPullRequestLink,
};
use tern_protocol::server::ServerConfig;
use tern_protocol::shell::ModelSelection;

use super::PROJECT;
use crate::coordination::Coordination;

/// The coordinator whose workers ask the user for something.
pub const ASKING: &str = "coordinator-1";

/// What a server says of itself that `can` say what threads agents started.
pub fn coordination_config(can: bool) -> ServerConfig {
    let config = json!({
        "providers": [],
        "environment": {
            "environmentId": "home",
            "capabilities": {"workflows": true, "coordination": can},
        },
    });
    serde_json::from_value(config).unwrap_or_default()
}

/// A server's coordinators around `now`: one whose workers are at everything a
/// thread can be at, one that waits on a pull request, and one that is done
/// with more workers than it shows.
pub fn coordination(now: Timestamp) -> Coordination {
    let mut coordination = Coordination::default();
    coordination.status(&ConnectionStatus::Connected);
    coordination.config(&coordination_config(true));
    coordination.receive(CoordinationEvent::Item(CoordinationItem::Snapshot {
        sequence: 1,
        graphs: vec![asking_graph(now), watching_graph(now), done_graph(now)],
    }));
    coordination
}

/// Takes in `graph` as its server sends it once it changed.
pub fn receive_graph(coordination: &mut Coordination, graph: CoordinationGraph) {
    let graph = Box::new(graph);
    let item = CoordinationItem::GraphUpdated { sequence: 2, graph };
    coordination.receive(CoordinationEvent::Item(item));
}

/// Takes in that `coordinator` has no graph any more.
pub fn remove_graph(coordination: &mut Coordination, coordinator: &str) {
    let coordinator_id = ThreadId(coordinator.into());
    let item = CoordinationItem::GraphRemoved {
        sequence: 2,
        coordinator_id,
    };
    coordination.receive(CoordinationEvent::Item(item));
}

/// A thread that `by` launched, or a coordinator, created and at work since
/// `minutes` before `now`.
pub fn coordination_thread(
    id: &str,
    by: Option<&str>,
    status: CoordinationStatus,
    minutes: i64,
    now: Timestamp,
) -> CoordinationThread {
    let ended = !matches!(
        status,
        CoordinationStatus::Running | CoordinationStatus::Waiting | CoordinationStatus::Blocked
    );
    let at = |minutes: i64| (now - minutes.minutes()).to_string();
    CoordinationThread {
        thread_id: ThreadId(id.into()),
        project_id: ProjectId(PROJECT.into()),
        title: id.into(),
        started_by: by.map(|by| ThreadId(by.into())),
        origin: by.map(|_| CoordinationOrigin::Launched),
        status,
        waits_on: None,
        asks: Vec::new(),
        model_selection: ModelSelection(json!({"instanceId": "codex", "model": "gpt-5"})),
        branch: None,
        worktree_path: None,
        pull_requests: Vec::new(),
        issues: Vec::new(),
        error: None,
        created_at: at(minutes),
        started_at: Some(at(minutes)),
        ended_at: ended.then(|| at(minutes / 2)),
    }
}

/// A pull request linked to a thread, as the server read it last.
fn pull_request(
    number: u64,
    state: PullRequestState,
    checks: Option<ChecksState>,
) -> ThreadPullRequestLink {
    ThreadPullRequestLink {
        host: "github.com".into(),
        repository: "example/app".into(),
        number,
        url: format!("https://github.com/example/app/pull/{number}"),
        source: "agent".into(),
        linked_at: "2026-12-01T00:00:00.000Z".into(),
        snapshot: Some(PullRequestSnapshot {
            state,
            title: "Read the list a page at a time".into(),
            head_branch: "fix/list".into(),
            base_branch: "main".into(),
            is_draft: false,
            updated_at: None,
            review_decision: checks.map(|_| ReviewDecision::ReviewRequired),
            checks_state: checks,
            auto_merge_enabled: None,
            additions: None,
            deletions: None,
            changed_files: None,
        }),
    }
}

fn issue(number: u64, category: Option<IssueStateCategory>) -> CoordinationIssue {
    let name = match category {
        Some(IssueStateCategory::Open) => "Open",
        _ => "Closed",
    };
    CoordinationIssue {
        project_id: ProjectId(PROJECT.into()),
        display_key: format!("#{number}"),
        title: "The list is slow".into(),
        url: format!("https://github.com/example/app/issues/{number}"),
        state: category.map(|category| IssueState {
            category,
            name: name.into(),
            close_reason: None,
        }),
    }
}

fn ask(
    id: &str,
    kind: CoordinationAskKind,
    text: &str,
    minutes: i64,
    now: Timestamp,
) -> CoordinationAsk {
    CoordinationAsk {
        id: RuntimeRequestId(id.into()),
        kind,
        text: Some(text.into()),
        choices: Vec::new(),
        asked_at: (now - minutes.minutes()).to_string(),
    }
}

/// A coordinator with a worker at each thing a thread can be at. One of them
/// started another, and two ask the user.
pub fn asking_graph(now: Timestamp) -> CoordinationGraph {
    use CoordinationStatus::{Blocked, Completed, Failed, Running, Stopped, Waiting};
    let worker = |id: &str, title: &str, status, minutes| CoordinationThread {
        title: title.into(),
        branch: Some(format!("feat/{id}")),
        worktree_path: Some(format!("/home/example/worktrees/{id}")),
        ..coordination_thread(id, Some(ASKING), status, minutes, now)
    };
    let threads = vec![
        CoordinationThread {
            title: "Get the release ready".into(),
            branch: Some("main".into()),
            waits_on: Some(CoordinationWait::Threads),
            ..coordination_thread(ASKING, None, Waiting, 95, now)
        },
        CoordinationThread {
            pull_requests: vec![pull_request(41, PullRequestState::Merged, None)],
            issues: vec![issue(12, Some(IssueStateCategory::Closed))],
            ..worker(
                "list-pages",
                "Read the list a page at a time",
                Completed,
                90,
            )
        },
        worker("old-idea", "Try the other index", Stopped, 60),
        CoordinationThread {
            pull_requests: vec![pull_request(
                44,
                PullRequestState::Open,
                Some(ChecksState::Pending),
            )],
            issues: vec![issue(15, Some(IssueStateCategory::Open))],
            ..worker(
                "search-index",
                "Index the search as it is typed",
                Running,
                48,
            )
        },
        CoordinationThread {
            asks: vec![CoordinationAsk {
                choices: vec!["Keep both formats".into(), "Drop the old one".into()],
                ..ask(
                    "ask-1",
                    CoordinationAskKind::Question,
                    "The old export format has no field for time zones. Should exports keep it?",
                    4,
                    now,
                )
            }],
            issues: vec![issue(18, None)],
            ..worker("export-zones", "Export times with their zones", Blocked, 31)
        },
        CoordinationThread {
            asks: vec![ask(
                "ask-2",
                CoordinationAskKind::Approval,
                "cargo publish --dry-run",
                2,
                now,
            )],
            ..worker("package", "Check that the package builds", Blocked, 12)
        },
        CoordinationThread {
            error: Some("The provider is not signed in.".into()),
            ..worker("translate", "Translate the new texts", Failed, 26)
        },
        CoordinationThread {
            title: "Measure the index on a large project".into(),
            origin: Some(CoordinationOrigin::Delegated),
            branch: Some("feat/search-index".into()),
            ..coordination_thread("measure", Some("search-index"), Running, 9, now)
        },
    ];
    CoordinationGraph {
        coordinator_id: ThreadId(ASKING.into()),
        threads,
        older: 0,
    }
}

/// A coordinator whose turn ended, with a worker that watches its pull request.
fn watching_graph(now: Timestamp) -> CoordinationGraph {
    use CoordinationStatus::{Completed, Waiting};
    CoordinationGraph {
        coordinator_id: ThreadId("coordinator-2".into()),
        threads: vec![
            CoordinationThread {
                title: "Bring the docs up to date".into(),
                ..coordination_thread("coordinator-2", None, Completed, 40, now)
            },
            CoordinationThread {
                title: "Rewrite the install guide".into(),
                branch: Some("docs/install".into()),
                waits_on: Some(CoordinationWait::PullRequest),
                pull_requests: vec![pull_request(
                    47,
                    PullRequestState::Open,
                    Some(ChecksState::Failing),
                )],
                ..coordination_thread("install", Some("coordinator-2"), Waiting, 35, now)
            },
        ],
        older: 0,
    }
}

/// A coordinator that is done, with as many finished workers as a graph holds
/// and more that it leaves out.
fn done_graph(now: Timestamp) -> CoordinationGraph {
    let worker = |at: i64| CoordinationThread {
        title: format!("Move module {}", at + 5),
        pull_requests: vec![pull_request(
            20 + at.unsigned_abs(),
            PullRequestState::Merged,
            None,
        )],
        ..coordination_thread(
            &format!("move-{at}"),
            Some("coordinator-3"),
            CoordinationStatus::Completed,
            600 - at * 10,
            now,
        )
    };
    let coordinator = CoordinationThread {
        title: "Split the parser into modules".into(),
        ..coordination_thread(
            "coordinator-3",
            None,
            CoordinationStatus::Completed,
            700,
            now,
        )
    };
    CoordinationGraph {
        coordinator_id: coordinator.thread_id.clone(),
        threads: std::iter::once(coordinator)
            .chain((0..12).map(worker))
            .collect(),
        older: 4,
    }
}
