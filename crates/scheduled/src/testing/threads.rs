//! The threads a fake server's workflow runs work in, as its shell sends them.

use jiff::{Timestamp, ToSpan as _};
use tern_protocol::ids::{ThreadId, WorkflowRunId};
use tern_protocol::shell::{
    RelationshipToParent, ShellThreadStatus, ThreadLineage, ThreadShell, WorkflowOrigin,
};

use super::{PROJECT, WORKFLOW};

/// The thread `id` that the step `step` of `run` works in, made `minutes`
/// before `now` and at work since.
pub fn step_thread(id: &str, run: &str, step: &str, minutes: i64, now: Timestamp) -> ThreadShell {
    let made = (now - minutes.minutes()).to_string();
    let mut thread = tern_core::testing::thread(id, PROJECT, step, &made);
    thread.lineage.workflow_step = Some(true);
    thread.status = ShellThreadStatus::Running;
    thread.workflow_run = Some(WorkflowOrigin {
        environment_id: "home".into(),
        run_id: WorkflowRunId(run.into()),
        workflow: WORKFLOW.into(),
        step: step.into(),
    });
    thread
}

/// The thread `id` of a subagent that the agent in `parent` started. The server
/// copies `parent` for it, with the run and the step, and gives it a lineage of
/// its own.
pub fn subagent_thread(id: &str, parent: &ThreadShell) -> ThreadShell {
    let mut thread = parent.clone();
    thread.id = ThreadId(id.into());
    thread.lineage = ThreadLineage {
        parent_thread_id: Some(parent.id.clone()),
        relationship_to_parent: Some(RelationshipToParent::Subagent),
        side_chat: None,
        workflow_step: None,
    };
    thread
}

/// The threads of `run-1`, whose agents are done, of `run-2`, whose agents are
/// at work, and of `run-4`, among the runs of [`super::workflow_runs`]. Those
/// of `run-1` have the ids its steps name them by.
pub fn step_threads(now: Timestamp) -> Vec<ThreadShell> {
    let done = |id: &str, run: &str, step: &str, minutes: i64| ThreadShell {
        status: ShellThreadStatus::Completed,
        ..step_thread(id, run, step, minutes, now)
    };
    vec![
        step_thread("run-2-second-answer", "run-2", "second-answer", 5, now),
        step_thread("run-2-first-answer", "run-2", "first-answer", 6, now),
        done("thread-first-answer", "run-1", "first-answer", 90),
        done("thread-second-answer", "run-1", "second-answer", 89),
        done("thread-compare", "run-1", "compare", 40),
        done("run-4-first-answer", "run-4", "first-answer", 360),
        done("run-4-second-answer", "run-4", "second-answer", 359),
    ]
}
