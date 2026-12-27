//! Another agent for a step of the open run: for one that has not started, or
//! for one that failed as it is tried again.
//!
//! - What the user picks changes nothing until it is sent, and goes once they
//!   turn to another step. It stays while the connection is down.
//! - A change names the agent that each step has here, so the server refuses
//!   one that would undo what someone else changed meanwhile.
//! - A step can start while the user is still picking. There is nothing left to
//!   pick for then, and [`OpenRun::missed`] says why.
//! - A step that works through a list takes an agent for all of its workers.
//!   Once the list is there they take its place, also as the picked step, and
//!   each takes its own.
//! - Without a connection, or while the run may have changed since it was read,
//!   nothing can be picked.

use tern_protocol::ids::WorkflowRunId;
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowAgentLock, WorkflowErrorReason, WorkflowPlanStep, WorkflowRunDetail, WorkflowRunRef,
    WorkflowRunStatus, WorkflowStepAgentChange, WorkflowStepAgentsInput,
};

use super::{OpenRun, Sent, Workflows};
use crate::workflows::steps::{Step, StepAgent, in_place_of, role, steps};
use crate::workflows::{Command, Failure, has_ended};

/// What the user picked for a step.
#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    Agent(ModelSelection),
    /// The agent the run's plan gives it. The server knows which that is.
    Planned,
}

/// The steps a pick is for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Reach {
    /// The one it was picked at.
    #[default]
    Step,
    /// Every step that has not started and does the same in its own round.
    Role,
}

/// What the user does about the agent of the picked step.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentEditing {
    /// Looks for another one.
    Start,
    /// Stops looking. What was picked stays.
    Stop,
    Pick(Pick),
    Reach(Reach),
    /// Leaves it as it is, and puts away why it was missed.
    Leave,
}

/// Another agent for a step, as far as the user picked it.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentEdit {
    step: String,
    again: bool,
    pick: Option<Pick>,
    reach: Reach,
}

impl AgentEdit {
    pub fn step(&self) -> &str {
        &self.step
    }

    /// Whether the step failed and is tried again with what is picked.
    pub fn is_retry(&self) -> bool {
        self.again
    }

    pub fn pick(&self) -> Option<&Pick> {
        self.pick.as_ref()
    }

    pub fn reach(&self) -> Reach {
        self.reach
    }
}

/// Why a step kept its agent, though the user was picking another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missed {
    /// The step started first.
    Started,
    /// One of the steps the pick was for did, so none of them changed.
    OneStarted,
    /// The run went on already, so the step is tried again as it was.
    GoesOn,
    /// The step has become one for each item of its list, each with an agent.
    Divided,
    /// The run ended, or went on without the step.
    NeverRuns,
}

impl OpenRun {
    /// What the user is picking for the picked step.
    pub fn agent_edit(&self) -> Option<&AgentEdit> {
        self.agent_edit.as_ref()
    }

    /// Why the picked step kept its agent, until the user puts it away.
    pub fn missed(&self) -> Option<Missed> {
        self.missed
    }

    /// Whether what the user is picking says how `sent` went.
    pub(super) fn picks_what(&self, sent: &Sent) -> bool {
        let edit = self.agent_edit.as_ref().zip(sent.command.agents());
        edit.is_some_and(|(edit, input)| {
            input.run_id == self.id && input.changes.iter().any(|change| change.step == edit.step)
        })
    }

    /// Whether the run has the agents that `input` gives its steps. One that
    /// leaves a step to the plan does not say which agent that is.
    fn has_agents(&self, input: &WorkflowStepAgentsInput) -> bool {
        let plan = self.detail().and_then(|detail| detail.plan.as_ref());
        input.run_id == self.id
            && plan.is_some_and(|plan| {
                input.changes.iter().all(|change| {
                    // Workers take the agent of the step whose place they took.
                    let is_changed = |step: &&WorkflowPlanStep| {
                        let list = step.fan_out.as_ref().map(|list| &list.step);
                        step.name == change.step || list == Some(&change.step)
                    };
                    let mut steps = plan.steps.iter().filter(is_changed).peekable();
                    change.model_selection.is_some()
                        && steps.peek().is_some()
                        && steps.all(|step| step.model_selection == change.model_selection)
                })
            })
    }
}

