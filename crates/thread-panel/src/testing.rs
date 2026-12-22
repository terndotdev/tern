//! A fake agent's task list and fake subagents, for tests and examples that
//! run without a server. Behind the `testing` feature.

use jiff::{Timestamp, ToSpan as _};
use serde_json::json;
use tern_protocol::ids::ThreadId;
use tern_protocol::thread::{PlanStep, PlanStepStatus, Subagent};

/// The thread [`subagents`] belong to.
pub fn parent() -> ThreadId {
    ThreadId("parent".to_owned())
}

/// An agent's task list: two tasks done, one under way and two to do.
pub fn task_list() -> Vec<PlanStep> {
    [
        ("Read the package manifest", PlanStepStatus::Completed),
        ("Add a clamp helper", PlanStepStatus::Completed),
        ("Run the tests", PlanStepStatus::Running),
        ("Update the changelog", PlanStepStatus::Pending),
        ("Open a pull request", PlanStepStatus::Pending),
    ]
    .into_iter()
    .map(|(text, status)| PlanStep {
        text: text.to_owned(),
        status,
    })
    .collect()
}

/// The subagents of [`parent`] as of `now`: two at work, one of which can be
/// stopped, and nine that ended, one of them failed. Fails only if a
/// subagent's format changed.
pub fn subagents(now: Timestamp) -> serde_json::Result<Vec<Subagent>> {
    let ended = [
        "Read the release notes",
        "List the open issues",
        "Find the slow queries",
        "Check the links",
        "Compare the two layouts",
        "Count the unused strings",
        "Draft the migration",
        "Look up the error code",
        "Measure the launch",
    ];
    let running = [
        ("Subagent: Inspect the tests", "claudeAgent", "strong"),
        ("Review the parser", "codex", "weak"),
    ];
    let running = running.into_iter().map(|(title, driver, strength)| {
        json!({
            "title": title,
            "driver": driver,
            "nativeTaskRef": { "nativeId": "task", "strength": strength },
            "status": "running",
            "progress": "Reading the files it was asked about.",
        })
    });
    let ended = ended.into_iter().enumerate().map(|(index, title)| {
        json!({
            "title": title,
            "driver": "claudeAgent",
            "status": if index == 2 { "failed" } else { "completed" },
            "completedAt": (now - 20.minutes()).to_string(),
            "result": "Done, with nothing left to look at.",
        })
    });
    running
        .chain(ended)
        .enumerate()
        .map(|(index, mut agent)| {
            // The newest comes first, a minute apart.
            let minutes = i64::try_from(index).unwrap_or_default();
            let started = now - 25.minutes() - minutes.minutes();
            agent["id"] = json!(format!("agent-{index}"));
            agent["threadId"] = json!(parent().0);
            agent["childThreadId"] = json!(format!("child-{index}"));
            agent["runId"] = json!("run");
            agent["origin"] = json!("provider_native");
            agent["model"] = json!("fake-model");
            agent["startedAt"] = json!(started.to_string());
            agent["updatedAt"] = json!(now.to_string());
            serde_json::from_value(agent)
        })
        .collect()
}
