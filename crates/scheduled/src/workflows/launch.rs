//! Starting a second opinion: who answers, the plan the server makes of it,
//! and what is sent to start the run.
//!
//! The name and the inputs are those of the server's template
//! (`crates/server-scheduled/src/workflows/templates/second_opinion.rs`). A
//! version keeps its inputs once it shipped, so this fills in the one version
//! it knows, also on a server that has later ones.

use serde_json::{Map, Value, json};
use tern_protocol::ids::ProjectId;
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowPlan, WorkflowPlanInput, WorkflowStartInput, WorkflowStepKind, WorkflowTemplate,
};
use tern_providers_interface::ModelChoice;
use tern_providers_interface::modes;
use uuid::Uuid;

/// The template's name.
pub const SECOND_OPINION: &str = "second-opinion";
const VERSION: u32 = 1;

/// How long the question may be, in UTF-16 units.
pub const QUESTION_LIMIT: usize = 20_000;
/// Asks for a plan before there is a question.
const NO_QUESTION_YET: &str = "?";
/// The mode the workflow's agents run in.
const RUNTIME_MODE: &str = "approval-required";

/// Whether a server with these `templates` can start a second opinion.
pub fn is_offered(templates: &[WorkflowTemplate]) -> bool {
    templates
        .iter()
        .any(|template| template.name == SECOND_OPINION && template.version == VERSION)
}

/// Those of `models` whose provider has the mode the agents run in, in which
/// they only read.
pub fn answering(models: Vec<ModelChoice>) -> Vec<ModelChoice> {
    let answers = |model: &ModelChoice| {
        modes::runtime_modes(model.runtime_modes.as_deref())
            .iter()
            .any(|mode| mode.id == RUNTIME_MODE)
    };
    models.into_iter().filter(answers).collect()
}

/// The model to answer beside `first` until the user picks one: another
/// provider's where there is one, since models of one provider tend to agree,
/// else another of the same provider, else `first` again.
pub fn second_model<'a>(
    models: &'a [ModelChoice],
    first: &ModelSelection,
) -> Option<&'a ModelChoice> {
    let answers = models.iter().find(|model| model.is(first));
    let current = || models.iter().filter(|model| !model.is_legacy);
    current()
        .find(|model| answers.is_some_and(|first| model.driver != first.driver))
        .or_else(|| current().find(|model| !model.is(first)))
        .or(answers)
}

/// Everything about a second opinion but its question.
#[derive(Debug, Clone, PartialEq)]
pub struct Setup {
    pub project: ProjectId,
    pub first: ModelSelection,
    pub second: ModelSelection,
    pub comparison: ModelSelection,
}

impl Setup {
    /// Asks for the plan of a run. It is the same whatever the question says,
    /// so it can be shown before one is written.
    pub fn plan(&self) -> WorkflowPlanInput {
        WorkflowPlanInput {
            workflow: SECOND_OPINION.into(),
            version: VERSION,
            input: self.input(NO_QUESTION_YET),
        }
    }

    fn input(&self, question: &str) -> Map<String, Value> {
        [
            ("project", json!(self.project)),
            ("question", json!(question)),
            ("firstModel", json!(self.first)),
            ("secondModel", json!(self.second)),
            ("comparisonModel", json!(self.comparison)),
        ]
        .map(|(name, value)| (name.to_owned(), value))
        .into_iter()
        .collect()
    }
}

/// Why a question cannot be asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionError {
    Empty,
    /// Longer than [`QUESTION_LIMIT`].
    TooLong,
}

/// The starts asked for from one launcher.
#[derive(Debug, Default)]
pub struct Starts {
    last: Option<WorkflowStartInput>,
}

impl Starts {
    /// What to send to start `setup` with `question`, whose first line names
    /// the run. Asked for again unchanged it keeps its key, so a start the
    /// server took after all makes no second run.
    pub fn next(
        &mut self,
        setup: &Setup,
        question: &str,
    ) -> Result<WorkflowStartInput, QuestionError> {
        let question = question.trim();
        if question.is_empty() {
            return Err(QuestionError::Empty);
        }
        if question.encode_utf16().count() > QUESTION_LIMIT {
            return Err(QuestionError::TooLong);
        }
        let input = setup.input(question);
        if let Some(last) = self.last.as_ref().filter(|last| last.input == input) {
            return Ok(last.clone());
        }
        let start = WorkflowStartInput {
            workflow: SECOND_OPINION.into(),
            version: VERSION,
            input,
            idempotency_key: Uuid::new_v4().to_string(),
            title: question.lines().next().map(str::to_owned),
        };
        self.last = Some(start.clone());
        Ok(start)
    }
}

/// How many times a run of `plan` asks an agent, when each step goes well the
/// first time.
pub fn agent_calls(plan: &WorkflowPlan) -> usize {
    let agents = plan.steps.iter();
    agents
        .filter(|step| step.kind == WorkflowStepKind::Agent)
        .count()
}

#[cfg(test)]
mod tests;
