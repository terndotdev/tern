//! A fake agent's task list, for tests and examples that run without a
//! server. Behind the `testing` feature.

use tern_protocol::thread::{PlanStep, PlanStepStatus};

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