impl Workflows {
    /// The open run as its server has it now. `None` while it may have changed
    /// since it was read, and without a connection.
    fn current_detail(&self) -> Option<&WorkflowRunDetail> {
        let open = self.open.as_ref().filter(|open| open.fresh)?;
        open.detail().filter(|_| self.can_decide())
    }

    /// The step `name` of the open run, and whether it takes another agent.
    fn step_agent(&self, name: &str) -> Option<(Step<'_>, StepAgent)> {
        let detail = self.open.as_ref()?.detail()?;
        let step = steps(detail).into_iter().find(|step| step.name == name)?;
        Some((step, step.agent(&detail.run)?))
    }

    /// Whether the user can pick an agent for the picked step now. One that
    /// failed takes one once they asked to try it again, unless the run is
    /// already asked to go on.
    pub fn can_pick_agent(&self) -> bool {
        let picked = self.open.as_ref().and_then(OpenRun::step);
        let agent = picked.and_then(|step| self.step_agent(step));
        let takes = match agent {
            Some((_, StepAgent::Open)) => true,
            Some((_, StepAgent::OnRetry)) => {
                let goes_on = |command: &Command| matches!(command, Command::Resume(_));
                self.agent_edit().is_some() && !self.is_sending(goes_on)
            }
            _ => false,
        };
        takes && self.current_detail().is_some() && !self.is_changing_agents()
    }

    /// Whether a command on the open run that `which` picks is on its way.
    fn is_sending(&self, which: impl Fn(&Command) -> bool) -> bool {
        self.open_id().is_some_and(|run| {
            let mut sent = self.commands_on(run);
            sent.any(|sent| sent.failure.is_none() && which(&sent.command))
        })
    }

    fn agent_edit(&self) -> Option<&AgentEdit> {
        self.open.as_ref()?.agent_edit()
    }

    /// The agent that the picked step has, or would with what the user picked.
    /// `None` when neither is known here.
    pub fn picked_agent(&self) -> Option<&ModelSelection> {
        match self.agent_edit().and_then(AgentEdit::pick) {
            Some(Pick::Agent(agent)) => Some(agent),
            Some(Pick::Planned) => None,
            None => {
                let (step, _) = self.step_agent(self.open.as_ref()?.step()?)?;
                step.planned?.model_selection.as_ref()
            }
        }
    }

    /// Takes in what the user does about the agent of the picked step. While a
    /// change is on its way, what was sent stays.
    pub fn edit_agent(&mut self, editing: AgentEditing) {
        if self.is_changing_agents() {
            return;
        }
        // Why the last try failed is not about what is picked now.
        if !matches!(editing, AgentEditing::Start | AgentEditing::Stop) {
            self.forget_failed_change();
        }
        match editing {
            AgentEditing::Start => self.start_agent_edit(),
            AgentEditing::Stop => {
                if self
                    .agent_edit()
                    .is_some_and(|edit| edit.pick.is_none() && !edit.again)
                {
                    self.leave_agent();
                }
            }
            AgentEditing::Pick(pick) => {
                self.start_agent_edit();
                if let Some(edit) = self.agent_edit_mut() {
                    edit.pick = Some(pick);
                }
            }
            AgentEditing::Reach(reach) => {
                if let Some(edit) = self.agent_edit_mut() {
                    edit.reach = reach;
                }
            }
            AgentEditing::Leave => self.leave_agent(),
        }
    }

    fn agent_edit_mut(&mut self) -> Option<&mut AgentEdit> {
        self.open.as_mut()?.agent_edit.as_mut()
    }

    fn start_agent_edit(&mut self) {
        let picked = self.open.as_ref().and_then(OpenRun::step);
        let Some(step) = picked.map(str::to_owned) else {
            return;
        };
        if self.agent_edit().is_some_and(|edit| edit.step == step)
            || self.current_detail().is_none()
        {
            return;
        }
        let again = match self.step_agent(&step) {
            Some((_, StepAgent::Open)) => false,
            Some((_, StepAgent::OnRetry)) => true,
            _ => return,
        };
        if let Some(open) = &mut self.open {
            open.missed = None;
            open.agent_edit = Some(AgentEdit {
                step,
                again,
                pick: None,
                reach: Reach::default(),
            });
        }
    }

