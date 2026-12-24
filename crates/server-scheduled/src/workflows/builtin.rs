//! The operations tern's templates use besides agent steps ([`super::agent`]). Each only reads, so
//! an attempt the server lost sight of runs again.

use std::sync::Arc;

use serde_json::Value;

use super::engine::{Boxed, Executor, Recovery, StepCall, StepOutcome};
use super::plan::{InputKind, PlanStep, Source, WORKTREES};
use super::templates::{compare_implementations, implement_review};
use super::workspace::Workspaces;
use super::{StepKind, sentence};

/// Reads what the run changed in a worktree ([`Workspaces::changes`]).
pub const CHANGES: &str = "worktree-changes";
/// Says how a round of [`implement_review`] went.
pub const SUMMARIZE: &str = "summarize-review";
/// Reads what each of the [`compare_implementations`] changed, beside what its agent reported.
const RESULTS: &str = "read-implementations";

const WORKTREE: &str = "worktree";

/// The step `id` that reads what the run changed in its worktree `name`.
pub fn changes(id: &str, name: &str) -> PlanStep {
    PlanStep::new(id, StepKind::Step, CHANGES).input(
        WORKTREE,
        InputKind::Text,
        Source::Value(name.into()),
    )
}

/// The step `id` that reads what the run changed in the worktrees that the workers of the step `of`
/// have to themselves.
pub fn changes_of_workers(id: &str, of: &str) -> PlanStep {
    PlanStep::new(id, StepKind::Step, CHANGES).after(of).input(
        WORKTREES,
        InputKind::List,
        Source::output(of, &format!("/{WORKTREES}")),
    )
}

/// The step `id` that says how a round of [`implement_review`] went, from its inputs.
pub fn summarize(id: &str) -> PlanStep {
    PlanStep::new(id, StepKind::Step, SUMMARIZE)
}

/// The step `id` that reads what both [`compare_implementations`] changed, from its inputs.
pub fn implementations(id: &str) -> PlanStep {
    PlanStep::new(id, StepKind::Step, RESULTS)
}

pub struct BuiltinSteps {
    workspaces: Arc<Workspaces>,
}

impl BuiltinSteps {
    pub fn new(workspaces: Arc<Workspaces>) -> Self {
        Self { workspaces }
    }
}

impl Executor for BuiltinSteps {
    fn execute(&self, call: StepCall) -> Boxed<StepOutcome> {
        let workspaces = self.workspaces.clone();
        Box::pin(async move {
            let done = match call.operation.as_str() {
                CHANGES => match call.input.get(WORKTREES).and_then(Value::as_array) {
                    Some(names) => {
                        let names: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
                        workspaces.changes_in_all(&call.run_id, &names).await
                    }
                    None => {
                        let name = call.input[WORKTREE].as_str().unwrap_or_default();
                        workspaces.changes(&call.run_id, name).await
                    }
                },
                SUMMARIZE => Ok(implement_review::summary(&call.input)),
                RESULTS => compare_implementations::results(&workspaces, &call).await,
                other => Err(format!(
                    "this version of tern has no operation named {other}. Update tern, or cancel \
                     the run."
                )),
            };
            match done {
                Ok(output) => StepOutcome::Done { output, said: None },
                Err(why) => StepOutcome::Failed(sentence(&why)),
            }
        })
    }

    fn recover(&self, _call: StepCall) -> Boxed<Recovery> {
        Box::pin(async { Recovery::NotStarted })
    }

    fn unchanged(&self, run_id: String, approved: Value) -> Boxed<Result<(), String>> {
        let workspaces = self.workspaces.clone();
        Box::pin(async move { workspaces.unchanged(&run_id, &approved).await })
    }
}
