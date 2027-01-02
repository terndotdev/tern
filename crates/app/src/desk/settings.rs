//! The model and modes of a thread, or of a new one, and what their controls
//! change. The controls are `tern_providers_view`'s (`modes`,
//! `provider_notice`).

use std::rc::Rc;

use super::*;
use crate::pane_view::controls as composer;
use crate::state::{CommandsOf, ShownControls};
use tern_composer::command::{Setting, Settings};
use tern_providers_view::modes as modes_view;
use tern_ui::Sends;

#[cfg(test)]
mod tests;

impl Workspace {
    /// The model and modes of what `target` names: a thread, the new thread
    /// in a project, or the new subagent of a thread, which starts as a new
    /// thread in the thread's project would.
    pub(super) fn current_settings(&self, target: &Target) -> Option<Settings> {
        self.state.settings_for(target)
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
                let set = SubagentChange::Set { parent, setting };
                self.take(Input::Subagents(set), cx);
            }
            Target::Thread(thread) => self.take(Input::Set { thread, setting }, cx),
        }
    }

    /// What the controls of `pane`'s composer change.
    pub(super) fn settings_target_in(&self, pane: Pane) -> Option<Target> {
        self.state.target(pane)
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
        let [main, _] = &self.shown.controls;
        let main = main.as_ref();
        let plans = main.and_then(|shown| Some((shown.target.clone(), shown.controls.plans?)));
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

    /// Gives the composer in `pane` the controls that show this from now on, and what they
    /// change.
    pub(super) fn show_controls(
        &self,
        pane: Pane,
        shown: Option<&ShownControls>,
        cx: &mut Context<Self>,
    ) {
        self.show_models(pane, shown, cx);
        let controls = shown.map(|shown| {
            let ShownControls {
                place: _,
                target,
                controls,
            } = shown;
            let notice = controls.notice.clone().map(|(notice, refresh)| {
                let instance = notice.instance_id.clone();
                // It checks that provider, or all of them where none can run.
                let check = self.sending(
                    move |()| Input::CheckProviders(instance.clone()),
                    |this, input, _, cx| this.take(input, cx),
                    cx,
                );
                (notice, refresh, check)
            });
            composer::Controls {
                runtime: controls.model.runtime.clone(),
                set_mode: self.picks_setting(
                    target.clone(),
                    |mode: &'static str| Setting::RuntimeMode(mode.into()),
                    cx,
                ),
                // The shortcut opens the main view's.
                mode_menu: (pane == Pane::Main).then(|| composer::ModeMenu {
                    focus: self.stage.pickers.mode_focus.clone(),
                    open_changed: Rc::new(picker_opened(Picker::Mode, cx)),
                }),
                model: self.stage.pickers.model_in(pane).clone(),
                notice,
            }
        });
        let view = self.stage.conversations.of(pane);
        view.update(cx, |view, cx| view.show_controls(controls, cx));
    }

    /// Has the menu of the composer in `pane` offer the commands and skills that `of` names.
    pub(super) fn show_commands(
        &self,
        pane: Pane,
        of: Option<&CommandsOf>,
        cx: &mut Context<Self>,
    ) {
        let catalog = of.and_then(|of| self.state.catalog(of));
        let catalog = catalog.map(|catalog| CommandCatalog {
            commands: catalog.commands.to_vec(),
            #[cfg(not(debug_assertions))]
            skills: catalog.skills.to_vec(),
            #[cfg(debug_assertions)]
            skills: [catalog.skills, &tern_conversation::debug_mcp::skills()].concat(),
        });
        let composer = self.composer(pane, cx);
        composer.update(cx, |composer, cx| {
            composer.offer_commands(catalog.unwrap_or_default(), cx)
        });
    }
}

/// Keeps which picker is open, so its shortcut closes it again, and puts
/// focus back where it was once a picker a shortcut opened closes.
pub(super) fn picker_opened(
    picker: Picker,
    cx: &Context<Workspace>,
) -> impl Fn(&bool, &mut Window, &mut App) + use<> {
    #[expect(
        clippy::disallowed_methods,
        reason = "a picker opens and closes outside the update of the window"
    )]
    let workspace = cx.weak_entity();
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
