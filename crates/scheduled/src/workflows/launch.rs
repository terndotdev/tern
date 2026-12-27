//! Having a workflow run: what it takes, which a person fills in, and what is
//! sent to start it now or to save a schedule that does.
//!
//! - What it takes is read as the form opens
//!   ([`super::server::startable`]), so it is that of the version a start
//!   names: of a definition, the one approved last.
//! - An agent is offered for a role only when it has every access mode the
//!   role's steps work in. The server would start the run all the same, and
//!   its step could not begin.
//! - What the person has not picked follows the project, and all of it is sent
//!   as it shows.

use std::collections::{BTreeSet, HashMap};

use serde_json::{Map, Value, json};
use tern_protocol::ids::{ProjectId, WorkflowTriggerId};
use tern_protocol::scheduled_task::Schedule;
use tern_protocol::server::WorkflowAutonomy;
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowDefinitionContent, WorkflowDefinitionStatus, WorkflowErrorReason, WorkflowInputKind,
    WorkflowPlan, WorkflowPlanStep, WorkflowStartInput, WorkflowStartKind, WorkflowStepKind,
    WorkflowTemplate, WorkflowTemplateInput, WorkflowTrigger, WorkflowTriggerSaveInput,
};
use tern_providers_interface::ModelChoice;
use tern_providers_interface::modes;
use uuid::Uuid;

use super::Failure;
use super::state::library::{Ask, Said, agent_words};

/// A workflow that can start: what it takes, and what its agents need.
#[derive(Debug, Clone, PartialEq)]
pub struct Startable {
    template: WorkflowTemplate,
    /// The access modes of the steps each input names the agent of.
    modes: HashMap<String, BTreeSet<String>>,
    /// Whether a step may send something where others see it.
    publishes: bool,
}

/// Why there is nothing to fill in.
#[derive(Debug, Clone, PartialEq)]
pub enum Unready {
    /// The server has no version of the workflow that can start.
    Gone,
    /// The server has no project, or no agent it can run now.
    NeedsProject,
    /// Only a person starts it: it takes no schedule, or a step may push or
    /// post and the user has not let schedules start those.
    ManualOnly,
    Failed(Failure),
}

impl From<Failure> for Unready {
    fn from(failure: Failure) -> Self {
        match failure.refusal() {
            Some(WorkflowErrorReason::NotFound) => Self::Gone,
            _ => Self::Failed(failure),
        }
    }
}

/// The steps of `plan` that agents do, each with its access mode. One that an
/// earlier step decides is left out: nothing is known of it before the run.
fn worked(plan: &WorkflowPlan) -> impl Iterator<Item = (&WorkflowPlanStep, &str)> {
    let steps = plan.steps.iter();
    let agents = steps.filter(|step| step.kind == WorkflowStepKind::Agent);
    agents.filter_map(|step| Some((step, step.access.as_ref()?.runtime_mode.as_deref()?)))
}

/// Whether a step of `plan` may send something where others see it.
fn publishes(plan: &WorkflowPlan) -> bool {
    let mut access = plan.steps.iter().filter_map(|step| step.access.as_ref());
    access.any(|access| access.publishes)
}

/// Whether both name the same model of the same provider.
fn same_model(one: &Value, other: &Value) -> bool {
    ["instanceId", "model"]
        .iter()
        .all(|key| one[*key] == other[*key])
}

impl Startable {
    /// What the server `said` as it was asked to `ask`. `None` when no version
    /// can start.
    pub(crate) fn of(ask: Ask, said: Said) -> Option<Self> {
        match (ask, said) {
            (_, Said::Definition(detail)) => {
                let content = match detail.definition.status {
                    WorkflowDefinitionStatus::Approved => detail.draft,
                    _ => detail.approved,
                };
                Some(Self::defined(content?))
            }
            (Ask::Plan(template, given), Said::Plan(plan)) => {
                Some(Self::built_in(*template, &given, &plan))
            }
            _ => None,
        }
    }