    /// Lets go of what the user picked and of why it was missed.
    pub(super) fn leave_agent(&mut self) {
        if let Some(open) = &mut self.open {
            open.agent_edit = None;
            open.missed = None;
        }
    }

    /// Puts away a change that failed, while what the user is picking says so.
    pub(super) fn forget_failed_change(&mut self) {
        let Some(open) = &self.open else { return };
        self.commands
            .retain(|sent| sent.failure.is_none() || !open.picks_what(sent));
    }

    /// The steps that do what the picked one does and have not started, that
    /// one included, in the order of the plan. Empty when it has started.
    pub fn steps_of_role(&self) -> Vec<Step<'_>> {
        let picked = self.open.as_ref().and_then(OpenRun::step);
        let detail = self.open.as_ref().and_then(OpenRun::detail);
        let (Some(picked), Some(detail)) = (picked, detail) else {
            return Vec::new();
        };
        let Some(plan) = &detail.plan else {
            return Vec::new();
        };
        let does = |step: &str| {
            role(&detail.run.workflow, plan, step) == role(&detail.run.workflow, plan, picked)
        };
        let left: Vec<Step<'_>> = steps(detail)
            .into_iter()
            .filter(|step| step.agent(&detail.run) == Some(StepAgent::Open) && does(step.name))
            .collect();
        match left.iter().any(|step| step.name == picked) {
            true => left,
            false => Vec::new(),
        }
    }

    /// The command that gives the steps the agent the user picked, all of them
    /// or none. `None` until they picked one that changes something.
    pub fn change_agents(&self) -> Option<Command> {
        let edit = self.agent_edit().filter(|_| self.can_pick_agent())?;
        let picked = match edit.pick()? {
            Pick::Agent(agent) => Some(agent),
            Pick::Planned => None,
        };
        let steps = match edit.reach {
            Reach::Role if !edit.again => self.steps_of_role(),
            _ => self
                .step_agent(&edit.step)
                .into_iter()
                .map(|(step, _)| step)
                .collect(),
        };
        let changes: Vec<WorkflowStepAgentChange> = steps
            .into_iter()
            .filter_map(|step| {
                Some(WorkflowStepAgentChange {
                    step: step.name.to_owned(),
                    expected: step.planned?.model_selection.clone(),
                    model_selection: picked.cloned(),
                })
            })
            .collect();
        // Only the server knows whether a step has the plan's agent.
        let same = |change: &WorkflowStepAgentChange| {
            picked.is_some() && change.expected == change.model_selection
        };
        if changes.iter().all(same) {
            return None;
        }
        let input = WorkflowStepAgentsInput {
            run_id: self.open_id()?.clone(),
            changes,
        };
        Some(match edit.again {
            true => Command::RetryWithAgents(input),
            false => Command::SetAgents(input),
        })
    }

    /// Whether a change of the open run's agents is on its way.
    pub fn is_changing_agents(&self) -> bool {
        self.is_sending(|command| command.agents().is_some())
    }

    /// Why the agent the user picked was not given to the step, or may not have
    /// been.
    pub fn failed_change(&self) -> Option<&Failure> {
        let open = self.open.as_ref()?;
        let mut sent = self.commands.iter().filter(|sent| open.picks_what(sent));
        sent.find_map(Sent::failure)
    }

    /// Whether the server can change the agents of the open run's steps, and
    /// with them pause the run. An older one says of no step that it can.
    fn changes_agents(&self) -> bool {
        let detail = self.open.as_ref().and_then(OpenRun::detail);
        let mut steps = detail
            .and_then(|detail| detail.plan.as_ref())
            .into_iter()
            .flat_map(|plan| &plan.steps);
        steps.any(|step| step.agent_editable || step.agent_lock.is_some())
    }

    /// Whether the server can pause `run`. The steps of the open one say so.
    /// Those of another did not come, but every release that keeps definitions
    /// can.
    fn can_pause(&self, run: &WorkflowRunId) -> bool {
        if self.open_id() == Some(run) {
            self.changes_agents()
        } else {
            self.library.is_some()
        }
    }

    /// The command that has `run` start no further step. `None` once it is
    /// paused or has ended, while its server lacks its workflow, and with a
    /// server that cannot pause it.
    pub fn pause(&self, run: &WorkflowRunId) -> Option<Command> {
        let run = self.run(run)?;
        let goes_on = !has_ended(run) && run.status != WorkflowRunStatus::Paused && !run.retired;
        (goes_on && self.can_pause(&run.run_id)).then(|| {
            Command::Pause(WorkflowRunRef {
                run_id: run.run_id.clone(),
            })
        })
    }

    /// Goes to a worker when they took the place of the picked step.
    pub(super) fn follow_workers(&mut self) {
        let Some(open) = &mut self.open else { return };
        let picked = open.detail.as_ref().zip(open.step.as_deref());
        let worker = picked.and_then(|(detail, step)| in_place_of(detail, step));
        if let Some(worker) = worker.map(|worker| worker.name.to_owned()) {
            open.step = Some(worker);
        }
    }

    /// Whether workers took the place of the step `name`.
    fn is_divided(&self, name: &str) -> bool {
        let detail = self.open.as_ref().and_then(OpenRun::detail);
        detail.is_some_and(|detail| in_place_of(detail, name).is_some())
    }

    /// Lets go of what the user is picking once its step does not take it any
    /// more, and of a change nobody knew the end of once the run has it.
    pub(super) fn follow_agents(&mut self) {
        // Its answer says how it went.
        if self.is_changing_agents() {
            return;
        }
        let Some(open) = &self.open else { return };
        let arrived = self.commands.iter().find(|sent| {
            let given = sent.command.agents();
            sent.failure == Some(Failure::Unanswered)
                && given.is_some_and(|given| open.fresh && open.has_agents(given))
        });
        if let Some((arrived, picked)) = arrived.map(|sent| (sent.id, open.picks_what(sent))) {
            self.commands.retain(|sent| sent.id != arrived);
            if picked {
                self.leave_agent();
                return;
            }
        }
        let Some(open) = &self.open else { return };
        let Some(edit) = open.agent_edit() else {
            return;
        };
        let agent = self.step_agent(&edit.step).map(|(_, agent)| agent);
        let missed = match agent {
            Some(StepAgent::Open) if !edit.again => return,
            Some(StepAgent::OnRetry) if edit.again => return,
            None if self.is_divided(&edit.step) => Missed::Divided,
            None | Some(StepAgent::Locked(WorkflowAgentLock::Ended)) => Missed::NeverRuns,
            Some(_) if edit.again => Missed::GoesOn,
            Some(_) => Missed::Started,
        };
        self.miss(missed);
    }

    /// Closes what the user is picking and says why.
    fn miss(&mut self, missed: Missed) {
        self.forget_failed_change();
        if let Some(open) = &mut self.open {
            open.agent_edit = None;
            open.missed = Some(missed);
        }
    }

    /// Takes in that the server gave steps the agents of `command`.
    pub(super) fn agents_changed(&mut self, command: &Command) {
        if command.run() == self.open_id() && command.agents().is_some() {
            self.leave_agent();
        }
    }

    /// Takes in why the server did not do what the change at `index` of the
    /// commands asked, and says whether what the user was picking is over for
    /// that.
    pub(super) fn missed_change(&mut self, index: usize, failure: &Failure) -> bool {
        let sent = &self.commands[index];
        let open = self.open.as_ref();
        let edit = open
            .filter(|open| open.picks_what(sent))
            .and_then(OpenRun::agent_edit);
        let Some(edit) = edit else { return false };
        let missed = match failure.refusal() {
            Some(WorkflowErrorReason::Started) if edit.again => Missed::GoesOn,
            Some(WorkflowErrorReason::Started) if edit.reach == Reach::Role => Missed::OneStarted,
            Some(WorkflowErrorReason::Started) => Missed::Started,
            Some(WorkflowErrorReason::Ended) => Missed::NeverRuns,
            Some(WorkflowErrorReason::Stale) if self.is_divided(&edit.step) => Missed::Divided,
            _ => return false,
        };
        self.commands.remove(index);
        self.miss(missed);
        true
    }
}

#[cfg(test)]
mod tests;
