//! The model picker of the step that is picked on the page of the workflows. It offers what a
//! thread can run on, and what is picked waits in the run until the user applies it.

use tern_l10n::Locale;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::shell::ModelSelection;
use tern_providers::model_picker::ModelPickerState;
use tern_providers::models::{self, ModelChoice, OptionValue};
use tern_scheduled::workflows::state::Workflows;
use tern_scheduled::workflows::state::agents::{AgentEditing, Pick};

use super::{Server, ServerId, State};

/// The step that is picked on the page, if one is. The thread on screen is none of its
/// business: the page can be over any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedStep {
    server: ServerId,
    step: Option<(WorkflowRunId, String)>,
}

/// What the picker shows, and the step it is for. The steps of two servers can show the same.
#[derive(Debug, Clone, PartialEq)]
pub struct StepAgent {
    pub step: PickedStep,
    /// It offers nothing while the step takes no other agent, when its button only names the
    /// one it has.
    pub picker: ModelPickerState,
    /// Whether the user gave the step back the agent of its run's plan, which only the
    /// server knows. The window has the words for that.
    pub is_planned: bool,
    pub locale: Locale,
}

/// What the user picks in it for a step. It counts only while that is the picked one.
pub enum StepAgentPick {
    /// With the options last chosen for it, as in the picker of the composer. What a step
    /// gets changes none of those.
    Model(ModelChoice),
    Option {
        id: String,
        value: OptionValue,
    },
}

impl State {
    fn picked_step(&self) -> Option<PickedStep> {
        let server = self.servers.active()?;
        let run = server.workflows().open_run();
        Some(PickedStep {
            server: server.id(),
            step: run.and_then(|run| Some((run.id().clone(), run.step()?.to_owned()))),
        })
    }

    /// What the picker shows, for as long as there is the page.
    pub fn step_agent(&self) -> Option<StepAgent> {
        self.workflows_page()?;
        let workflows = self.workflows()?;
        let models = self.servers.active().and_then(Server::models);
        let editing = workflows.open_run().and_then(|open| open.agent_edit());
        let selection = workflows.picked_agent().cloned();
        Some(StepAgent {
            step: self.picked_step()?,
            picker: models.map_or_else(ModelPickerState::default, |models| {
                models.step_picker(selection, workflows.can_pick_agent())
            }),
            is_planned: editing.is_some_and(|editing| editing.pick() == Some(&Pick::Planned)),
            locale: self.window.locale(),
        })
    }

    pub(super) fn pick_step_agent(&mut self, step: &PickedStep, pick: StepAgentPick) {
        if self.picked_step().as_ref() != Some(step) {
            return;
        }
        let current = self.workflows().and_then(Workflows::picked_agent);
        let agent: Option<ModelSelection> = match pick {
            StepAgentPick::Model(choice) => {
                Some(self.window.model_options().selection(&choice, current))
            }
            StepAgentPick::Option { id, value } => {
                current.map(|current| models::with_option(current, &id, value))
            }
        };
        if let Some(agent) = agent {
            let editing = AgentEditing::Pick(Pick::Agent(agent));
            self.change_runs(|runs| runs.edit_agent(editing));
        }
    }
}
