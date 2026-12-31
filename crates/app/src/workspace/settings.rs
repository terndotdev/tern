//! The model and modes of a thread, or of a new one, and what their controls
//! change. The controls are `tern_providers_view`'s (`modes`,
//! `provider_notice`).
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use super::*;
use tern_composer::command::{Setting, Settings};
use tern_providers::controls::Controls;
use tern_providers_view::modes::{self as modes_view, Shortcut};
use tern_providers_view::provider_notice;
use tern_ui::Sends;

#[cfg(test)]
mod tests;

impl Workspace {
    /// The model and modes of what `target` names: a thread, the new thread
    /// in a project, or the new subagent of a thread, which starts as a new
    /// thread in the thread's project would.
    pub(super) fn current_settings(&self, target: &Target) -> Option<Settings> {
        match target {
            Target::Thread(id) => self.state.settings_of(id),
            Target::Draft(project) => self.state.settings_of_new(project, self.state.chosen()?),
            Target::NewSubagent(parent) => {
                let mut threads = self.shell().threads.iter();
                let project = &threads.find(|thread| &thread.id == parent)?.project_id;
                let chosen = self.subagent_overrides.get(parent).cloned();
                self.state
                    .settings_of_new(project, &chosen.unwrap_or_default())
            }
        }
    }

    /// Has `target` go on with `setting`, as the user picked it.
    pub(super) fn pick_setting(
        &mut self,
        target: Target,
        setting: Setting,
        cx: &mut Context<Self>,
    ) {
        match target {
            // A menu can still be open once another place shows.
            Target::Draft(project) if self.state.draft() != Some(&project) => {}
            Target::Draft(_) => {
                self.take(Input::At(self.state.place(), Ask::StartOn(setting)), cx);
            }
            Target::NewSubagent(parent) => {
                self.forget_failure(cx);
                self.subagent_overrides
                    .entry(parent)
                    .or_default()
                    .set(setting);
                cx.notify();
            }
            Target::Thread(thread) => self.take(Input::Set { thread, setting }, cx),
        }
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
            Pane::Main => match (self.state.draft().cloned(), self.state.selected().cloned()) {
                (Some(project), _) => Some(Target::Draft(project)),
                (None, Some(thread)) => Some(Target::Thread(thread)),
                (None, None) => None,
            },
            Pane::Beside => self.beside_target.clone(),
        }
    }

    /// What the controls of `pane`'s composer were last given, and what they change.
    fn controls_in(&self, pane: Pane) -> Option<(Target, &Controls)> {
        match pane {
            Pane::Main => {
                let (_, controls) = self.shown.controls.as_ref()?;
                Some((self.settings_target()?, controls))
            }
            Pane::Beside => {
                let (_, target, controls) = self.stage.pickers.beside.as_ref()?;
                Some((target.clone(), controls))
            }
        }
    }

    /// Lets a control have `target` go on with what `setting` makes of a pick.
    pub(super) fn picks_setting<T: 'static>(
        &self,
        target: Target,
        setting: fn(T) -> Setting,
        cx: &Context<Self>,
    ) -> Sends<T> {
        let sends = self.on_click(
            |this, (target, setting), _, cx| this.pick_setting(target, setting, cx),
            cx,
        );
        sends.with(move |picked| (target.clone(), setting(picked)))
    }

    /// The plan toggle of the thread or new thread on screen, for the top
    /// bar. A change to a thread goes to the server and shows once the shell
    /// reports it.
    pub(super) fn render_settings(&self, cx: &Context<Self>) -> AnyElement {
        let controls = self.controls_in(Pane::Main);
        let plans = controls.and_then(|(target, controls)| Some((target, controls.plans?)));
        let plan_toggle = plans.map(|(target, plans)| {
            let modes = self.picks_setting(
                target,
                |mode: &'static str| Setting::InteractionMode(mode.into()),
                cx,
            );
            modes_view::plan_toggle(plans, move |mode, cx| modes.send(mode, cx), cx)
                .size(px(tern_panel_view::top_bar::BAR_BUTTON))
        });
        let settings = h_flex().flex_none().gap_1().children(plan_toggle);
        settings.into_any_element()
    }

    /// The permission mode control in the composer.
    pub(super) fn render_mode_control(&self, pane: Pane, cx: &Context<Self>) -> Option<AnyElement> {
        let (target, controls) = self.controls_in(pane)?;
        // The shortcut opens the main view's.
        let shortcut = (pane == Pane::Main).then(|| Shortcut {
            focus: self.stage.pickers.mode_focus.clone(),
            open_changed: Box::new(picker_opened(&cx.weak_entity(), Picker::Mode)),
        });
        let modes = self.picks_setting(
            target,
            |mode: &'static str| Setting::RuntimeMode(mode.into()),
            cx,
        );
        Some(modes_view::composer_control(
            controls.model.runtime.clone(),
            shortcut,
            move |mode, cx| modes.send(mode, cx),
            cx,
        ))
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
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (_, controls) = self.controls_in(pane)?;
        let (notice, refresh) = controls.notice.clone()?;
        let instance = notice.instance_id.clone();
        // It checks that provider, or all of them where none can run.
        let check = self.sending(
            move |()| Input::CheckProviders(instance.clone()),
            |this, input, _, cx| this.take(input, cx),
            cx,
        );
        let check = move |cx: &mut App| check.send((), cx);
        Some(provider_notice::render(notice, refresh, check, cx))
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
                this.take_quietly(Input::PickerOpened(picker), cx);
                return;
            }
            this.take_quietly(Input::PickerClosed(picker), cx);
            // A shortcut left focus on the trigger; give it back.
            let trigger = match picker {
                // The popover gives focus back itself.
                Picker::Model => return,
                Picker::Mode => &this.stage.pickers.mode_focus,
                Picker::Workspace => this.stage.pickers.branches.read(cx).workspace_focus(),
            };
            if let Some(before) = this.stage.pickers.focus_before.take()
                && trigger.is_focused(window)
            {
                before.focus(window, cx);
            }
        });
    }
}