    /// A definition says which role does each step.
    fn defined(content: WorkflowDefinitionContent) -> Self {
        let mut modes: HashMap<String, BTreeSet<String>> = HashMap::new();
        for (step, mode) in worked(&content.plan) {
            if let Some(role) = agent_words(&content, &step.name, "role") {
                let modes = modes.entry(role.to_owned()).or_default();
                modes.insert(mode.to_owned());
            }
        }
        Self {
            publishes: publishes(&content.plan),
            template: content.template,
            modes,
        }
    }

    /// The steps of tern's own are told by the models they were planned with.
    /// An input whose model was `given` for another one too has what either
    /// needs.
    fn built_in(
        template: WorkflowTemplate,
        given: &Map<String, Value>,
        plan: &WorkflowPlan,
    ) -> Self {
        let needs = |input: &WorkflowTemplateInput| {
            let given = given.get(&input.name)?;
            let modes = worked(plan).filter(|(step, _)| {
                let planned = step.model_selection.as_ref();
                planned.is_some_and(|planned| same_model(&planned.0, given))
            });
            let modes = modes.map(|(_, mode)| mode.to_owned()).collect();
            Some((input.name.clone(), modes))
        };
        Self {
            modes: agents(&template).filter_map(needs).collect(),
            publishes: publishes(plan),
            template,
        }
    }

    pub fn template(&self) -> &WorkflowTemplate {
        &self.template
    }

    /// The same, unless the server would start none of it on a schedule with
    /// what the user lets workflows do.
    pub fn on_schedule(self, autonomy: WorkflowAutonomy) -> Result<Self, Unready> {
        let takes = self.template.starts.contains(&WorkflowStartKind::Schedule);
        match takes && (!self.publishes || autonomy.triggers_start) {
            true => Ok(self),
            false => Err(Unready::ManualOnly),
        }
    }

    /// Those of `models` that can do what `input` names an agent for.
    pub fn fitting(&self, input: &str, models: &[ModelChoice]) -> Vec<ModelChoice> {
        let needed = self.modes.get(input);
        let fits = |model: &&ModelChoice| {
            let has = modes::runtime_modes(model.runtime_modes.as_deref());
            let mut needed = needed.into_iter().flatten();
            needed.all(|needed| has.iter().any(|mode| mode.id == needed))
        };
        models.iter().filter(fits).cloned().collect()
    }
}

/// The inputs of `template` that name an agent, in the order to ask for them.
pub fn agents(template: &WorkflowTemplate) -> impl Iterator<Item = &WorkflowTemplateInput> {
    let inputs = template.inputs.iter();
    inputs.filter(|input| {
        matches!(
            input.kind,
            WorkflowInputKind::Model | WorkflowInputKind::ProjectModel
        )
    })
}

/// The model to work beside `first` until the user picks one: another
/// provider's where there is one, since models of one provider tend to agree,
/// else another of the same provider, else `first` again.
fn second_model<'a>(models: &'a [ModelChoice], first: &ModelSelection) -> Option<&'a ModelChoice> {
    let answers = models.iter().find(|model| model.is(first));
    let current = || models.iter().filter(|model| !model.is_legacy);
    current()
        .find(|model| answers.is_some_and(|first| model.driver != first.driver))
        .or_else(|| current().find(|model| !model.is(first)))
        .or(answers)
}

/// What a person picked of what a workflow takes. Its text is where they write
/// it.
#[derive(Debug, Clone, PartialEq)]
pub struct Filled {
    startable: Startable,
    project: Option<ProjectId>,
    agents: HashMap<String, ModelSelection>,
}

/// What a server has for a run to work with.
pub struct Offered<'a> {
    /// The models of the providers that can run now.
    pub models: &'a [ModelChoice],
    /// The model a new thread of the project starts with.
    pub own: Option<ModelSelection>,
    /// The selection that picks a model, with the options the user last chose
    /// for it.
    pub select: &'a dyn Fn(&ModelChoice) -> ModelSelection,
}

