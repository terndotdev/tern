//! The composer's model picker, as T3 Code draws it: a rail of providers
//! with Favorites on top, the search and the models of the tab, the chosen
//! model's options beside them, and a bar under all three with the speed,
//! Ultracode and the permission mode.
//!
//! Ported from `ProviderModelPicker.tsx`, `ModelPickerContent.tsx`,
//! `ModelPickerSidebar.tsx`, `ModelListRow.tsx` and `ComposerModelEffort.tsx`
//! in `upstream/apps/web/src/components/chat`. What it lists and in what
//! order is `tern_providers::model_picker`.

mod render;
#[cfg(test)]
mod tests;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, Context, Entity, KeyBinding, ScrollHandle,
    Subscription, Window, actions,
};
use tern_l10n::Locale;
use tern_protocol::server::{OptionDescriptor, OptionKind};
use tern_protocol::shell::ModelSelection;
use tern_providers::model_picker::{self, ModelPickerState, Row, Tab};
use tern_providers::models::{self, ModelChoice, OptionValue};
use tern_ui::Sends;
use tern_ui::shortcut::PRIMARY_IS_CONTROL;

use crate::text::{self, t};

/// The key context of the open picker.
pub const CONTEXT: &str = "ModelPicker";

actions!(
    model_picker,
    [
        /// Picks the first model the picker lists.
        PickModel1,
        /// Picks the second model the picker lists.
        PickModel2,
        /// Picks the third model the picker lists.
        PickModel3,
        /// Picks the fourth model the picker lists.
        PickModel4,
        /// Picks the fifth model the picker lists.
        PickModel5,
        /// Picks the sixth model the picker lists.
        PickModel6,
        /// Picks the seventh model the picker lists.
        PickModel7,
        /// Picks the eighth model the picker lists.
        PickModel8,
        /// Picks the ninth model the picker lists.
        PickModel9,
    ]
);

/// Binds the keys the open picker keeps for itself, as upstream's
/// `modelPicker.jump.N`: Cmd-1 to Cmd-9, and Ctrl on Linux and Windows. They
/// also jump between threads, which hand them to the picker while it is open.
pub fn init(cx: &mut App) {
    let keys: [&'static str; 9] = if PRIMARY_IS_CONTROL {
        [
            "ctrl-1", "ctrl-2", "ctrl-3", "ctrl-4", "ctrl-5", "ctrl-6", "ctrl-7", "ctrl-8",
            "ctrl-9",
        ]
    } else {
        [
            "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9",
        ]
    };
    cx.bind_keys([
        KeyBinding::new(keys[0], PickModel1, Some(CONTEXT)),
        KeyBinding::new(keys[1], PickModel2, Some(CONTEXT)),
        KeyBinding::new(keys[2], PickModel3, Some(CONTEXT)),
        KeyBinding::new(keys[3], PickModel4, Some(CONTEXT)),
        KeyBinding::new(keys[4], PickModel5, Some(CONTEXT)),
        KeyBinding::new(keys[5], PickModel6, Some(CONTEXT)),
        KeyBinding::new(keys[6], PickModel7, Some(CONTEXT)),
        KeyBinding::new(keys[7], PickModel8, Some(CONTEXT)),
        KeyBinding::new(keys[8], PickModel9, Some(CONTEXT)),
    ]);
}

