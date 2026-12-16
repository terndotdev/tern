//! The composer's model picker, as T3 Code draws it: a rail of providers
//! with Favorites on top, the search and the models of the tab, the chosen
//! model's options beside them, and a bar under all three with the speed,
//! Ultracode and the permission mode.
//!
//! Ported from `ProviderModelPicker.tsx`, `ModelPickerContent.tsx`,
//! `ModelPickerSidebar.tsx`, `ModelListRow.tsx` and `ComposerModelEffort.tsx`
//! in `upstream/apps/web/src/components/chat`. What it lists and in what
//! order is `tern_providers::model_picker`.

use gpui_kit::component::input::{
    Enter, Escape, IndentInline, MoveDown, MoveLeft, MoveRight, MoveUp, OutdentInline, SelectToEnd,
    SelectToStart,
};
use gpui_kit::component::switch::Switch;
use tern_protocol::server::{FavoriteChange, ModelFavorite};
use tern_providers::model_picker::{self, OptionLayout, Row, Tab};

use super::*;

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
/// `modelPicker.jump.N`. Cmd-1 to Cmd-9 also jump between threads, which
/// hand them to the picker while it is open.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(crate::keymap::primary_key!("1"), PickModel1, Some(CONTEXT)),
        KeyBinding::new(crate::keymap::primary_key!("2"), PickModel2, Some(CONTEXT)),
        KeyBinding::new(crate::keymap::primary_key!("3"), PickModel3, Some(CONTEXT)),
        KeyBinding::new(crate::keymap::primary_key!("4"), PickModel4, Some(CONTEXT)),
        KeyBinding::new(crate::keymap::primary_key!("5"), PickModel5, Some(CONTEXT)),
        KeyBinding::new(crate::keymap::primary_key!("6"), PickModel6, Some(CONTEXT)),
        KeyBinding::new(crate::keymap::primary_key!("7"), PickModel7, Some(CONTEXT)),
        KeyBinding::new(crate::keymap::primary_key!("8"), PickModel8, Some(CONTEXT)),
        KeyBinding::new(crate::keymap::primary_key!("9"), PickModel9, Some(CONTEXT)),
    ]);
}

/// The model list with the rail, upstream's `max-w-90`.
const LIST_WIDTH: f32 = 360.;
/// The rail, upstream's `w-11`.
const RAIL_WIDTH: f32 = 44.;
/// The option column, upstream's `w-48`.
const COLUMN_WIDTH: f32 = 192.;
/// The three columns, upstream's `h-86.5`, the same for every tab and model
/// so the popover never resizes under the pointer.
const BODY_HEIGHT: f32 = 346.;
/// A model row, upstream's combobox item with its star button.
const ROW_HEIGHT: f32 = 32.;

/// Where the arrow keys work. Focus stays in the search, as typing always
/// searches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Column {
    Rail,
    #[default]
    List,
    Options,
}

/// A row of the option column, for the keyboard.
#[derive(Debug, Clone, PartialEq, Eq)]
enum OptionRow {
    /// A level of the reasoning control, or a choice of another select.
    Choice { option: String, choice: String },
    /// A flag, which Enter turns over.
    Flag { option: String },
    /// Another select, which Enter moves to its next choice.
    Menu { option: String },
}

pub(super) struct ModelPicker {
    pub(super) open: bool,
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
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let placeholder = t(cx).search_models;
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let query_events = cx.subscribe_in(&query, window, |this, _, event, _, cx| {
            if let InputEvent::Change = event {
                let picker = &mut this.model_picker;
                // Typing searches the list again, from its top.
                picker.highlight = 0;
                picker.column = Column::List;
                picker.scroll.scroll_to_item(0);
                cx.notify();
            }
        });
        Self {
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

    pub(super) fn relocalize(&self, placeholder: &'static str, window: &mut Window, cx: &mut App) {
        self.query.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx)
        });
    }

    fn query(&self, cx: &App) -> String {
        self.query.read(cx).value().to_string()
    }
}

impl Workspace {
    /// The models the user starred on the active server.
    fn favorites(&self) -> &[ModelFavorite] {
        self.servers
            .active()
            .and_then(|server| server.config.as_ref())
            .and_then(|config| config.settings.favorites.as_deref())
            .unwrap_or_default()
    }

    /// The model the composer sends to, and its selection.
    fn picked(&self) -> Option<(Target, ModelSelection, Option<usize>)> {
        let target = self.settings_target()?;
        let (selection, _, _) = self.current_settings(&target)?;
        let index = self.models.iter().position(|choice| choice.is(&selection));
        Some((target, selection, index))
    }

    /// Opens or closes the model picker. It opens on Favorites when a
    /// starred model can be picked, else on the current model's provider,
    /// with the current model highlighted.
    pub(super) fn set_model_picker_open(
        &mut self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if open == self.model_picker.open {
            return;
        }
        if open && self.models.is_empty() {
            return;
        }
        self.model_picker.open = open;
        if open {
            self.open_picker = Some(Picker::Model);
            let current = self.picked();
            let instance = current
                .as_ref()
                .and_then(|(_, selection, _)| selection.0.get("instanceId")?.as_str())
                .map(str::to_owned);
            let tab =
                model_picker::opening_tab(&self.models, self.favorites(), instance.as_deref());
            let picker = &mut self.model_picker;
            picker
                .query
                .update(cx, |input, cx| input.set_value("", window, cx));
            picker.tab = tab;
            picker.column = Column::List;
            picker.legacy_expanded = current
                .as_ref()
                .and_then(|(_, _, index)| *index)
                .is_some_and(|index| self.models[index].is_legacy);
            let rows = self.picker_rows(cx);
            let index = current.and_then(|(_, _, index)| index);
            self.model_picker.highlight = rows
                .iter()
                .position(|row| matches!(row, Row::Model(at) if Some(*at) == index))
                .unwrap_or(0);
            self.model_picker.option_row = None;
            let highlight = self.model_picker.highlight;
            self.model_picker.scroll.scroll_to_item(highlight);
        } else if self.open_picker == Some(Picker::Model) {
            self.open_picker = None;
        }
        cx.notify();
    }