/// Why nothing can be sent yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    /// By its name.
    pub input: String,
    pub why: Why,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Empty,
    /// The most it takes, in UTF-16 units.
    TooLong(u32),
    NoProject,
    NoAgent,
    /// It takes something a newer server added.
    Unknown,
}

impl Filled {
    pub fn new(startable: Startable) -> Self {
        Self {
            startable,
            project: None,
            agents: HashMap::new(),
        }
    }

    /// What a saved schedule starts its runs with, as far as the version of now
    /// takes the same.
    pub fn of(startable: Startable, given: &Map<String, Value>) -> Self {
        let inputs = startable.template.inputs.iter();
        let project = inputs.clone().find_map(|input| {
            let given = given.get(&input.name)?.as_str()?;
            (input.kind == WorkflowInputKind::Project).then(|| ProjectId(given.to_owned()))
        });
        let agents = agents(&startable.template).filter_map(|input| {
            let given = given.get(&input.name).filter(|given| given.is_object())?;
            Some((input.name.clone(), ModelSelection(given.clone())))
        });
        Self {
            project,
            agents: agents.collect(),
            startable,
        }
    }

    pub fn startable(&self) -> &Startable {
        &self.startable
    }

    pub fn pick_project(&mut self, project: ProjectId) {
        self.project = Some(project);
    }

    pub fn pick_agent(&mut self, input: &str, agent: ModelSelection) {
        self.agents.insert(input.to_owned(), agent);
    }

    /// The project it works in: the picked one, else the `current` one the user
    /// came from, else the first of those `listed`. One that is no longer
    /// listed leaves it to the user to pick another.
    pub fn project<'a>(
        &'a self,
        listed: impl Iterator<Item = &'a ProjectId> + Clone,
        current: Option<&ProjectId>,
    ) -> Option<&'a ProjectId> {
        let among = |id: &ProjectId| listed.clone().find(|project| *project == id);
        match &self.project {
            Some(picked) => among(picked),
            None => current.and_then(among).or_else(|| listed.clone().next()),
        }
    }

    /// The agent of each input that names one. Until the user picks one, it is
    /// the definition's own, else the project's, and another provider's where
    /// the workflow has two do the same. `None` where none of them can.
    pub fn agents(&self, offered: &Offered) -> Vec<(&str, Option<ModelSelection>)> {
        // The first one that a start has to name.
        let mut first: Option<ModelSelection> = None;
        let mut agent = |input: &WorkflowTemplateInput| {
            if let Some(picked) = self.agents.get(&input.name) {
                return Some(picked.clone());
            }
            let fitting = self.startable.fitting(&input.name, offered.models);
            let listed = |agent: &ModelSelection| fitting.iter().any(|model| model.is(agent));
            if let Some(own) = &input.default_model {
                return Some(own.clone()).filter(listed);
            }
            let beside = first
                .as_ref()
                .filter(|_| input.kind == WorkflowInputKind::Model);
            let beside = beside.and_then(|first| second_model(&fitting, first));
            if let Some(beside) = beside {
                return Some((offered.select)(beside));
            }
            let own = offered.own.clone().filter(listed);
            let any = || {
                let mut current = fitting.iter().filter(|model| !model.is_legacy);
                current.next().or(fitting.first()).map(offered.select)
            };
            let unpicked = own.or_else(any);
            if input.kind == WorkflowInputKind::Model {
                first = unpicked.clone();
            }
            unpicked
        };
        let inputs = agents(&self.startable.template);
        inputs
            .map(|input| (input.name.as_str(), agent(input)))
            .collect()
    }

    /// What a run takes, by name, with the `project` and the `agents` that show
    /// and the `text` written for an input. What a start can leave out is left
    /// out when it is empty.
    pub fn input(
        &self,
        project: Option<&ProjectId>,
        agents: &[(&str, Option<ModelSelection>)],
        text: impl Fn(&str) -> String,
    ) -> Result<Map<String, Value>, Missing> {
        let mut taken = Map::new();
        for input in &self.startable.template.inputs {
            let value = match input.kind {
                WorkflowInputKind::Project => project.map(|id| json!(id)).ok_or(Why::NoProject),
                WorkflowInputKind::Model | WorkflowInputKind::ProjectModel => {
                    let agent = agents.iter().find(|(name, _)| *name == input.name);
                    let agent = agent.and_then(|(_, agent)| agent.as_ref());
                    agent.map(|agent| json!(agent)).ok_or(Why::NoAgent)
                }
                WorkflowInputKind::Text => {
                    let text = text(&input.name);
                    let text = text.trim();
                    match input.max_length {
                        _ if text.is_empty() => Err(Why::Empty),
                        Some(most) if text.encode_utf16().count() > most as usize => {
                            Err(Why::TooLong(most))
                        }
                        _ => Ok(json!(text)),
                    }
                }
                WorkflowInputKind::Unknown => Err(Why::Unknown),
            };
            match value {
                Ok(value) => {
                    taken.insert(input.name.clone(), value);
                }
                Err(why) if input.required || matches!(why, Why::TooLong(_)) => {
                    let input = input.name.clone();
                    return Err(Missing { input, why });
                }
                Err(_) => {}
            }
        }
        Ok(taken)
    }

    /// What a run with this `input` is called: the first line of what the user
    /// wrote for it. `None` leaves it to the server.
    fn title(&self, input: &Map<String, Value>) -> Option<String> {
        let mut inputs = self.startable.template.inputs.iter();
        let text = inputs.find(|input| input.required && input.kind == WorkflowInputKind::Text)?;
        let line = input.get(&text.name)?.as_str()?.lines().next()?;
        Some(line.to_owned())
    }
}

