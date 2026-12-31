//! The model and modes of a thread, or of a new one, and what their controls
//! change. The controls are `tern_providers_view`'s (`modes`,
//! `provider_notice`).
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use super::*;
use tern_composer::command;
use tern_providers_interface::provider_status;
use tern_providers_view::modes::{self as modes_view, Runtime, Shortcut};
use tern_providers_view::provider_notice::{self, Refresh};

impl Workspace {
    /// The model and modes of what `target` names: a thread, the new thread
    /// in a project, or the new subagent of a thread, which starts as a new
    /// thread in the thread's project would.
    pub(super) fn current_settings(
        &self,
        target: &Target,
    ) -> Option<(ModelSelection, String, String)> {
        match target {
            Target::Thread(id) => self
                .shell()
                .threads
                .iter()
                .find(|thread| &thread.id == id)
                .map(|thread| {
                    (
                        thread.model_selection.clone(),
                        thread.runtime_mode.clone(),
                        thread.interaction_mode.clone(),
                    )
                }),
            Target::Draft(project) => self.draft_settings(project, &self.draft_overrides),
            Target::NewSubagent(parent) => {
                let project = self
                    .shell()
                    .threads
                    .iter()
                    .find(|thread| &thread.id == parent)?
                    .project_id
                    .clone();
                let overrides = self.subagent_overrides.get(parent).cloned();
                self.draft_settings(&project, &overrides.unwrap_or_default())
            }
        }
    }

    pub(super) fn draft_settings(
        &self,
        project: &ProjectId,
        overrides: &new_thread::Overrides,
    ) -> Option<(ModelSelection, String, String)> {
        new_thread::resolve(
            self.shell(),
            project,
            overrides,
            self.server_config(),
            |model| self.model_options.restore(model, &self.models),
        )
    }

