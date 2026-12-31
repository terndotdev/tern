//! The composer's model picker over the agent of a workflow's step, which the
//! Workflows page has beside that step. It offers what a thread can run on, and
//! what is picked stays on the page until the user applies it.

use tern_providers::model_picker::ModelPickerState;
use tern_providers_view::model_picker::{Asks, Opened, Pick as PickModel, SetMode, SetOption};
use tern_scheduled::workflows::state::agents::{AgentEditing, Pick};
use tern_scheduled_view::workflows::planned_agent;
use tern_sidebar_view::footer::Shown;

use super::*;

#[cfg(test)]
mod tests;

/// The step that is picked on the page, if one is, which the picker is over. The thread on
/// screen is none of its business: the page can be over any.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::workspace) struct PickedStep {
    server: ServerId,
    step: Option<(WorkflowRunId, String)>,
}

impl Workspace {
    fn picked_step(&self) -> Option<PickedStep> {
        let run = self.active_run()?.old.workflows.open_run();
        Some(PickedStep {
            server: self.servers().active()?.id(),
            step: run.and_then(|run| Some((run.id().clone(), run.step()?.to_owned()))),
        })
    }

    /// The agent of the picked step, or the one the user picked for it.
    fn step_agent(&self) -> Option<&ModelSelection> {
        self.active_run()?.old.workflows.picked_agent()
    }

    /// What the picker offers for the picked step: nothing while it takes no
    /// other agent, when its button only names the one it has. `None` while the page is
    /// not open.
    fn step_agent_state(&self, cx: &App) -> Option<ModelPickerState> {
        self.state.workflows_page()?;
        let workflows = &self.active_run()?.old.workflows;
        let editing = workflows.open_run().and_then(|open| open.agent_edit());
        let is_planned = editing.is_some_and(|editing| editing.pick() == Some(&Pick::Planned));
        let offered = self.state.models().iter();
        let models = offered.filter(|_| workflows.can_pick_agent());
        Some(ModelPickerState {
            models: models.map(models::within_run_mode).collect(),
            unselected: is_planned.then(|| planned_agent(cx).to_string()),
            ..self.state.model_picker(self.step_agent().cloned())
        })
    }

    /// What the picker asks for `step`, which does nothing once another one is picked.
    fn step_agent_asks(&self, step: &PickedStep, cx: &Context<Self>) -> Asks {
        let (of_pick, of_option) = (step.clone(), step.clone());
        Asks {
            pick: self.sending(
                move |PickModel(choice)| (of_pick.clone(), choice),
                |this, (step, choice), _, cx| {
                    if this.picked_step() == Some(step) {
                        this.pick_step_agent(&choice, cx);
                    }
                },
                cx,
            ),
            star: self.stars(cx),
            set_option: self.sending(
                move |option| (of_option.clone(), option),
                |this, (step, SetOption { id, value }), _, cx| {
                    if this.picked_step() == Some(step) {
                        this.set_step_agent_option(&id, value, cx);
                    }
                },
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

    /// Gives the picker what it shows, if that or the step it is for is another by now. What
    /// it goes by is not in the state yet.
    pub(in crate::workspace) fn show_step_agent(&mut self, cx: &mut Context<Self>) {
        let state = self.step_agent_state(cx);
        let step = self.picked_step();
        let picker = &self.stage.pickers.step_agent;
        if picker.read(cx).shows() == state.as_ref() && step == self.stage.pickers.step {
            return;
        }
        let shown = state.zip(step.as_ref());
        let shown = shown.map(|(state, step)| (state, self.step_agent_asks(step, cx)));
        picker.update(cx, |picker, cx| picker.show(shown, cx));
        self.stage.pickers.step = step;
    }

    fn set_step_agent_option(&mut self, id: &str, value: OptionValue, cx: &mut Context<Self>) {
        if let Some(picked) = self.step_agent() {
            let next = models::with_option(picked, id, value);
            self.edit_step_agent(AgentEditing::Pick(Pick::Agent(next)), cx);
        }
    }

    pub(super) fn edit_step_agent(&mut self, editing: AgentEditing, cx: &mut Context<Self>) {
        if let Some(run) = self.active_run_mut() {
            run.old.workflows.edit_agent(editing);
            self.draw_workflows(cx);
        }
    }

    /// The user opened the picker, or closed it.
    fn look_for_step_agent(&mut self, open: bool, cx: &mut Context<Self>) {
        let editing = match open {
            true => AgentEditing::Start,
            false => AgentEditing::Stop,
        };
        self.edit_step_agent(editing, cx);
    }

    /// Picks `choice` for the step, with the options last chosen for it, as the
    /// composer's picker does. What a step gets changes none of those.
    fn pick_step_agent(&mut self, choice: &ModelChoice, cx: &mut Context<Self>) {
        let options = &prefs::get(cx).model_options;
        let agent = options.selection(choice, self.step_agent());
        self.edit_step_agent(AgentEditing::Pick(Pick::Agent(agent)), cx);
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
        if let Some(choice) = choice {
            self.pick_step_agent(&choice, cx);
        }
        true
    }

    pub(super) fn render_step_agent_picker(&self, cx: &App) -> Option<AnyElement> {
        let picker = &self.stage.pickers.step_agent;
        picker.read(cx).render_control(picker.clone(), cx)
    }
}