    /// The rows the list shows now.
    fn picker_rows(&self, cx: &App) -> Vec<Row> {
        let picker = &self.model_picker;
        model_picker::rows(
            &self.models,
            &picker.tab,
            self.favorites(),
            &picker.query(cx),
            picker.legacy_expanded,
        )
    }

    /// Moves the thread or new thread to the model at `index` of the
    /// models, with the options last chosen for it, and the keyboard to its
    /// options, as upstream's docked picker does.
    fn pick_model(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(choice) = self.models.get(index) else {
            return;
        };
        let Some(target) = self.settings_target() else {
            return;
        };
        // The options last chosen for the model come back with it.
        let current = self.picked().map(|(_, selection, _)| selection);
        let selection = prefs::get(cx)
            .model_options
            .selection(choice, current.as_ref());
        self.set_model(target, selection, cx);
        self.model_picker.column = Column::Options;
        self.model_picker.option_row = None;
    }

    /// Stars or unstars the model at `index`. The star shows at once; the
    /// server keeps it, and its settings replace this guess when they come.
    fn toggle_favorite(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(choice) = self.models.get(index).cloned() else {
            return;
        };
        let favorite = !model_picker::is_favorite(self.favorites(), &choice);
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
            config.settings.favorites = Some(model_picker::set_favorite(
                starred,
                &choice.instance_id,
                &choice.slug,
                favorite,
            ));
        }
        cx.notify();
    }

    /// Shows or hides the tab's older models. The row that does it trails
    /// the list, so it keeps the highlight where it moved to.
    fn toggle_legacy(&mut self, cx: &mut Context<Self>) {
        self.model_picker.legacy_expanded = !self.model_picker.legacy_expanded;
        if let Some(at) = self
            .picker_rows(cx)
            .iter()
            .position(|row| matches!(row, Row::Legacy { .. }))
        {
            self.model_picker.highlight = at;
            self.model_picker.column = Column::List;
            self.model_picker.scroll.scroll_to_item(at);
        }
        cx.notify();
    }

    fn select_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        let picker = &mut self.model_picker;
        picker.tab = tab;
        picker.highlight = 0;
        picker.legacy_expanded = false;
        picker.scroll.scroll_to_item(0);
        if !picker.query(cx).is_empty() {
            picker
                .query
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    /// The model the current selection is on, with its selection.
    fn picked_choice(&self) -> Option<(Target, ModelSelection, ModelChoice)> {
        let (target, selection, index) = self.picked()?;
        Some((target, selection, self.models.get(index?)?.clone()))
    }

    /// The rows of the option column, in order.
    fn option_rows(&self) -> Vec<OptionRow> {
        let Some((_, _, choice)) = self.picked_choice() else {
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
    fn option_cursor(&self) -> usize {
        self.model_picker
            .option_row
            .unwrap_or_else(|| self.checked_option_row())
    }

    /// The row of the level the selection is on, else the first.
    fn checked_option_row(&self) -> usize {
        let Some((_, selection, choice)) = self.picked_choice() else {
            return 0;
        };
        self.option_rows()
            .iter()
            .position(|row| match row {
                OptionRow::Choice { option, choice: id } => choice
                    .options
                    .iter()
                    .find(|candidate| &candidate.id == option)
                    .is_some_and(|option| option_is(&selection, option, id)),
                _ => false,
            })
            .unwrap_or(0)
    }

    /// Sets option `id` of the current model to `value`.
    pub(super) fn set_option(&mut self, id: &str, value: OptionValue, cx: &mut Context<Self>) {
        let Some((target, selection, _)) = self.picked_choice() else {
            return;
        };
        let next = models::with_option(&selection, id, value);
        if prefs::remember_model_options(&next, cx) {
            self.send_model_options(&next);
        }
        self.set_model(target, next, cx);
    }

    /// Does what Enter does on the option row at `index`.
    fn take_option_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((_, selection, choice)) = self.picked_choice() else {
            return;
        };
        let Some(row) = self.option_rows().get(index).cloned() else {
            return;
        };
        let find = |id: &str| choice.options.iter().find(|option| option.id == id);
        match row {
            OptionRow::Choice { option, choice: id } => {
                let value = match find(&option).map(|option| &option.kind) {
                    Some(OptionKind::Boolean) => OptionValue::Flag(id == "true"),
                    _ => OptionValue::Choice(id),
                };
                self.set_option(&option, value, cx);
            }
            OptionRow::Flag { option } => {
                let on = find(&option).is_some_and(|descriptor| {
                    models::option_value(&selection, descriptor) == OptionValue::Flag(true)
                });
                self.set_option(&option, OptionValue::Flag(!on), cx);
            }
            OptionRow::Menu { option } => {
                let Some(descriptor) = find(&option) else {
                    return;
                };
                let choices = model_picker::offered_choices(descriptor);
                let OptionValue::Choice(current) = models::option_value(&selection, descriptor)
                else {
                    return;
                };
                let at = choices.iter().position(|choice| choice.id == current);
                let next = at.map_or(0, |at| (at + 1) % choices.len().max(1));
                if let Some(next) = choices.get(next) {
                    let next = next.id.clone();
                    self.set_option(&option, OptionValue::Choice(next), cx);
                }
            }
        }
        self.model_picker.option_row = Some(index);
    }

    // The keys of the open picker.

    fn picker_move(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let step = |at: usize, len: usize| {
            if len == 0 {
                0
            } else if down {
                (at + 1).min(len - 1)
            } else {
                at.saturating_sub(1)
            }
        };
        match self.model_picker.column {
            Column::Rail => {
                let tab = model_picker::adjacent_tab(&self.models, &self.model_picker.tab, down);
                self.select_tab(tab, window, cx);
            }
            Column::List => {
                let len = self.picker_rows(cx).len();
                let picker = &mut self.model_picker;
                picker.highlight = step(picker.highlight, len);
                picker.scroll.scroll_to_item(picker.highlight);
            }
            Column::Options => {
                let len = self.option_rows().len();
                let at = self.option_cursor();
                self.model_picker.option_row = Some(step(at, len));
            }
        }
        cx.notify();
    }

    fn picker_enter(&mut self, cx: &mut Context<Self>) {
        match self.model_picker.column {
            Column::Rail => self.model_picker.column = Column::List,
            Column::List => match self.picker_rows(cx).get(self.model_picker.highlight) {
                Some(Row::Model(index)) => self.pick_model(*index, cx),
                Some(Row::Legacy { .. }) => self.toggle_legacy(cx),
                None => {}
            },
            Column::Options => self.take_option_row(self.option_cursor(), cx),
        }
        cx.notify();
    }

    /// Left at the start of the search goes to the rail; in the option
    /// column it goes back to the list. Otherwise it moves the caret.
    fn picker_left(&mut self, cx: &mut Context<Self>) -> bool {
        let picker = &mut self.model_picker;
        let handled = match picker.column {
            Column::Options => {
                picker.column = Column::List;
                true
            }
            Column::List if picker.query(cx).is_empty() => {
                picker.column = Column::Rail;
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
    fn picker_right(&mut self, cx: &mut Context<Self>) -> bool {
        let picker = &self.model_picker;
        let at_end = picker.query.read(cx).cursor() >= picker.query(cx).len();
        let handled = match picker.column {
            Column::Rail => {
                self.model_picker.column = Column::List;
                true
            }
            Column::List if at_end => {
                let current = self.picked().and_then(|(_, _, index)| index);
                match self.picker_rows(cx).get(picker.highlight) {
                    Some(Row::Model(index)) if Some(*index) != current => {
                        self.pick_model(*index, cx)
                    }
                    _ => {
                        self.model_picker.column = Column::Options;
                        self.model_picker.option_row = None;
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
    fn picker_tab(&mut self, forward: bool, cx: &mut Context<Self>) {
        let picker = &mut self.model_picker;
        let searching = !picker.query(cx).is_empty();
        picker.column = match (picker.column, forward) {
            (Column::Rail, true) => Column::List,
            (Column::List, true) => Column::Options,
            (Column::List, false) if !searching => Column::Rail,
            (Column::Options, false) => Column::List,
            (column, _) => column,
        };
        if picker.column == Column::Options {
            self.model_picker.option_row = None;
        }
        cx.notify();
    }

    pub(super) fn picker_jump(&mut self, n: usize, cx: &mut Context<Self>) {
        let rows = self.picker_rows(cx);
        if let Some(index) = model_picker::jump_target(&rows, n) {
            self.model_picker.highlight = rows
                .iter()
                .position(|row| row == &Row::Model(index))
                .unwrap_or(0);
            self.pick_model(index, cx);
            cx.notify();
        }
    }

    // Drawing.

    /// The model control in the composer: the provider's mark, the model's
    /// short name, and its effort in muted text, with a bolt while Fast is
    /// on and a workflow mark while Ultracode is. It opens the picker.
    pub(crate) fn render_model_control(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.settings_target()?;
        let t = t(cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let settings = self.current_settings(&target);
        let selection = settings.as_ref().map(|(selection, _, _)| selection.clone());
        let current = selection
            .as_ref()
            .and_then(|selection| self.models.iter().find(|choice| choice.is(selection)));
        let instance = selection
            .as_ref()
            .and_then(|selection| selection.0.get("instanceId")?.as_str());
        let slug = selection
            .as_ref()
            .and_then(|selection| selection.0.get("model")?.as_str());
        // A thread on a provider that cannot run, or on a model the server
        // no longer offers, still names its model.
        let provider = instance.and_then(|instance| {
            self.providers()
                .iter()
                .find(|provider| provider.instance_id == instance)
        });
        let driver = provider.and_then(|provider| provider.driver.clone());
        let name = match (current, slug) {
            (Some(choice), _) => choice.short_name.clone(),
            (None, Some(slug)) => provider
                .and_then(|provider| provider.models.iter().find(|model| model.slug == slug))
                .map_or_else(
                    || slug.to_owned(),
                    |model| {
                        models::short_name(
                            &model.name,
                            model.short_name.as_deref(),
                            driver.as_deref(),
                        )
                    },
                ),
            (None, None) => t.choose_a_model.to_owned(),
        };
        let (effort, fast, ultracode) = match (current, &selection) {
            (Some(choice), Some(selection)) => trigger_traits(choice, selection, cx),
            _ => (None, false, false),
        };
        let trigger = Button::new("model-picker")
            .ghost()
            .small()
            .disabled(self.models.is_empty() && current.is_none())
            .tooltip(t.choose_a_model)
            .child(
                h_flex()
                    .gap_1p5()
                    .min_w_0()
                    .when(slug.is_some(), |this| {
                        let name = provider
                            .and_then(|provider| provider.display_name.clone())
                            .unwrap_or_default();
                        this.child(instance_icon(
                            &self.models,
                            driver.as_deref(),
                            &name,
                            16.,
                            cx,
                        ))
                    })
                    .child(div().max_w(px(224.)).truncate().child(name))
                    .when(effort.is_some() || fast || ultracode, |this| {
                        this.child(
                            h_flex()
                                .gap_1p5()
                                .flex_none()
                                .text_color(muted)
                                .children(effort.map(|effort| div().child(effort)))
                                .when(fast, |this| {
                                    this.child(Icon::new(Lucide::Zap).size_3().text_color(muted))
                                })
                                .when(ultracode, |this| {
                                    this.child(
                                        Icon::new(Lucide::Workflow).size_3().text_color(muted),
                                    )
                                }),
                        )
                    }),
            );
        let workspace = cx.weak_entity();
        let (opened, content) = (workspace.clone(), workspace);
        let popover = Popover::new("model-picker-popover")
            .anchor(Anchor::BottomRight)
            .p_0()
            .rounded(px(look::RADIUS_LG))
            .overflow_hidden()
            .open(self.model_picker.open)
            .track_focus(&self.model_picker.query.focus_handle(cx))
            .on_open_change(move |open, window, cx| {
                let _ = opened.update(cx, |this, cx| this.set_model_picker_open(*open, window, cx));
            })
            .trigger(trigger)
            .content(move |_, window, cx| render_picker(&content, window, cx));
        Some(popover.into_any_element())
    }
}

/// Whether `option` is on `value` in `selection`.
fn option_is(selection: &ModelSelection, option: &OptionDescriptor, value: &str) -> bool {
    match models::option_value(selection, option) {
        OptionValue::Choice(current) => current == value,
        OptionValue::Flag(on) => on.to_string() == value,
    }
}

/// What the trigger shows after the model's name: the reasoning level's
/// name, and whether Fast and Ultracode are on.
///
/// Ported from `describeComposerEffort` in
/// `upstream/apps/web/src/components/chat/ComposerModelEffort.tsx`.
fn trigger_traits(
    choice: &ModelChoice,
    selection: &ModelSelection,
    cx: &App,
) -> (Option<String>, bool, bool) {
    let placed = model_picker::layout(&choice.options);
    let effort = placed.reasoning.and_then(|option| match &option.kind {
        OptionKind::Select { options, .. } => {
            let OptionValue::Choice(value) = models::option_value(selection, option) else {
                return None;
            };
            let found = options.iter().find(|choice| choice.id == value)?;
            Some(crate::l10n::choice_name(
                cx,
                &option.id,
                &found.id,
                &found.label,
            ))
        }
        _ => {
            let t = t(cx);
            let on = models::option_value(selection, option) == OptionValue::Flag(true);
            let name = crate::l10n::option_name(cx, &option.id, &option.label);
            Some(format!(
                "{name} {}",
                if on { t.option_on } else { t.option_off }
            ))
        }
    });
    let fast = placed.speed.is_some_and(|speed| match &speed.kind {
        OptionKind::Boolean => models::option_value(selection, speed) == OptionValue::Flag(true),
        _ => matches!(models::option_value(selection, speed), OptionValue::Choice(tier) if tier != "default"),
    });
    let ultracode = placed
        .ultracode
        .is_some_and(|flag| models::option_value(selection, flag) == OptionValue::Flag(true));
    (effort, fast, ultracode)
}

/// The fill of a hovered or highlighted row, upstream's
/// `bg-foreground/[0.09]`.
fn row_fill(cx: &App) -> Hsla {
    cx.theme().foreground.opacity(0.09)
}

/// The rule between the columns, upstream's `border-border/70`.
fn rule(cx: &App) -> Hsla {
    cx.theme().border.opacity(0.7)
}

/// The tint of the list, the option column and the bar, upstream's
/// `bg-muted/40`.
fn tint(cx: &App) -> Hsla {
    cx.theme().muted.opacity(0.4)
}

/// Gives the search its focus back once a click in the picker is done, as
/// upstream does after a provider or a model is picked: typing always
/// searches, and the picker's own keys, Cmd-1 to Cmd-9 among them, hold only
/// while focus is inside it.
fn keep_search_focus(
    picker: &ModelPicker,
    cx: &App,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    let focus = picker.query.focus_handle(cx);
    move |_, window, cx| {
        let focus = focus.clone();
        window.defer(cx, move |window, cx| focus.focus(window, cx));
    }
}

/// The open picker.
fn render_picker(
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(entity) = workspace.upgrade() else {
        return div().into_any_element();
    };
    let this = entity.read(cx);
    let picker = &this.model_picker;
    let query = picker.query(cx);
    let searching = !query.trim().is_empty();
    let rows = this.picker_rows(cx);
    let current = this.picked().and_then(|(_, _, index)| index);
    let body = h_flex()
        .h(px(BODY_HEIGHT))
        .min_h_0()
        .capture_any_mouse_down(keep_search_focus(picker, cx))
        .when(!searching, |this_| {
            this_.child(render_rail(this, workspace, cx))
        })
        .child(render_list(
            this, workspace, &rows, current, searching, window, cx,
        ))
        .child(render_options(this, workspace, cx));
    let footer = render_footer(this, workspace, cx);
    let actions = workspace.clone();
    let on = move |f: fn(&mut Workspace, &mut Window, &mut Context<Workspace>)| {
        let workspace = actions.clone();
        move |window: &mut Window, cx: &mut App| {
            let _ = workspace.update(cx, |this, cx| f(this, window, cx));
        }
    };
    let jump = |n: usize| {
        let workspace = workspace.clone();
        move |_: &dyn std::any::Any, _: &mut Window, cx: &mut App| {
            let _ = workspace.update(cx, |this, cx| this.picker_jump(n, cx));
        }
    };
    let (left, right, escape) = (workspace.clone(), workspace.clone(), workspace.clone());
    let (up, down, enter, tab, back_tab) = (
        on(|this, window, cx| this.picker_move(false, window, cx)),
        on(|this, window, cx| this.picker_move(true, window, cx)),
        on(|this, _, cx| this.picker_enter(cx)),
        on(|this, _, cx| this.picker_tab(true, cx)),
        on(|this, _, cx| this.picker_tab(false, cx)),
    );
    let (previous, next) = (
        on(|this, window, cx| {
            let tab = model_picker::adjacent_tab(&this.models, &this.model_picker.tab, false);
            this.select_tab(tab, window, cx);
        }),
        on(|this, window, cx| {
            let tab = model_picker::adjacent_tab(&this.models, &this.model_picker.tab, true);
            this.select_tab(tab, window, cx);
        }),
    );
    let jumps: Vec<_> = (1..=model_picker::JUMP_COUNT).map(jump).collect();
    v_flex()
        .key_context(CONTEXT)
        .w(px(LIST_WIDTH + COLUMN_WIDTH))
        .text_sm()
        // The search keeps focus, so the picker takes its keys first.
        .capture_action(move |_: &MoveUp, window, cx| {
            cx.stop_propagation();
            up(window, cx)
        })
        .capture_action(move |_: &MoveDown, window, cx| {
            cx.stop_propagation();
            down(window, cx)
        })
        .capture_action(move |action: &Enter, window, cx| {
            if !action.secondary {
                cx.stop_propagation();
                enter(window, cx)
            }
        })
        .capture_action(move |_: &IndentInline, window, cx| {
            cx.stop_propagation();
            tab(window, cx)
        })
        .capture_action(move |_: &OutdentInline, window, cx| {
            cx.stop_propagation();
            back_tab(window, cx)
        })
        .capture_action(move |_: &MoveLeft, _, cx| {
            let handled = left
                .update(cx, |this, cx| this.picker_left(cx))
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        })
        .capture_action(move |_: &MoveRight, _, cx| {
            let handled = right
                .update(cx, |this, cx| this.picker_right(cx))
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        })
        .capture_action(move |_: &Escape, window, cx| {
            cx.stop_propagation();
            let _ = escape.update(cx, |this, cx| this.set_model_picker_open(false, window, cx));
        })
        // Upstream's previous and next provider, Cmd-Shift-Up and Down, which
        // the search binds to selecting.
        .capture_action(move |_: &SelectToStart, window, cx| {
            cx.stop_propagation();
            previous(window, cx)
        })
        .capture_action(move |_: &SelectToEnd, window, cx| {
            cx.stop_propagation();
            next(window, cx)
        })
        .on_action({
            let jump = jumps[0].clone();
            move |action: &PickModel1, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[1].clone();
            move |action: &PickModel2, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[2].clone();
            move |action: &PickModel3, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[3].clone();
            move |action: &PickModel4, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[4].clone();
            move |action: &PickModel5, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[5].clone();
            move |action: &PickModel6, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[6].clone();
            move |action: &PickModel7, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[7].clone();
            move |action: &PickModel8, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[8].clone();
            move |action: &PickModel9, window, cx| jump(action, window, cx)
        })
        .child(body)
        .child(footer)
        .into_any_element()
}

/// The rail: Favorites, a rule, then a mark for each provider that can run.
/// The tab on show carries a short bar on its right.
fn render_rail(this: &Workspace, workspace: &WeakEntity<Workspace>, cx: &App) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let picker = &this.model_picker;
    let focused = picker.column == Column::Rail;
    let item = |id: SharedString, tab: Tab, icon: AnyElement, tooltip: SharedString| {
        let selected = picker.tab == tab;
        let workspace = workspace.clone();
        div()
            .id(id)
            .relative()
            .w_full()
            .h(px(RAIL_WIDTH - 8.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius)
            .cursor_pointer()
            .text_color(theme.foreground)
            .hover(|style| style.bg(theme.foreground.opacity(0.1)))
            .when(selected && focused, |this| {
                this.bg(theme.foreground.opacity(0.1))
            })
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .on_click(move |_, window, cx| {
                let tab = tab.clone();
                let _ = workspace.update(cx, |this, cx| {
                    this.select_tab(tab, window, cx);
                    this.model_picker.column = Column::List;
                });
            })
            .child(icon)
            .when(selected, |this| {
                this.child(
                    div()
                        .absolute()
                        .right_0()
                        .top(px((RAIL_WIDTH - 8.) / 2. - 10.))
                        .h(px(20.))
                        .w(px(3.))
                        .rounded_full()
                        .bg(theme.primary),
                )
            })
    };
    let favorites = item(
        "rail-favorites".into(),
        Tab::Favorites,
        Icon::new(Lucide::StarFill).size_5().into_any_element(),
        t.favorites.into(),
    );
    let providers = model_picker::providers(&this.models)
        .into_iter()
        .map(|choice| {
            item(
                format!("rail-{}", choice.instance_id).into(),
                Tab::Provider(choice.instance_id.clone()),
                instance_icon(
                    &this.models,
                    choice.driver.as_deref(),
                    &choice.provider,
                    20.,
                    cx,
                ),
                choice.provider.clone().into(),
            )
        });
    v_flex()
        .id("model-picker-rail")
        .w(px(RAIL_WIDTH))
        .flex_none()
        .h_full()
        .p_1()
        .gap_1()
        .bg(theme.muted.opacity(0.3))
        .overflow_y_scroll()
        .child(favorites)
        .child(div().border_b_1().border_color(rule(cx)))
        .children(providers)
        .into_any_element()
}

/// The search and the list of models.
fn render_list(
    this: &Workspace,
    workspace: &WeakEntity<Workspace>,
    rows: &[Row],
    current: Option<usize>,
    searching: bool,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let picker = &this.model_picker;
    let favorites = this.favorites();
    let focused = picker.query.focus_handle(cx).is_focused(window);
    let jumps = model_picker::jump_targets(rows);
    let in_favorites = picker.tab == Tab::Favorites && !searching;
    let search = div().flex_none().px_3().pt(px(10.)).child(
        h_flex()
            .gap_1()
            .pb_1p5()
            .border_b_1()
            .border_color(if focused { theme.ring } else { rule(cx) })
            .child(
                Icon::new(Lucide::Search)
                    .size_4()
                    .flex_none()
                    .text_color(theme.muted_foreground.opacity(0.55)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&picker.query).appearance(false).small()),
            ),
    );
    let list = rows.iter().enumerate().map(|(at, row)| {
        let highlighted = picker.column == Column::List && at == picker.highlight;
        let workspace = workspace.clone();
        let hover = workspace.clone();
        let base = h_flex()
            .id(("model-row", at))
            .w_full()
            .h(px(ROW_HEIGHT))
            .flex_none()
            .px_2()
            .gap_2()
            .rounded(px(4.))
            .cursor_pointer()
            .when(highlighted, |this| this.bg(row_fill(cx)))
            .on_hover(move |hovered, _, cx| {
                if *hovered {
                    let _ = hover.update(cx, |this, cx| {
                        let picker = &mut this.model_picker;
                        if picker.column != Column::List || picker.highlight != at {
                            picker.column = Column::List;
                            picker.highlight = at;
                            cx.notify();
                        }
                    });
                }
            });
        match *row {
            // Upstream's plain combobox item, a little lower than a model.
            Row::Legacy { expanded } => base
                .h(px(28.))
                .on_click(move |_, _, cx| {
                    let _ = workspace.update(cx, |this, cx| this.toggle_legacy(cx));
                })
                .child(
                    div()
                        .text_color(if highlighted {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child(if expanded { t.show_less } else { t.show_more }),
                )
                .into_any_element(),
            Row::Model(index) => {
                let choice = &this.models[index];
                let favorite = model_picker::is_favorite(favorites, choice);
                let jump = jumps.iter().position(|target| *target == index);
                let star_workspace = workspace.clone();
                let show_star = highlighted || (favorite && !in_favorites);
                let star = Button::new(("star", index))
                    .ghost()
                    .xsmall()
                    .tooltip(if favorite {
                        t.remove_from_favorites
                    } else {
                        t.add_to_favorites
                    })
                    .child(
                        Icon::new(if favorite {
                            Lucide::StarFill
                        } else {
                            Lucide::Star
                        })
                        .size_3()
                        .text_color(if favorite {
                            theme.warning
                        } else {
                            theme.muted_foreground
                        }),
                    )
                    .when(!show_star, |this| this.invisible())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let _ =
                            star_workspace.update(cx, |this, cx| this.toggle_favorite(index, cx));
                    });
                base.on_click(move |_, _, cx| {
                    let _ = workspace.update(cx, |this, cx| this.pick_model(index, cx));
                })
                .child(instance_icon(
                    &this.models,
                    choice.driver.as_deref(),
                    &choice.provider,
                    16.,
                    cx,
                ))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(div().min_w_0().truncate().child(choice.name.clone()))
                        .when(current == Some(index), |this| {
                            this.child(
                                Icon::new(Lucide::Check)
                                    .size_3p5()
                                    .flex_none()
                                    .text_color(theme.muted_foreground),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap_1p5()
                        .child(star)
                        .children(jump.map(|jump| {
                            let modifier = if cfg!(target_os = "linux") {
                                "Ctrl+"
                            } else {
                                "⌘"
                            };
                            kbd(format!("{modifier}{}", jump + 1), cx)
                        })),
                )
                .into_any_element()
            }
        }
    });
    let empty = rows.is_empty().then(|| {
        div()
            .p_2()
            .text_center()
            .text_color(theme.muted_foreground)
            .child(if in_favorites {
                t.no_favorites_yet
            } else {
                t.no_models_found
            })
    });
    v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .bg(tint(cx))
        .when(!searching, |this| this.border_l_1().border_color(rule(cx)))
        .child(search)
        .child(
            v_flex()
                .id("model-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&picker.scroll)
                .py_1p5()
                .pl_2()
                .pr(px(4.))
                .gap(px(2.))
                .children(list)
                .children(empty),
        )
        .into_any_element()
}

/// A shortcut chip, upstream's `Kbd`.
fn kbd(label: String, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(20.))
        .min_w(px(20.))
        .px_1()
        .rounded(px(4.))
        .bg(theme.foreground.opacity(0.07))
        .text_xs()
        .font_medium()
        .text_color(theme.muted_foreground)
        .child(label)
}

/// The option column: the chosen model's reasoning levels under a header
/// that names the control and the model, then its other options.
fn render_options(this: &Workspace, workspace: &WeakEntity<Workspace>, cx: &App) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let picked = this.picked_choice();
    let placed = picked
        .as_ref()
        .map(|(_, _, choice)| model_picker::layout(&choice.options))
        .unwrap_or_default();
    let heading = match (&placed.reasoning, placed.others.is_empty()) {
        (Some(option), _) => crate::l10n::option_name(cx, &option.id, &option.label),
        (None, false) => t.options_heading.to_owned(),
        (None, true) => t.effort_heading.to_owned(),
    };
    let model = picked
        .as_ref()
        .map(|(_, _, choice)| choice.short_name.clone())
        .unwrap_or_default();
    let header = div().flex_none().px_3().pt(px(10.)).child(
        h_flex()
            .h(px(33.))
            .gap_2()
            .pb_1p5()
            .border_b_1()
            .border_color(rule(cx))
            .child(div().text_color(theme.muted_foreground).child(heading))
            .child(
                div()
                    .ml_auto()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(model),
            ),
    );
    let rows = this.option_rows();
    let focused_row = (this.model_picker.column == Column::Options).then(|| this.option_cursor());
    let body: Vec<AnyElement> = match &picked {
        Some((_, selection, _)) if !rows.is_empty() => {
            option_rows(&placed, &rows, selection, focused_row, workspace, cx)
        }
        _ => vec![
            div()
                .h_8()
                .flex()
                .items_center()
                .px_2()
                .text_color(theme.muted_foreground)
                .child(t.no_effort_levels)
                .into_any_element(),
        ],
    };
    v_flex()
        .w(px(COLUMN_WIDTH))
        .flex_none()
        .h_full()
        .border_l_1()
        .border_color(rule(cx))
        .bg(tint(cx))
        .child(header)
        .child(
            v_flex()
                .id("model-options")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_2()
                .pt(px(10.))
                .pb_1p5()
                .gap(px(2.))
                .children(body),
        )
        .into_any_element()
}

/// The rows of the option column.
fn option_rows(
    placed: &OptionLayout<'_>,
    rows: &[OptionRow],
    selection: &ModelSelection,
    focused: Option<usize>,
    workspace: &WeakEntity<Workspace>,
    cx: &App,
) -> Vec<AnyElement> {
    let t = t(cx);
    let theme = cx.theme();
    let find = |id: &str| {
        placed
            .reasoning
            .into_iter()
            .chain(placed.others.iter().copied())
            .find(|option| option.id == id)
    };
    let row = |at: usize| {
        let workspace = workspace.clone();
        h_flex()
            .id(("option-row", at))
            .w_full()
            .flex_none()
            .px_2()
            .gap_2()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(row_fill(cx)))
            .when(focused == Some(at), |this| this.bg(row_fill(cx)))
            .on_click(move |_, _, cx| {
                let _ = workspace.update(cx, |this, cx| {
                    this.take_option_row(at, cx);
                    this.model_picker.column = Column::Options;
                    cx.notify();
                });
            })
    };
    let mut out = Vec::new();
    for (at, entry) in rows.iter().enumerate() {
        match entry {
            OptionRow::Choice { option, choice } => {
                let Some(descriptor) = find(option) else {
                    continue;
                };
                let checked = option_is(selection, descriptor, choice);
                let (label, is_default) = match &descriptor.kind {
                    OptionKind::Boolean => (
                        if choice == "true" {
                            t.option_on
                        } else {
                            t.option_off
                        }
                        .to_owned(),
                        false,
                    ),
                    _ => model_picker::offered_choices(descriptor)
                        .into_iter()
                        .find(|candidate| &candidate.id == choice)
                        .map(|candidate| {
                            (
                                crate::l10n::choice_name(
                                    cx,
                                    &descriptor.id,
                                    &candidate.id,
                                    &candidate.label,
                                ),
                                candidate.is_default == Some(true),
                            )
                        })
                        .unwrap_or_default(),
                };
                out.push(
                    row(at)
                        .h_8()
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .when(checked, |this| {
                            this.child(Icon::new(Lucide::Check).size_3p5().flex_none())
                        })
                        .when(!checked && is_default, |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground.opacity(0.7))
                                    .child(t.default_choice),
                            )
                        })
                        .into_any_element(),
                );
            }
            OptionRow::Flag { option } | OptionRow::Menu { option } => {
                let Some(descriptor) = find(option) else {
                    continue;
                };
                // The other options sit under a rule after the levels.
                if at > 0 && matches!(rows[at - 1], OptionRow::Choice { .. }) {
                    out.push(
                        div()
                            .flex_none()
                            .my_1()
                            .border_t_1()
                            .border_color(rule(cx))
                            .into_any_element(),
                    );
                }
                let name = crate::l10n::option_name(cx, &descriptor.id, &descriptor.label);
                let value = match models::option_value(selection, descriptor) {
                    OptionValue::Flag(on) => if on { t.option_on } else { t.option_off }.to_owned(),
                    OptionValue::Choice(current) => model_picker::offered_choices(descriptor)
                        .into_iter()
                        .find(|candidate| candidate.id == current)
                        .map(|candidate| {
                            crate::l10n::choice_name(
                                cx,
                                &descriptor.id,
                                &candidate.id,
                                &candidate.label,
                            )
                        })
                        .unwrap_or(current),
                };
                let trailing = match entry {
                    OptionRow::Flag { .. } => {
                        let on =
                            models::option_value(selection, descriptor) == OptionValue::Flag(true);
                        Switch::new(("option-switch", at))
                            .small()
                            .checked(on)
                            .into_any_element()
                    }
                    _ => Icon::new(Lucide::ChevronRight)
                        .size_3p5()
                        .text_color(theme.muted_foreground)
                        .into_any_element(),
                };
                out.push(
                    row(at)
                        .py_1()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(name),
                                )
                                .child(div().truncate().child(value)),
                        )
                        .child(trailing)
                        .into_any_element(),
                );
            }
        }
    }
    out
}

/// The bar under the columns: Standard and Fast, Ultracode, and on the
/// right the permission mode, which opens the mode menu.
fn render_footer(this: &Workspace, workspace: &WeakEntity<Workspace>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let picked = this.picked_choice();
    let placed = picked
        .as_ref()
        .map(|(_, _, choice)| model_picker::layout(&choice.options))
        .unwrap_or_default();
    let selection = picked.as_ref().map(|(_, selection, _)| selection);
    let speed = placed
        .speed
        .zip(selection)
        .map(|(speed, selection)| speed_control(speed, selection, workspace, cx));
    let ultracode = placed
        .ultracode
        .zip(selection)
        .map(|(flag, selection)| ultracode_control(flag, selection, workspace, cx));
    h_flex()
        .flex_none()
        .flex_wrap()
        .gap_2()
        .px_3()
        .py_2()
        .border_t_1()
        .border_color(rule(cx))
        .bg(tint(cx))
        .child(
            h_flex()
                .gap_2()
                .capture_any_mouse_down(keep_search_focus(&this.model_picker, cx))
                .children(speed)
                .children(ultracode),
        )
        .child(div().flex_1())
        .children(this.render_mode_menu_button(workspace, cx))
        .text_color(theme.foreground)
        .into_any_element()
}

/// One segment of a bar control, upstream's `FOOTER_SEGMENT`.
fn segment(
    id: impl Into<ElementId>,
    checked: bool,
    first: bool,
    last: bool,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let radius = theme.radius;
    h_flex()
        .id(id)
        .h_6()
        .px_2()
        .gap_1()
        .justify_center()
        .text_xs()
        .cursor_pointer()
        .when(first, |this| this.rounded_l(radius))
        .when(last, |this| this.rounded_r(radius))
        .text_color(if checked {
            theme.foreground
        } else {
            theme.muted_foreground
        })
        .when(checked, |this| this.bg(theme.input.opacity(0.72)))
        .hover(|style| style.text_color(theme.foreground))
}

/// The tray a bar control's segments sit in.
fn tray(cx: &App) -> Div {
    h_flex()
        .p(px(2.))
        .rounded(px(look::RADIUS_LG))
        .bg(cx.theme().input.opacity(0.4))
}

/// Standard and Fast: a provider's service tiers, or Claude's Fast mode.
fn speed_control(
    speed: &OptionDescriptor,
    selection: &ModelSelection,
    workspace: &WeakEntity<Workspace>,
    cx: &App,
) -> AnyElement {
    let t = t(cx);
    let id = speed.id.clone();
    let choices: Vec<(String, String, bool)> = match &speed.kind {
        OptionKind::Boolean => {
            let on = models::option_value(selection, speed) == OptionValue::Flag(true);
            vec![
                ("false".into(), t.speed_standard.into(), !on),
                ("true".into(), t.speed_fast.into(), on),
            ]
        }
        _ => model_picker::offered_choices(speed)
            .into_iter()
            .map(|choice| {
                (
                    choice.id.clone(),
                    crate::l10n::choice_name(cx, &speed.id, &choice.id, &choice.label),
                    option_is(selection, speed, &choice.id),
                )
            })
            .collect(),
    };
    let count = choices.len();
    let flag = speed.kind == OptionKind::Boolean;
    tray(cx)
        .children(
            choices
                .into_iter()
                .enumerate()
                .map(|(at, (value, label, checked))| {
                    let (workspace, id) = (workspace.clone(), id.clone());
                    let fast = if flag {
                        value == "true"
                    } else {
                        value != "default"
                    };
                    segment(("speed", at), checked, at == 0, at + 1 == count, cx)
                        .when(fast, |this| this.child(Icon::new(Lucide::Zap).size_3()))
                        .child(label)
                        .on_click(move |_, _, cx| {
                            let value = if flag {
                                OptionValue::Flag(value == "true")
                            } else {
                                OptionValue::Choice(value.clone())
                            };
                            let _ =
                                workspace.update(cx, |this, cx| this.set_option(&id, value, cx));
                        })
                }),
        )
        .into_any_element()
}

/// Ultracode, on or off.
fn ultracode_control(
    flag: &OptionDescriptor,
    selection: &ModelSelection,
    workspace: &WeakEntity<Workspace>,
    cx: &App,
) -> AnyElement {
    let on = models::option_value(selection, flag) == OptionValue::Flag(true);
    let (workspace, id) = (workspace.clone(), flag.id.clone());
    tray(cx)
        .child(
            segment("ultracode", on, true, true, cx)
                .child(Icon::new(Lucide::Workflow).size_3())
                .child(crate::l10n::option_name(cx, &flag.id, &flag.label))
                .on_click(move |_, _, cx| {
                    let _ = workspace.update(cx, |this, cx| {
                        this.set_option(&id, OptionValue::Flag(!on), cx)
                    });
                }),
        )
        .into_any_element()
}

/// A provider's mark, with its account's initials at its corner when
/// another account of the same agent is listed, as upstream's instance
/// badge tells a ChatGPT account from another.
fn instance_icon(
    models: &[ModelChoice],
    driver: Option<&str>,
    name: &str,
    size: f32,
    cx: &App,
) -> AnyElement {
    let icon = tern_providers_view::usage::provider_icon(driver, size, cx);
    let listed = model_picker::providers(models)
        .into_iter()
        .map(|choice| choice.driver.as_deref());
    let initials = tern_providers::accounts::initials(name);
    if initials.is_empty() || !tern_providers::accounts::shows_badge(driver, listed) {
        return icon;
    }
    let theme = cx.theme();
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .child(icon)
        .child(
            div()
                .absolute()
                .right(px(-4.))
                .bottom(px(-4.))
                .h(px(12.))
                .min_w(px(12.))
                .px(px(2.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.muted_foreground)
                .text_size(px(7.))
                .font_semibold()
                .line_height(px(8.))
                .child(initials),
        )
        .into_any_element()
}
