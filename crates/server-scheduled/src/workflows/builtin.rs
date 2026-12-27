//! The operations of tern's own that steps use besides agents' turns ([`super::agent`]).
//!
//! All but one only read. [`CREATE`] publishes a pull request, and only ever as the last of the
//! three steps it stands for in a definition ([`pull_request`]): one works out what would be
//! published, a question shows a person all of it, and what they confirmed goes out as it is. The
//! user's settings can confirm it in their place ([`super::autonomy`]). Each does the same thing
//! however many times it runs, so an attempt the server lost sight of runs again.

use std::sync::Arc;

use jiff::Timestamp;
use serde_json::{Map, Value, json};
use tern_server_workflow_model::github::Unread;
use tern_server_workflow_model::pull_request::{Awaits, LEAVE, PUBLISH, PullRequests, Seen, Watch};

use super::engine::{Boxed, Executor, Recovery, StepCall, StepOutcome};
use super::plan::{Ask, Choice, InputKind, PlanStep, Source, Target, Transition, WORKTREES};
use super::templates::{compare_implementations, implement_review};
use super::workspace::Workspaces;
use super::workspace::publish::{AS_DRAFT, CONFIRMED, DRAFT};
use super::{StepKind, sentence};

/// Reads what the run changed in a worktree ([`Workspaces::changes`]).
pub const CHANGES: &str = "worktree-changes";
/// Says how a round of [`implement_review`] went.
pub const SUMMARIZE: &str = "summarize-review";
/// Reads what each of the [`compare_implementations`] changed, beside what its agent reported.
const RESULTS: &str = "read-implementations";
/// Opens a pull request from a worktree of the run, or updates the one its branch has.
pub const CREATE: &str = "pull-request.create";
/// Works out what [`CREATE`] would publish.
const PREPARE: &str = "pull-request.prepare";
/// Waits until the checks of a pull request have finished.
pub const CHECKS: &str = "pull-request.checks";
/// Waits until someone who can write to the repository approves a pull request or asks for changes.
pub const REVIEW: &str = "pull-request.review";

const WORKTREE: &str = "worktree";
const PULL_REQUEST: &str = "pullRequest";
const MINUTES: &str = "minutes";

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

/// The first of the steps that `id` stands for, to which whatever goes on to it leads. No id of a
/// definition has a slash.
pub fn first_of_pull_request(id: &str) -> String {
    format!("{id}/prepare")
}

/// The steps that publish a pull request with the changes that the step `changes` read, once it was
/// confirmed. Anything but that goes on to `unconfirmed`. A new one is opened as a `draft` or not.
pub fn pull_request(
    id: &str,
    changes: &str,
    words: [(&str, Option<Source>); 3],
    draft: bool,
    next: Transition,
    unconfirmed: Target,
) -> [PlanStep; 3] {
    let (first, confirm) = (first_of_pull_request(id), format!("{id}/confirm"));
    let mut prepare = PlanStep::new(&first, StepKind::Step, PREPARE)
        .after(changes)
        .input("changes", InputKind::Object, Source::output(changes, ""));
    for (name, from) in words {
        let Some(from) = from else { continue };
        if let Source::Output { step, .. } = &from
            && !prepare.after.contains(step)
        {
            prepare = prepare.after(&step.clone());
        }
        prepare = prepare.input(name, InputKind::Text, from);
    }
    if draft {
        prepare = prepare.input(AS_DRAFT, InputKind::Boolean, Source::Value(true.into()));
    }
    let publish = Choice::new(PUBLISH)
        .description("The branch is pushed and the pull request published, exactly as shown.")
        .approves(Source::output(&first, &format!("/{DRAFT}")));
    let leave = Choice::new(LEAVE).description("Nothing is published.");
    let ask = Ask::new(Source::output(&first, "/title"), vec![publish, leave])
        .text(Source::output(&first, "/text"));
    let leads = vec![(PUBLISH, Target::step(id)), (LEAVE, unconfirmed.clone())];
    [
        prepare.then(Transition::To(Target::step(&confirm))),
        PlanStep::ask(&confirm, ask)
            .after(&first)
            .then(Transition::choices(leads, unconfirmed)),
        PlanStep::new(id, StepKind::Step, CREATE)
            .after(&confirm)
            .input(CONFIRMED, InputKind::Object, Source::output(&confirm, ""))
            .publishes()
            .then(next),
    ]
}

/// The step `id` that waits at most `minutes` for what [`CHECKS`] or [`REVIEW`] does, of the pull
/// request that the step `of` published.
pub fn awaiting(id: &str, operation: &str, of: &str, minutes: u32) -> PlanStep {
    PlanStep::new(id, StepKind::Wait, operation)
        .after(of)
        .input(PULL_REQUEST, InputKind::Object, Source::output(of, ""))
        .input(MINUTES, InputKind::Number, Source::Value(json!(minutes)))
        .retryable()
}

/// What a wait step of the `operation` watches from `now` on. `Err` says why it cannot.
pub(super) fn watched(
    operation: &str,
    input: &Map<String, Value>,
    now: Timestamp,
) -> Result<Watch, String> {
    let awaits = match operation {
        CHECKS => Awaits::Checks,
        REVIEW => Awaits::Review,
        other => return Err(unknown(other)),
    };
    let minutes = input.get(MINUTES).and_then(Value::as_u64);
    let minutes = minutes.and_then(|minutes| u32::try_from(minutes).ok());
    let watch = minutes.zip(input.get(PULL_REQUEST));
    let watch = watch.and_then(|(minutes, of)| Watch::new(awaits, of, minutes, now));
    watch.ok_or_else(|| "it was given no pull request.".to_owned())
}

fn unknown(operation: &str) -> String {
    format!(
        "this version of tern has no operation named {operation}. Update tern, or cancel the run."
    )
}

pub struct BuiltinSteps {
    workspaces: Arc<Workspaces>,
    pull_requests: Arc<dyn PullRequests>,
}

impl BuiltinSteps {
    pub fn new(workspaces: Arc<Workspaces>, pull_requests: Arc<dyn PullRequests>) -> Self {
        Self {
            workspaces,
            pull_requests,
        }
    }
}

impl Executor for BuiltinSteps {
    fn execute(&self, call: StepCall) -> Boxed<StepOutcome> {
        let workspaces = self.workspaces.clone();
        let pull_requests = self.pull_requests.clone();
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
                PREPARE => workspaces.prepared(&*pull_requests, &call).await,
                CREATE => workspaces.published(&*pull_requests, &call).await,
                other => Err(unknown(other)),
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

    fn look(&self, watch: Watch) -> Boxed<Result<Seen, Unread>> {
        let pull_requests = self.pull_requests.clone();
        Box::pin(async move { pull_requests.look(&watch).await })
    }
}