/// To go on with this model.
pub struct Pick(pub ModelChoice);
/// To star this model, or no longer.
pub struct Star {
    pub choice: ModelChoice,
    pub starred: bool,
}
/// To have this option of the model that is picked at another value.
pub struct SetOption {
    pub id: String,
    pub value: OptionValue,
}
/// To run in the runtime mode with this id.
pub struct SetMode(pub &'static str);
/// The user opened the picker, or closed it.
pub struct Opened(pub bool);

/// What the picker can ask for.
#[derive(Clone)]
pub struct Asks {
    pick: Sends<Pick>,
    star: Sends<Star>,
    set_option: Sends<SetOption>,
    set_mode: Sends<SetMode>,
    opened: Option<Sends<Opened>>,
}

impl Asks {
    /// `opened` is for whoever wants to hear of it.
    pub fn new(
        pick: Sends<Pick>,
        star: Sends<Star>,
        set_option: Sends<SetOption>,
        set_mode: Sends<SetMode>,
        opened: Option<Sends<Opened>>,
    ) -> Self {
        Self {
            pick,
            star,
            set_option,
            set_mode,
            opened,
        }
    }
}

/// Where the arrow keys work. Focus stays in the search, as typing always
/// searches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Column {
    Rail,
    #[default]
    List,
    Options,
}

/// A row of the option column, for the keyboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OptionRow {
    /// A level of the reasoning control, or a choice of another select.
    Choice { option: String, choice: String },
    /// A flag, which Enter turns over.
    Flag { option: String },
    /// Another select, which Enter moves to its next choice.
    Menu { option: String },
}

/// The model control and its picker. What they show is given to them, and what the user
/// picks goes by [`Asks`].
pub struct ModelPicker {
    /// `None` while there is nothing to pick a model for.
    shown: Option<(ModelPickerState, Asks)>,
    /// The corner of the open picker that stays at the control: the bottom ones have it
    /// open above, as over the composer.
    anchor: Anchor,
    open: bool,
    query: Entity<InputState>,
    tab: Tab,
    /// The highlighted row of the list.
    highlight: usize,
    column: Column,
    /// The highlighted row of the option column, or `None` for the level
    /// the model is on, which follows the server's answer to a pick.
    option_row: Option<usize>,
    /// Whether the tab shows its older models.
    legacy_expanded: bool,
    scroll: ScrollHandle,
    _query_events: Subscription,
}

impl ModelPicker {
    pub fn new(anchor: Anchor, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(cx).model_picker.search_models;
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let query_events = cx.subscribe_in(&query, window, |this, _, event, _, cx| {
            if let InputEvent::Change = event {
                // Typing searches the list again, from its top.
                this.highlight = 0;
                this.column = Column::List;
                this.scroll.scroll_to_item(0);
                cx.notify();
            }
        });
        Self {
            shown: None,
            anchor,
            open: false,
            query,
            tab: Tab::Favorites,
            highlight: 0,
            column: Column::List,
            option_row: None,
            legacy_expanded: false,
            scroll: ScrollHandle::new(),
            _query_events: query_events,
        }
    }

    /// Shows this from now on, or nothing. The picker stays open over it.
    pub fn show(&mut self, shown: Option<(ModelPickerState, Asks)>, cx: &mut Context<Self>) {
        self.shown = shown;
        cx.notify();
    }

    /// What it was given to show.
    pub fn shows(&self) -> Option<&ModelPickerState> {
        self.shown.as_ref().map(|(state, _)| state)
    }

    /// What it shows, with nothing to pick while that is nothing.
    pub(crate) fn state(&self) -> ModelPickerState {
        self.shows().cloned().unwrap_or_default()
    }

