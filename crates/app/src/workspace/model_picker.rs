//! Wires [`tern_providers_view::model_picker::ModelPicker`] to [`Workspace`].

use tern_protocol::server::{FavoriteChange, ModelFavorite};
use tern_providers::model_picker as logic;
use tern_providers_view::model_picker::{ModelPicker, ModelPickerHost, ModelPickerState};

use super::*;

mod account;
#[cfg(test)]
mod tests;

struct WorkspaceModelPickerHost {
    workspace: WeakEntity<Workspace>,
    /// The conversation whose composer the picker is in.
    pane: Pane,
}

impl ModelPickerHost for WorkspaceModelPickerHost {
    fn state(&self, cx: &App) -> ModelPickerState {
        let Some(entity) = self.workspace.upgrade() else {
            return ModelPickerState::default();
        };
        entity.read(cx).model_picker_state(self.pane)
    }

    fn on_open_change(&self, open: bool, _: &mut Window, cx: &mut App) {
        // The shortcut opens and closes the main view's.
        if self.pane != Pane::Main {
            return;
        }
        let _ = self.workspace.update(cx, |this, cx| {
            if open {
                this.open_picker = Some(Picker::Model);
            } else if this.open_picker == Some(Picker::Model) {
                this.open_picker = None;
            }
            cx.notify();
        });
    }

    fn pick_model(&self, choice: &ModelChoice, cx: &mut App) {
        let (choice, pane) = (choice.clone(), self.pane);
        let _ = self.workspace.update(cx, |this, cx| {
            this.pick_model_choice_in(pane, &choice, cx);
        });
    }

    fn toggle_favorite(&self, choice: &ModelChoice, favorite: bool, cx: &mut App) {
        let choice = choice.clone();
        let _ = self.workspace.update(cx, |this, cx| {
            this.set_favorite_choice(&choice, favorite, cx);
        });
    }

    fn set_option(&self, id: &str, value: OptionValue, cx: &mut App) {
        let (id, pane) = (id.to_owned(), self.pane);
        let _ = self.workspace.update(cx, |this, cx| {
            this.set_option_in(pane, &id, value, cx);
        });
    }

    fn render_footer_trailing(&self, cx: &App) -> Option<AnyElement> {
        let entity = self.workspace.upgrade()?;
        entity
            .read(cx)
            .render_mode_menu_button(self.pane, &self.workspace, cx)
    }
}

pub(super) fn new(
    pane: Pane,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<ModelPicker> {
    #[expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]
    let host = WorkspaceModelPickerHost {
        workspace: cx.weak_entity(),
        pane,
    };
    cx.new(|cx| ModelPicker::new(host, window, cx))
}

impl Workspace {
    /// The models the user starred on the active server.
    pub(super) fn favorites(&self) -> &[ModelFavorite] {
        self.servers
            .active()
            .and_then(|server| server.config.as_ref())
            .and_then(|config| config.settings.favorites.as_deref())
            .unwrap_or_default()
    }

    /// The model `pane`'s composer sends to, and its selection.
    fn picked(&self, pane: Pane) -> Option<(Target, ModelSelection, Option<usize>)> {
        let target = self.settings_target_in(pane)?;
        let (selection, _, _) = self.current_settings(&target)?;
        let index = self.models.iter().position(|choice| choice.is(&selection));
        Some((target, selection, index))
    }

    /// Snapshot of the workspace state read by [`ModelPicker`].
    pub(super) fn model_picker_state(&self, pane: Pane) -> ModelPickerState {
        let target = self.settings_target_in(pane);
        let selection = target
            .as_ref()
            .and_then(|target| self.current_settings(target))
            .map(|(selection, _, _)| selection);
        ModelPickerState {
            enabled: target.is_some(),
            models: self.models.clone(),
            providers: self.providers().to_vec(),
            favorites: self.favorites().to_vec(),
            selection,
        }
    }

    /// Opens or closes the model picker.
    pub(super) fn set_model_picker_open(
        &mut self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.model_picker_state(Pane::Main);
        let changed = self.model_picker.update(cx, |picker, cx| {
            picker.set_open_with_state(open, &state, window, cx)
        });
        if !changed {
            return;
        }
        if open {
            self.open_picker = Some(Picker::Model);
        } else if self.open_picker == Some(Picker::Model) {
            self.open_picker = None;
        }
        cx.notify();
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
        let Some(target) = self.settings_target_in(pane) else {
            return;
        };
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
        let current = self
            .current_settings(&target)
            .map(|(selection, _, _)| selection);
        let selection = prefs::get(cx)
            .model_options
            .selection(choice, current.as_ref());
        self.set_model(target, selection, cx);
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
        backend.update_settings(SettingsPatch {
            set_model_favorites: Some(vec![FavoriteChange {
                provider: choice.instance_id.clone(),
                model: choice.slug.clone(),
                favorite,
            }]),
            ..SettingsPatch::default()
        });
        if let Some(config) = self
            .servers
            .active_mut()
            .and_then(|server| server.config.as_mut())
        {
            let starred = config.settings.favorites.as_deref().unwrap_or_default();
            config.settings.favorites = Some(logic::set_favorite(
                starred,
                &choice.instance_id,
                &choice.slug,
                favorite,
            ));
        }
        cx.notify();
    }

    /// Sets option `id` of the main view's current model to `value`.
    #[cfg(test)]
    pub(super) fn set_option(&mut self, id: &str, value: OptionValue, cx: &mut Context<Self>) {
        self.set_option_in(Pane::Main, id, value, cx);
    }

    fn set_option_in(&mut self, pane: Pane, id: &str, value: OptionValue, cx: &mut Context<Self>) {
        let Some((target, selection, _)) = self.picked(pane) else {
            return;
        };
        let next = models::with_option(&selection, id, value);
        if prefs::remember_model_options(&next, cx) {
            self.send_model_options(&next);
        }
        self.set_model(target, next, cx);
    }

    pub(super) fn picker_jump(&mut self, n: usize, cx: &mut Context<Self>) {
        let state = self.model_picker_state(Pane::Main);
        let choice = self
            .model_picker
            .update(cx, |picker, cx| picker.jump_with_state(n, &state, cx));
        if let Some(choice) = choice {
            self.pick_model_choice(&choice, cx);
            cx.notify();
        }
    }

    /// The model control in the composer, opening [`ModelPicker`].
    pub(super) fn render_model_control(
        &self,
        pane: Pane,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.model_picker_state(pane);
        let picker = match pane {
            Pane::Main => &self.model_picker,
            Pane::Beside => &self.side_model_picker,
        };
        picker.read(cx).render_control(picker.clone(), &state, cx)
    }
}
