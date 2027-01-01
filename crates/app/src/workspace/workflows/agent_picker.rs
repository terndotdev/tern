//! The composer's model picker over the agent of a workflow's step, which the
//! Workflows page has beside that step. It offers what a thread can run on, and
//! what is picked stays on the page until the user applies it.

use tern_providers::model_picker::ModelPickerState;
use tern_providers_view::model_picker::{Asks, Opened, Pick as PickModel, SetMode, SetOption};
use tern_scheduled::workflows::state::agents::AgentEditing;
use tern_scheduled_view::workflows::planned_agent;
use tern_sidebar_view::footer::Shown;

use super::*;
use crate::state::{PickedStep, StepAgent, StepAgentPick, WorkflowsChange};

#[cfg(test)]
mod tests;

impl Workspace {
    /// What the picker asks for `step`, which does nothing once another one is picked.
    fn step_agent_asks(&self, step: &PickedStep, cx: &Context<Self>) -> Asks {
        let (of_pick, of_option) = (step.clone(), step.clone());
        let pick = |this: &mut Self, (step, pick), _: &mut Window, cx: &mut Context<Self>| {
            this.change_workflows(WorkflowsChange::PickAgent { step, pick }, cx);
        };
        Asks {
            pick: self.sending(
                move |PickModel(choice)| (of_pick.clone(), StepAgentPick::Model(choice)),
                pick,
                cx,
            ),
            star: self.stars(cx),
            set_option: self.sending(
                move |SetOption { id, value }| {
                    (of_option.clone(), StepAgentPick::Option { id, value })
                },
                pick,
                cx,
            ),
            // A step runs in the mode of its run, so there is none to pick.
            set_mode: self.sending(|SetMode(_)| (), |_, (), _, _| {}, cx),
            opened: Some(self.sending(
                |opened| opened,
                |this, Opened(open), _, cx| this.look_for_step_agent(open, cx),
                cx,
            )),
        }
    }

    /// Gives the picker what it shows, if that or the step it is for is another by now.
    pub(in crate::workspace) fn show_step_agent(&mut self, cx: &mut Context<Self>) {
        let step_agent = self.state.step_agent();
        if step_agent == self.shown.step_agent {
            return;
        }
        let shown = step_agent.as_ref().map(|shown| {
            let StepAgent {
                step,
                picker,
                is_planned,
                // The words are those of the window by now.
                locale: _,
            } = shown;
            let state = ModelPickerState {
                unselected: is_planned.then(|| planned_agent(cx).to_string()),
                ..picker.clone()
            };
            (state, self.step_agent_asks(step, cx))
        });
        let picker = &self.stage.pickers.step_agent;
        picker.update(cx, |picker, cx| picker.show(shown, cx));
        self.shown.step_agent = step_agent;
    }

    /// The user opened the picker, or closed it.
    fn look_for_step_agent(&mut self, open: bool, cx: &mut Context<Self>) {
        let editing = match open {
            true => AgentEditing::Start,
            false => AgentEditing::Stop,
        };
        self.change_workflows(WorkflowsChange::User(Doing::EditAgent(editing)), cx);
    }

    /// Opens the picker or closes it.
    pub(super) fn set_step_agent_picker_open(
        &mut self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_step_agent(cx);
        let picker = &self.stage.pickers.step_agent;
        let changed = picker.update(cx, |picker, cx| picker.set_open(open, window, cx));
        if changed {
            self.look_for_step_agent(open, cx);
        }
    }

    /// Picks the `n`th model the open picker lists. `false` when none is open on
    /// screen.
    pub(in crate::workspace) fn step_agent_jump(
        &mut self,
        n: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let shows = self.shown() == Shown::Workflows;
        let picker = &self.stage.pickers.step_agent;
        if !shows || !picker.read(cx).is_open() {
            return false;
        }
        let choice = picker.update(cx, |picker, cx| picker.jump(n, cx));
        let step = self
            .shown
            .step_agent
            .as_ref()
            .map(|shown| shown.step.clone());
        if let Some((step, choice)) = step.zip(choice) {
            let pick = StepAgentPick::Model(choice);
            self.change_workflows(WorkflowsChange::PickAgent { step, pick }, cx);
        }
        true
    }

    pub(super) fn render_step_agent_picker(&self, cx: &App) -> Option<AnyElement> {
        let picker = &self.stage.pickers.step_agent;
        picker.read(cx).render_control(picker.clone(), cx)
    }
}