    pub(super) fn set_model(
        &mut self,
        target: Target,
        model: ModelSelection,
        cx: &mut Context<Self>,
    ) {
        self.forget_failure(cx);
        match target {
            Target::Draft(_) => self.draft_overrides.model = Some(model),
            Target::NewSubagent(parent) => {
                self.subagent_overrides.entry(parent).or_default().model = Some(model)
            }
            Target::Thread(id) => {
                if let Some((current, _, _)) = self.current_settings(&Target::Thread(id.clone()))
                    && let Some(command) = command::set_model(id, &current, model)
                    && let Some(backend) = self.backend()
                {
                    backend.dispatch(command);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn set_runtime_mode(&mut self, target: Target, mode: &str, cx: &mut Context<Self>) {
        self.forget_failure(cx);
        match target {
            Target::Draft(_) => self.draft_overrides.runtime_mode = Some(mode.to_owned()),
            Target::NewSubagent(parent) => {
                self.subagent_overrides
                    .entry(parent)
                    .or_default()
                    .runtime_mode = Some(mode.to_owned())
            }
            Target::Thread(id) => {
                if let Some((_, current, _)) = self.current_settings(&Target::Thread(id.clone()))
                    && let Some(command) = command::set_runtime_mode(id, &current, mode)
                    && let Some(backend) = self.backend()
                {
                    backend.dispatch(command);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn set_interaction_mode(
        &mut self,
        target: Target,
        mode: &str,
        cx: &mut Context<Self>,
    ) {
        self.forget_failure(cx);
        match target {
            Target::Draft(_) => self.draft_overrides.interaction_mode = Some(mode.to_owned()),
            Target::NewSubagent(parent) => {
                self.subagent_overrides
                    .entry(parent)
                    .or_default()
                    .interaction_mode = Some(mode.to_owned())
            }
            Target::Thread(id) => {
                if let Some((_, _, current)) = self.current_settings(&Target::Thread(id.clone()))
                    && let Some(command) = command::set_interaction_mode(id, &current, mode)
                    && let Some(backend) = self.backend()
                {
                    backend.dispatch(command);
                }
            }
        }
        cx.notify();
    }

    /// The target of the pickers: the new thread on screen, else the
    /// selected thread.
    pub(super) fn settings_target(&self) -> Option<Target> {
        self.settings_target_in(Pane::Main)
    }

    /// What the controls of `pane`'s composer change: for the main view the
    /// thread or new thread it shows, and beside it the subagent the panel
    /// shows or starts, if it shows one.
    pub(super) fn settings_target_in(&self, pane: Pane) -> Option<Target> {
        match pane {
            Pane::Main => match (self.draft.clone(), self.selected.clone()) {
                (Some(project), _) => Some(Target::Draft(project)),
                (None, Some(thread)) => Some(Target::Thread(thread)),
                (None, None) => None,
            },
            Pane::Beside => self.beside_target.clone(),
        }
    }

    /// The plan toggle of the thread or new thread on screen, for the top
    /// bar. A change to a thread goes to the server and shows once the shell
    /// reports it.
    pub(super) fn render_settings(
        &self,
        target: Target,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let settings = self.current_settings(&target);
        let current = settings
            .as_ref()
            .and_then(|(model, _, _)| self.models.iter().find(|choice| choice.is(model)));
        let plan = settings
            .as_ref()
            .is_some_and(|(_, _, interaction)| interaction == modes::PLAN_INTERACTION_MODE);
        let plan_mode = current.is_some_and(|choice| choice.plan_mode);
        let plan_toggle = plan_mode.then(|| {
            let workspace = cx.weak_entity();
            let pick = move |mode: &'static str, cx: &mut App| {
                let target = target.clone();
                let _ =
                    workspace.update(cx, |this, cx| this.set_interaction_mode(target, mode, cx));
            };
            modes_view::plan_toggle(plan, pick, cx).size(px(tern_panel_view::top_bar::BAR_BUTTON))
        });
        h_flex().flex_none().gap_1().children(plan_toggle)
    }

    /// The runtime mode of what `target` names, and the modes its provider
    /// supports.
    fn runtime_settings(&self, target: &Target) -> Option<Runtime> {
        let (model, current, _) = self.current_settings(target)?;
        let choice = self.models.iter().find(|choice| choice.is(&model));
        let offered =
            modes::runtime_modes(choice.and_then(|choice| choice.runtime_modes.as_deref()));
        Some(Runtime { current, offered })
    }

    /// Moves `target` to the runtime mode picked in a menu.
    fn pick_runtime(
        workspace: WeakEntity<Self>,
        target: Target,
    ) -> impl Fn(&'static str, &mut App) + 'static {
        move |mode, cx| {
            let target = target.clone();
            let _ = workspace.update(cx, |this, cx| this.set_runtime_mode(target, mode, cx));
        }
    }

    /// The permission mode control in the composer.
    pub(super) fn render_mode_control(
        &self,
        pane: Pane,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let target = self.settings_target_in(pane)?;
        let workspace = cx.weak_entity();
        // The shortcut opens the main view's.
        let shortcut = (pane == Pane::Main).then(|| Shortcut {
            focus: self.mode_picker_focus.clone(),
            open_changed: Box::new(picker_opened(&workspace, Picker::Mode)),
        });
        Some(modes_view::composer_control(
            self.runtime_settings(&target),
            shortcut,
            Self::pick_runtime(workspace, target),
            cx,
        ))
    }

    /// The permission mode in the model picker's bar.
    pub(super) fn render_mode_menu_button(
        &self,
        pane: Pane,
        workspace: &WeakEntity<Self>,
        cx: &App,
    ) -> Option<AnyElement> {
        let target = self.settings_target_in(pane)?;
        let runtime = self.runtime_settings(&target)?;
        let pick = Self::pick_runtime(workspace.clone(), target);
        Some(modes_view::picker_control(runtime, pick, cx))
    }

    /// The commands and skills of the provider the composer sends to, for
    /// its `/` menu.
    /// Beside the thread, a side chat has the thread's provider, and a
    /// subagent its own.
    pub(super) fn command_catalog(&self, pane: Pane) -> CommandCatalog {
        let target = self
            .settings_target_in(pane)
            .or_else(|| self.settings_target());
        let provider = target.and_then(|target| {
            let (selection, _, _) = self.current_settings(&target)?;
            let instance = selection.0.get("instanceId")?.as_str()?.to_owned();
            let config = self.servers().active()?.config()?;
            config
                .providers
                .iter()
                .find(|provider| provider.instance_id == instance)
        });
        let Some(provider) = provider else {
            return CommandCatalog::default();
        };
        let folder = self.composer_folder();
        let catalog = tern_composer::composer_menu::catalog(provider, folder.as_deref());
        #[cfg_attr(not(debug_assertions), allow(unused_mut))]
        let mut skills = catalog.skills.to_vec();
        #[cfg(debug_assertions)]
        skills.extend(tern_conversation::debug_mcp::skills());
        CommandCatalog {
            commands: catalog.commands.to_vec(),
            skills,
        }
    }

    /// The notice above the composer when the provider it sends to cannot
    /// run.
    pub(super) fn render_provider_notice(
        &self,
        pane: Pane,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let target = self.settings_target_in(pane)?;
        let selection = self
            .current_settings(&target)
            .map(|(selection, _, _)| selection);
        let notice = provider_status::notice(
            self.providers(),
            selection.as_ref(),
            matches!(target, Target::Draft(_) | Target::NewSubagent(_)),
        )?;
        let state = if self.providers_refreshing {
            Refresh::Checking
        } else if self.backend().is_none() {
            Refresh::Disconnected
        } else {
            Refresh::Ready
        };
        let (workspace, instance) = (cx.weak_entity(), notice.instance_id.clone());
        let refresh = move |cx: &mut App| {
            let instance = instance.clone();
            let _ = workspace.update(cx, |this, cx| this.refresh_providers(instance, cx));
        };
        Some(provider_notice::render(notice, state, refresh, cx))
    }

    /// Asks the active server to check `instance` again, or every provider.
    fn refresh_providers(&mut self, instance: Option<String>, cx: &mut Context<Self>) {
        if let Some(backend) = self.backend() {
            backend.refresh_providers(instance);
            self.providers_refreshing = true;
            cx.notify();
        }
    }

    /// Takes in how a check of the providers ended. What it found arrives
    /// on the config stream.
    pub(super) fn providers_refreshed(
        &mut self,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        self.providers_refreshing = false;
        if let Err(error) = result {
            self.fail(error, cx);
        }
        cx.notify();
    }
}

/// Keeps which picker is open, so its shortcut closes it again, and puts
/// focus back where it was once a picker a shortcut opened closes.
pub(super) fn picker_opened(
    workspace: &WeakEntity<Workspace>,
    picker: Picker,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    let workspace = workspace.clone();
    move |open, window, cx| {
        // The workspace outlives its pickers.
        let _ = workspace.update(cx, |this, cx| {
            if *open {
                this.open_picker = Some(picker);
                return;
            }
            if this.open_picker == Some(picker) {
                this.open_picker = None;
            }
            // A shortcut left focus on the trigger; give it back.
            let trigger = match picker {
                // The popover gives focus back itself.
                Picker::Model => return,
                Picker::Mode => &this.mode_picker_focus,
                Picker::Workspace => &this.git.workspace_focus,
            };
            if let Some(before) = this.focus_before_picker.take()
                && trigger.is_focused(window)
            {
                before.focus(window, cx);
            }
        });
    }
}
