//! Fakes of a server's scheduled tasks, for tests and examples that run
//! without a server. Behind the `testing` feature.

use jiff::{Timestamp, ToSpan as _};
use serde_json::json;
use tern_protocol::ids::{ProjectId, ScheduledTaskId};
use tern_protocol::scheduled_task::{RunStatus, Schedule, ScheduledTask, ScheduledTaskList};
use tern_protocol::shell::ModelSelection;

/// The project the fake tasks run in.
pub const PROJECT: &str = "project-1";

/// A server's tasks around `now`, one of each schedule: a fixed time on
/// weekdays whose last run succeeded, an interval whose last run failed, a
/// paused one-time run, and a webhook that never ran. The server runs fixed
/// times in Seoul.
pub fn task_list(now: Timestamp) -> ScheduledTaskList {
    let iso = |hours: i64| (now + hours.hours()).to_string();
    ScheduledTaskList {
        tasks: vec![
            ScheduledTask {
                next_run_at: Some(iso(9)),
                last_run_at: Some(iso(-15)),
                last_run_status: RunStatus::Succeeded,
                run_count: 12,
                ..task(
                    "task-1",
                    "Nightly checks",
                    Schedule::FixedTime {
                        time_of_day: "2:00".into(),
                        weekdays: Some(vec![1, 2, 3, 4, 5]),
                    },
                )
            },
            ScheduledTask {
                next_run_at: Some(iso(4)),
                last_run_at: Some(iso(-2)),
                last_run_status: RunStatus::Failed,
                last_run_error: Some("The provider is not signed in.".into()),
                run_count: 3,
                ..task(
                    "task-2",
                    "Dependency updates",
                    Schedule::Interval {
                        every_ms: 21_600_000,
                    },
                )
            },
            ScheduledTask {
                enabled: false,
                ..task(
                    "task-3",
                    "Release notes",
                    Schedule::Once { run_at: iso(72) },
                )
            },
            task("task-4", "Deploy hook", Schedule::Webhook),
        ],
        time_zone: Some("Asia/Seoul".into()),
    }
}

fn task(id: &str, title: &str, schedule: Schedule) -> ScheduledTask {
    ScheduledTask {
        id: ScheduledTaskId(id.into()),
        title: title.into(),
        prompt: "Check the project and report.".into(),
        enabled: true,
        schedule,
        project_id: ProjectId(PROJECT.into()),
        thread_id: None,
        thread_mode: None,
        workspace_strategy: json!({"type": "root"}),
        model_selection: ModelSelection(json!({"instanceId": "codex", "model": "gpt-5"})),
        runtime_mode: "full-access".into(),
        interaction_mode: "default".into(),
        created_at: "2026-11-01T00:00:00.000Z".into(),
        updated_at: "2026-11-01T00:00:00.000Z".into(),
        next_run_at: None,
        last_run_at: None,
        last_run_status: RunStatus::Never,
        last_run_error: None,
        run_count: 0,
        blocked_by_policy: None,
    }
}
