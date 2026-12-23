//! The operations tern's templates use besides agent steps ([`super::agent`]). Each only reads, so
//! an attempt the server lost sight of runs again.

use std::sync::Arc;

use serde_json::Value;

use super::engine::{Boxed, Executor, Recovery, StepCall, StepOutcome};
use super::plan::{InputKind, PlanStep, Source};
use super::templates::implement_review;
use super::workspace::Workspaces;
use super::{StepKind, sentence};

/// Reads what the run changed in a worktree ([`Workspaces::changes`]).
const CHANGES: &str = "worktree-changes";
/// Says how a round of [`implement_review`] went.
const SUMMARIZE: &str = "summarize-review";

const WORKTREE: &str = "worktree";

/// The step `id` that reads what the run changed in its worktree `name`.
pub fn changes(id: &str, name: &str) -> PlanStep {
    PlanStep::new(id, StepKind::Step, CHANGES).input(
        WORKTREE,
        InputKind::Text,
        Source::Value(name.into()),
    )
}

/// The step `id` that says how a round of [`implement_review`] went, from its inputs.
pub fn summarize(id: &str) -> PlanStep {
    PlanStep::new(id, StepKind::Step, SUMMARIZE)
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
                CHANGES => {
                    let name = call.input[WORKTREE].as_str().unwrap_or_default();
                    workspaces.changes(&call.run_id, name).await
                }
                SUMMARIZE => Ok(implement_review::summary(&call.input)),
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