/// The starts asked for from one form.
#[derive(Debug, Default)]
pub struct Starts {
    last: Option<WorkflowStartInput>,
}

impl Starts {
    /// What to send to start what is `filled` in with `input`. Asked for again
    /// unchanged it keeps its key, so a start the server took after all makes
    /// no second run.
    pub fn next(&mut self, filled: &Filled, input: Map<String, Value>) -> WorkflowStartInput {
        if let Some(last) = self.last.as_ref().filter(|last| last.input == input) {
            return last.clone();
        }
        let template = &filled.startable.template;
        let start = WorkflowStartInput {
            workflow: template.name.clone(),
            version: template.version,
            title: filled.title(&input),
            input,
            idempotency_key: Uuid::new_v4().to_string(),
        };
        self.last = Some(start.clone());
        start
    }
}

/// A schedule as a form writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scheduling {
    trigger: WorkflowTriggerId,
    /// The [`WorkflowTrigger::configuration_version`] an edit was made from.
    made_from: Option<u32>,
    enabled: bool,
}

impl Scheduling {
    /// A new one, which is on.
    pub fn new() -> Self {
        Self {
            trigger: WorkflowTriggerId(Uuid::new_v4().to_string()),
            made_from: None,
            enabled: true,
        }
    }

    /// An edit of `trigger`, which stays on or off.
    pub fn of(trigger: &WorkflowTrigger) -> Self {
        Self {
            trigger: trigger.trigger_id.clone(),
            made_from: Some(trigger.configuration_version),
            enabled: trigger.enabled,
        }
    }

    /// What saves it, with runs that start as `filled` in with `input` and are
    /// called `title`. An edit has it start the version of now.
    pub fn save(
        &self,
        filled: &Filled,
        input: Map<String, Value>,
        title: &str,
        schedule: Schedule,
    ) -> WorkflowTriggerSaveInput {
        let template = &filled.startable.template;
        WorkflowTriggerSaveInput {
            trigger_id: self.trigger.clone(),
            configuration_version: self.made_from,
            workflow: template.name.clone(),
            version: template.version,
            input,
            title: Some(title.trim().to_owned()).filter(|title| !title.is_empty()),
            schedule,
            // No form fills in a filter yet, and the server refuses an edit that drops one.
            github: None,
            enabled: self.enabled,
        }
    }
}

impl Default for Scheduling {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
