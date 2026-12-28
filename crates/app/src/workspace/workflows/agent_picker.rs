//! The composer's model picker over the agent of a workflow's step, which the
//! Workflows page has beside that step. It offers what a thread can run on, and
//! what is picked stays on the page until the user applies it.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use tern_providers_view::model_picker::{ModelPicker, ModelPickerHost, ModelPickerState};
use tern_scheduled::workflows::state::agents::{AgentEditing, Pick};
use tern_scheduled_view::workflows::planned_agent;
use tern_sidebar_view::footer::Shown;

use super::*;

#[cfg(test)]
mod tests;

pub(in crate::workspace) fn new(
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<ModelPicker> {
    let host = StepAgentHost(cx.weak_entity());
    cx.new(|cx| ModelPicker::new(host, window, cx))
}

struct StepAgentHost(WeakEntity<Workspace>);

impl StepAgentHost {
    fn update(&self, cx: &mut App, change: impl FnOnce(&mut Workspace, &mut Context<Workspace>)) {
        let _ = self.0.update(cx, change);
    }
}

impl ModelPickerHost for StepAgentHost {
    fn state(&self, cx: &App) -> ModelPickerState {
        let workspace = self.0.upgrade();
        workspace.map_or_else(ModelPickerState::default, |workspace| {
            workspace.read(cx).step_agent_state()
        })
    }

    fn on_open_change(&self, open: bool, _: &mut Window, cx: &mut App) {
        self.update(cx, |workspace, cx| workspace.look_for_step_agent(open, cx));
    }

    fn pick_model(&self, choice: &ModelChoice, cx: &mut App) {
        self.update(cx, |workspace, cx| workspace.pick_step_agent(choice, cx));
    }

    fn toggle_favorite(&self, choice: &ModelChoice, favorite: bool, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.set_favorite_choice(choice, favorite, cx);
            workspace.draw_workflows(cx);
        });
    }

    fn set_option(&self, id: &str, value: OptionValue, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            let picked = workspace.step_agent().cloned();
            if let Some(picked) = picked {
                let next = models::with_option(&picked, id, value);
                workspace.edit_step_agent(AgentEditing::Pick(Pick::Agent(next)), cx);
            }
        });
    }

    fn unselected_label(&self, cx: &App) -> Option<SharedString> {
        let workspace = self.0.upgrade()?.read(cx);
        let open = workspace.servers.active()?.workflows.open_run()?;
        let planned = open.agent_edit()?.pick() == Some(&Pick::Planned);
        planned.then(|| planned_agent(cx).into())
    }

    fn anchor(&self) -> Anchor {
        // Below its button in the panel, so what is said above it of the step
        // stays in view.
        Anchor::TopLeft
    }
}

impl Workspace {
    /// The agent of the picked step, or the one the user picked for it.
    fn step_agent(&self) -> Option<&ModelSelection> {
        self.servers.active()?.workflows.picked_agent()
    }

    /// What the picker offers for the picked step: nothing while it takes no
    /// other agent, when its button only names the one it has.
    fn step_agent_state(&self) -> ModelPickerState {
        let server = self.servers.active();
        let takes = server.is_some_and(|server| server.workflows.can_pick_agent());
        let models = self.models.iter().filter(|_| takes);
        ModelPickerState {
            enabled: server.is_some(),
            models: models.map(models::within_run_mode).collect(),
            providers: self.providers().to_vec(),
            favorites: self.favorites().to_vec(),
            selection: self.step_agent().cloned(),
        }
    }

    pub(super) fn edit_step_agent(&mut self, editing: AgentEditing, cx: &mut Context<Self>) {
        if let Some(server) = self.servers.active_mut() {
            server.workflows.edit_agent(editing);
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
        let state = self.step_agent_state();
        let changed = self.step_agent_picker.update(cx, |picker, cx| {
            picker.set_open_with_state(open, &state, window, cx)
        });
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
        if !shows || !self.step_agent_picker.read(cx).is_open() {
            return false;
        }
        let state = self.step_agent_state();
        let choice = self
            .step_agent_picker
            .update(cx, |picker, cx| picker.jump_with_state(n, &state, cx));
        if let Some(choice) = choice {
            self.pick_step_agent(&choice, cx);
        }
        true
    }

    pub(super) fn render_step_agent_picker(&self, cx: &App) -> Option<AnyElement> {
        let picker = &self.step_agent_picker;
        picker
            .read(cx)
            .render_control(picker.clone(), &self.step_agent_state(), cx)
    }
}