    pub(crate) fn asks(&self) -> Option<&Asks> {
        self.shown.as_ref().map(|(_, asks)| asks)
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn relocalize(&self, locale: Locale, window: &mut Window, cx: &mut App) {
        let placeholder = text::text(locale).model_picker.search_models;
        self.query.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx)
        });
    }

    pub(crate) fn query(&self, cx: &App) -> String {
        self.query.read(cx).value().to_string()
    }

    /// Opens or closes the picker for whoever holds it, who hears no [`Opened`] of it.
    /// Returns whether that changed: with no models to pick from it does not open.
    pub fn set_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if open == self.open {
            return false;
        }
        let state = &self.state();
        if open && state.models.is_empty() {
            return false;
        }
        self.open = open;
        if open {
            let current = state.picked();
            let instance = current
                .and_then(|(selection, _)| selection.0.get("instanceId")?.as_str())
                .map(str::to_owned);
            let tab =
                model_picker::opening_tab(&state.models, &state.favorites, instance.as_deref());
            self.query
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.tab = tab;
            self.column = Column::List;
            self.legacy_expanded = current
                .and_then(|(_, index)| index)
                .is_some_and(|index| state.models[index].is_legacy);
            let rows = self.picker_rows(state, cx);
            let index = current.and_then(|(_, index)| index);
            self.highlight = rows
                .iter()
                .position(|row| matches!(row, Row::Model(at) if Some(*at) == index))
                .unwrap_or(0);
            self.option_row = None;
            let highlight = self.highlight;
            self.scroll.scroll_to_item(highlight);
        }
        cx.notify();
        true
    }

    /// Opens or closes the picker as the user does in it.
    pub(crate) fn user_opens(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.set_open(open, window, cx)
            && let Some(opened) = self.asks().and_then(|asks| asks.opened.as_ref())
        {
            opened.send(Opened(open), cx);
        }
    }

    /// Goes to the `n`th model that the list shows, and gives it to whoever holds the
    /// picker, to go on with it.
    pub fn jump(&mut self, n: usize, cx: &mut Context<Self>) -> Option<ModelChoice> {
        let state = &self.state();
        let rows = self.picker_rows(state, cx);
        let index = model_picker::jump_target(&rows, n)?;
        let choice = state.models.get(index)?.clone();
        self.highlight = rows
            .iter()
            .position(|row| row == &Row::Model(index))
            .unwrap_or(0);
        self.column = Column::Options;
        self.option_row = None;
        cx.notify();
        Some(choice)
    }

    /// The button that says what is picked, with the popover it opens. `None` while there
    /// is nothing to pick a model for.
    pub fn render_control(&self, entity: Entity<Self>, cx: &App) -> Option<AnyElement> {
        let (state, _) = self.shown.as_ref()?;
        Some(render::render_control(self, entity, state, cx))
    }

    /// The rows the list shows now.
    pub(crate) fn picker_rows(&self, state: &ModelPickerState, cx: &App) -> Vec<Row> {
        model_picker::rows(
            &state.models,
            &self.tab,
            &state.favorites,
            &self.query(cx),
            self.legacy_expanded,
        )
    }

    /// Moves the active target to the model at `index` of `state.models`, and
    /// the keyboard to its options, as upstream's docked picker does.
    pub(crate) fn pick_model(&mut self, index: usize, cx: &mut Context<Self>) {
        let state = self.state();
        let Some(choice) = state.models.get(index).cloned() else {
            return;
        };
        if let Some(asks) = self.asks() {
            asks.pick.send(Pick(choice), cx);
        }
        self.column = Column::Options;
        self.option_row = None;
        cx.notify();
    }

    /// Stars or unstars the model at `index`.
    pub(crate) fn toggle_favorite(&mut self, index: usize, cx: &mut Context<Self>) {
        let state = self.state();
        let Some(choice) = state.models.get(index).cloned() else {
            return;
        };
        let starred = !model_picker::is_favorite(&state.favorites, &choice);
        if let Some(asks) = self.asks() {
            asks.star.send(Star { choice, starred }, cx);
        }
        cx.notify();
    }

    /// Shows or hides the tab's older models. The row that does it trails
    /// the list, so it keeps the highlight where it moved to.
    pub(crate) fn toggle_legacy(&mut self, cx: &mut Context<Self>) {
        let state = self.state();
        self.legacy_expanded = !self.legacy_expanded;
        if let Some(at) = self
            .picker_rows(&state, cx)
            .iter()
            .position(|row| matches!(row, Row::Legacy { .. }))
        {
            self.highlight = at;
            self.column = Column::List;
            self.scroll.scroll_to_item(at);
        }
        cx.notify();
    }

    pub(crate) fn select_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        self.highlight = 0;
        self.legacy_expanded = false;
        self.scroll.scroll_to_item(0);
        if !self.query(cx).is_empty() {
            self.query
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    /// The rows of the option column, in order.
    pub(crate) fn option_rows(&self, state: &ModelPickerState) -> Vec<OptionRow> {
        let Some((_, choice)) = state.picked_choice() else {
            return Vec::new();
        };
        let placed = model_picker::layout(&choice.options);
        let mut rows: Vec<OptionRow> = placed
            .reasoning
            .map(|option| match option.kind {
                OptionKind::Boolean => [true, false]
                    .into_iter()
                    .map(|on| OptionRow::Choice {
                        option: option.id.clone(),
                        choice: on.to_string(),
                    })
                    .collect(),
                _ => model_picker::offered_choices(option)
                    .into_iter()
                    .map(|choice| OptionRow::Choice {
                        option: option.id.clone(),
                        choice: choice.id.clone(),
                    })
                    .collect(),
            })
            .unwrap_or_default();
        rows.extend(placed.others.iter().map(|option| match option.kind {
            OptionKind::Boolean => OptionRow::Flag {
                option: option.id.clone(),
            },
            _ => OptionRow::Menu {
                option: option.id.clone(),
            },
        }));
        rows
    }

    /// The highlighted row of the option column.
    pub(crate) fn option_cursor(&self, state: &ModelPickerState) -> usize {
        self.option_row
            .unwrap_or_else(|| self.checked_option_row(state))
    }

    /// The row of the level the selection is on, else the first.
    fn checked_option_row(&self, state: &ModelPickerState) -> usize {
        let Some((selection, choice)) = state.picked_choice() else {
            return 0;
        };
        self.option_rows(state)
            .iter()
            .position(|row| match row {
                OptionRow::Choice { option, choice: id } => choice
                    .options
                    .iter()
                    .find(|candidate| &candidate.id == option)
                    .is_some_and(|option| option_is(selection, option, id)),
                _ => false,
            })
            .unwrap_or(0)
    }

    pub(crate) fn set_option(&mut self, id: &str, value: OptionValue, cx: &mut Context<Self>) {
        if let Some(asks) = self.asks() {
            let id = id.to_owned();
            asks.set_option.send(SetOption { id, value }, cx);
        }
        cx.notify();
    }

    /// Does what Enter does on the option row at `index`.
    pub(crate) fn take_option_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let state = self.state();
        let Some((selection, choice)) = state.picked_choice() else {
            return;
        };
        let Some(row) = self.option_rows(&state).get(index).cloned() else {
            return;
        };
        let find = |id: &str| choice.options.iter().find(|option| option.id == id);
        let update = match row {
            OptionRow::Choice { option, choice: id } => {
                let value = match find(&option).map(|option| &option.kind) {
                    Some(OptionKind::Boolean) => OptionValue::Flag(id == "true"),
                    _ => OptionValue::Choice(id),
                };
                Some((option, value))
            }
            OptionRow::Flag { option } => {
                let on = find(&option).is_some_and(|descriptor| {
                    models::option_value(selection, descriptor) == OptionValue::Flag(true)
                });
                Some((option, OptionValue::Flag(!on)))
            }
            OptionRow::Menu { option } => find(&option).and_then(|descriptor| {
                let choices = model_picker::offered_choices(descriptor);
                let OptionValue::Choice(current) = models::option_value(selection, descriptor)
                else {
                    return None;
                };
                let at = choices.iter().position(|choice| choice.id == current);
                let next = at.map_or(0, |at| (at + 1) % choices.len().max(1));
                choices
                    .get(next)
                    .map(|next| (option, OptionValue::Choice(next.id.clone())))
            }),
        };
        if let Some((option, value)) = update {
            self.set_option(&option, value, cx);
        }
        self.option_row = Some(index);
        cx.notify();
    }

    // The keys of the open picker.

    pub(crate) fn picker_move(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state();
        let step = |at: usize, len: usize| {
            if len == 0 {
                0
            } else if down {
                (at + 1).min(len - 1)
            } else {
                at.saturating_sub(1)
            }
        };
        match self.column {
            Column::Rail => {
                let tab = model_picker::adjacent_tab(&state.models, &self.tab, down);
                self.select_tab(tab, window, cx);
            }
            Column::List => {
                let len = self.picker_rows(&state, cx).len();
                self.highlight = step(self.highlight, len);
                self.scroll.scroll_to_item(self.highlight);
            }
            Column::Options => {
                let len = self.option_rows(&state).len();
                let at = self.option_cursor(&state);
                self.option_row = Some(step(at, len));
            }
        }
        cx.notify();
    }

    pub(crate) fn picker_enter(&mut self, cx: &mut Context<Self>) {
        let state = self.state();
        match self.column {
            Column::Rail => self.column = Column::List,
            Column::List => match self.picker_rows(&state, cx).get(self.highlight) {
                Some(Row::Model(index)) => self.pick_model(*index, cx),
                Some(Row::Legacy { .. }) => self.toggle_legacy(cx),
                None => {}
            },
            Column::Options => self.take_option_row(self.option_cursor(&state), cx),
        }
        cx.notify();
    }

    /// Left at the start of the search goes to the rail; in the option
    /// column it goes back to the list. Otherwise it moves the caret.
    pub(crate) fn picker_left(&mut self, cx: &mut Context<Self>) -> bool {
        let handled = match self.column {
            Column::Options => {
                self.column = Column::List;
                true
            }
            Column::List if self.query(cx).is_empty() => {
                self.column = Column::Rail;
                true
            }
            _ => false,
        };
        cx.notify();
        handled
    }

    /// Right at the end of the search goes to the option column, picking the
    /// highlighted model first as upstream does; on the rail it goes to the
    /// list.
    pub(crate) fn picker_right(&mut self, cx: &mut Context<Self>) -> bool {
        let state = self.state();
        let at_end = self.query.read(cx).cursor() >= self.query(cx).len();
        let handled = match self.column {
            Column::Rail => {
                self.column = Column::List;
                true
            }
            Column::List if at_end => {
                let current = state.picked().and_then(|(_, index)| index);
                match self.picker_rows(&state, cx).get(self.highlight) {
                    Some(Row::Model(index)) if Some(*index) != current => {
                        self.pick_model(*index, cx)
                    }
                    _ => {
                        self.column = Column::Options;
                        self.option_row = None;
                    }
                }
                true
            }
            _ => false,
        };
        cx.notify();
        handled
    }

    /// Tab moves to the next column, Shift-Tab to the one before.
    pub(crate) fn picker_tab(&mut self, forward: bool, cx: &mut Context<Self>) {
        let searching = !self.query(cx).is_empty();
        self.column = match (self.column, forward) {
            (Column::Rail, true) => Column::List,
            (Column::List, true) => Column::Options,
            (Column::List, false) if !searching => Column::Rail,
            (Column::Options, false) => Column::List,
            (column, _) => column,
        };
        if self.column == Column::Options {
            self.option_row = None;
        }
        cx.notify();
    }

    pub(crate) fn picker_jump(&mut self, n: usize, cx: &mut Context<Self>) {
        if let Some(choice) = self.jump(n, cx)
            && let Some(asks) = self.asks()
        {
            asks.pick.send(Pick(choice), cx);
        }
    }

    pub(crate) fn picker_adjacent_tab(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state();
        let tab = model_picker::adjacent_tab(&state.models, &self.tab, forward);
        self.select_tab(tab, window, cx);
    }
}

/// Whether `option` is on `value` in `selection`.
pub(crate) fn option_is(
    selection: &ModelSelection,
    option: &OptionDescriptor,
    value: &str,
) -> bool {
    match models::option_value(selection, option) {
        OptionValue::Choice(current) => current == value,
        OptionValue::Flag(on) => on.to_string() == value,
    }
}
