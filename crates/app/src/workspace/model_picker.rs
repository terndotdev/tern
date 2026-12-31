//! What the model pickers of the composers are given and what they ask. The picker is
//! `tern_providers_view::model_picker`'s, and the stage holds one for each composer.

use tern_composer::command::Setting;
use tern_protocol::server::FavoriteChange;
use tern_providers::controls::Controls;
use tern_providers_view::model_picker::{Asks, Opened, Pick, SetMode, SetOption, Star};
use tern_ui::Sends;

use super::*;

mod account;
#[cfg(test)]
mod tests;

impl Workspace {
    /// What `target` runs on.
    fn selection_of(&self, target: &Target) -> Option<ModelSelection> {
        let (selection, _, _) = self.current_settings(target)?;
        Some(selection)
    }

    /// Lets a composer's model picker change `target`.
    fn model_asks(&self, target: Target, is_main: bool, cx: &Context<Self>) -> Asks {
        let pick = self.on_click(
            |this, (target, Pick(choice)), _, cx| this.pick_model_of(target, &choice, cx),
            cx,
        );
        let set_option = self.on_click(
            |this, (target, SetOption { id, value }), _, cx| {
                this.set_option_of(target, &id, value, cx);
            },
            cx,
        );
        // The shortcut opens and closes the main view's.
        let opened = is_main.then(|| {
            self.sending(
                |Opened(open)| match open {
                    true => Input::PickerOpened(Picker::Model),
                    false => Input::PickerClosed(Picker::Model),
                },
                |this, input, _, cx| this.take(input, cx),
                cx,
            )
        });
        let (of_pick, of_option) = (target.clone(), target.clone());
        Asks {
            pick: pick.with(move |pick| (of_pick.clone(), pick)),
            star: self.stars(cx),
            set_option: set_option.with(move |option| (of_option.clone(), option)),
            set_mode: self.picks_setting(
                target,
                |SetMode(mode)| Setting::RuntimeMode(mode.into()),
                cx,
            ),
            opened,
        }
    }

    /// Lets a model picker star a model on the server on screen, wherever on it the window
    /// is by then.
    pub(super) fn stars(&self, cx: &Context<Self>) -> Sends<Star> {
        let server = self.servers().active().map(state::Server::id);
        self.sending(
            move |star| (server, star),
            |this, (server, Star { choice, starred }), _, cx| {
                if server == this.servers().active().map(state::Server::id) {
                    this.set_favorite_choice(&choice, starred, cx);
                }
            },
            cx,
        )
    }

    /// Gives the controls of the main composer what they show from now on.
    pub(super) fn show_controls(&self, controls: Option<&Controls>, cx: &mut Context<Self>) {
        let shown = controls.zip(self.settings_target());
        let shown = shown
            .map(|(controls, target)| (controls.model.clone(), self.model_asks(target, true, cx)));
        let picker = &self.stage.pickers.model;
        picker.update(cx, |picker, cx| picker.show(shown, cx));
    }

    /// Does so for the composer beside it, if they show something else by now.
    pub(super) fn show_beside_controls(&mut self, cx: &mut Context<Self>) {
        let shown = self.beside_target.clone().map(|target| {
            let settings = self.current_settings(&target);
            let is_new = match target {
                Target::Draft(_) | Target::NewSubagent(_) => true,
                Target::Thread(_) => false,
            };
            let controls = self.state.controls_of(settings.as_ref(), is_new);
            (self.state.place(), target, controls)
        });
        if shown == self.stage.pickers.beside {
            return;
        }
        let given = shown.as_ref().map(|(_, target, controls)| {
            let asks = self.model_asks(target.clone(), false, cx);
            (controls.model.clone(), asks)
        });
        let picker = &self.stage.pickers.beside_model;
        picker.update(cx, |picker, cx| picker.show(given, cx));
        self.stage.pickers.beside = shown;
    }

    /// Opens or closes the model picker.
    pub(super) fn set_model_picker_open(
        &mut self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picker = &self.stage.pickers.model;
        let changed = picker.update(cx, |picker, cx| picker.set_open(open, window, cx));
        if changed {
            let now = match open {
                true => Input::PickerOpened(Picker::Model),
                false => Input::PickerClosed(Picker::Model),
            };
            self.take(now, cx);
        }
    }

    /// Moves the thread or new thread to `choice`, with the options last chosen
    /// for it.
    fn pick_model_choice(&mut self, choice: &ModelChoice, cx: &mut Context<Self>) {
        self.pick_model_choice_in(Pane::Main, choice, cx);
    }

    /// Moves what `pane`'s composer sends to to `choice`.
    pub(super) fn pick_model_choice_in(
        &mut self,
        pane: Pane,
        choice: &ModelChoice,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = self.settings_target_in(pane) {
            self.pick_model_of(target, choice, cx);
        }
    }

    /// Moves `target` to `choice`, once the user confirmed a change of account that takes.
    fn pick_model_of(&mut self, target: Target, choice: &ModelChoice, cx: &mut Context<Self>) {
        if let Target::Thread(id) = &target
            && self.needs_account_check(id, choice, cx)
            && self.confirm_account_switch(id, choice, cx)
        {
            return;
        }
        self.apply_model_choice(target, choice, cx);
    }

    fn apply_model_choice(&mut self, target: Target, choice: &ModelChoice, cx: &mut Context<Self>) {
        // The options last chosen for the model come back with it.
        let current = self.selection_of(&target);
        let selection = prefs::get(cx)
            .model_options
            .selection(choice, current.as_ref());
        self.pick_setting(target, Setting::Model(selection), cx);
    }

    /// Stars or unstars `choice`. The star shows at once; the server keeps it,
    /// and its settings replace this guess when they come.
    pub(super) fn set_favorite_choice(
        &mut self,
        choice: &ModelChoice,
        favorite: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.backend() else {
            return;
        };
        let change = FavoriteChange {
            provider: choice.instance_id.clone(),
            model: choice.slug.clone(),
            favorite,
        };
        backend.update_settings(SettingsPatch {
            set_model_favorites: Some(vec![change.clone()]),
            ..SettingsPatch::default()
        });
        self.take(Input::Starred(change), cx);
    }

    /// Sets option `id` of the main view's current model to `value`.
    #[cfg(test)]
    pub(super) fn set_option(&mut self, id: &str, value: OptionValue, cx: &mut Context<Self>) {
        if let Some(target) = self.settings_target() {
            self.set_option_of(target, id, value, cx);
        }
    }

    fn set_option_of(
        &mut self,
        target: Target,
        id: &str,
        value: OptionValue,
        cx: &mut Context<Self>,
    ) {
        let Some(selection) = self.selection_of(&target) else {
            return;
        };
        let next = models::with_option(&selection, id, value);
        if prefs::remember_model_options(&next, cx) {
            self.send_model_options(&next);
        }
        self.pick_setting(target, Setting::Model(next), cx);
    }

    pub(super) fn picker_jump(&mut self, n: usize, cx: &mut Context<Self>) {
        let picker = &self.stage.pickers.model;
        let choice = picker.update(cx, |picker, cx| picker.jump(n, cx));
        if let Some(choice) = choice {
            self.pick_model_choice(&choice, cx);
            cx.notify();
        }
    }

    /// The model control in the composer, opening the picker.
    pub(super) fn render_model_control(&self, pane: Pane, cx: &App) -> Option<AnyElement> {
        let picker = match pane {
            Pane::Main => &self.stage.pickers.model,
            Pane::Beside => &self.stage.pickers.beside_model,
        };
        picker.read(cx).render_control(picker.clone(), cx)
    }
}
