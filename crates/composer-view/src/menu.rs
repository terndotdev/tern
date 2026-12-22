//! The menu typing `@`, `/` or `$` opens over the composer: the project's
//! files to mention, the commands to run, or the skills to use, anchored to
//! the composer card as `docs/ui.md` places a popover.
//!
//! Ported in behavior from `ComposerCommandMenu` and `onSelectComposerItem`
//! in `upstream/apps/web/src/components/chat/ChatComposer.tsx`.
//!
//! The composer's view holds the [`Menu`], keeps it in step with the text
//! ([`sync`]), draws it over the card ([`render`]) and lets it have the keys
//! first ([`keys`]).

use std::time::Duration;

use gpui_kit::component::input::{
    Enter, Escape, IndentInline, InlineToken, MoveDown, MoveUp, TextareaState,
};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_composer::composer_menu::{self, CommandAction, CommandItem, Place, Trigger, TriggerKind};
use tern_core::file_picker::{self, FileMatch};
use tern_protocol::project::{ProjectEntry, SearchEntriesResult};
use tern_ui::look::{self, Lucide};

use crate::catalog::{CatalogSource, CommandCatalog};
use crate::text::t;

#[cfg(test)]
mod tests;

/// The most rows the menu lists.
const MAX_ROWS: usize = 50;

/// A row of the open menu.
enum Row {
    File(FileMatch),
    Command(CommandItem),
}

/// What the composer is like where the menu opens, which narrows what it
/// lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Scope {
    /// Whether anything is attached.
    pub attached: bool,
    /// Whether skills join the commands of `/`, as the setting says.
    pub skills_in_commands: bool,
    /// Whether the thread on screen can start a side chat.
    pub side_chat: bool,
}

/// The view of the composer the menu opens over.
pub trait Host: Sized + 'static {
    /// The menu it holds.
    fn menu(&self) -> &Menu;

    /// The menu it holds, to change.
    fn menu_mut(&mut self) -> &mut Menu;

    /// Whether the text may open the menu: there is a thread or a new thread
    /// to write to, and the text is not a sent message recalled as it was.
    /// One that ends in a trigger, such as `/review`, opens no menu until it
    /// is edited, so the arrows keep browsing history.
    fn opens_menu(&self) -> bool;

    /// What the composer is like now.
    fn menu_scope(&self, cx: &App) -> Scope;

    /// Asks the server for the files that match `query`, whose answer goes
    /// to [`Menu::take_files`].
    fn search_files(&mut self, query: String, cx: &mut Context<Self>);

    /// Opens the model menu, as `/model` does.
    fn open_model_menu(window: &mut Window, cx: &mut Context<Self>);

    /// Takes Up, or Down when `down`, while no menu is open: it browses the
    /// sent messages or moves the caret.
    fn arrow(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>);
}

/// The menu of a composer, open or not, which the composer's view holds.
pub struct Menu {
    /// The composer's text.
    field: Entity<TextareaState>,
    /// Reads the provider's commands and skills.
    catalog: Option<CatalogSource>,
    state: State,
}

/// What the menu holds between frames.
#[derive(Default)]
struct State {
    /// The row the keys move and Enter takes.
    highlighted: usize,
    /// The trigger the highlight belongs to, by its kind and query.
    shown: Option<(TriggerKind, String)>,
    /// Where the trigger Escape put away starts, so the menu stays shut
    /// until another one.
    dismissed: Option<(TriggerKind, usize)>,
    /// The file query last sent to the server.
    asked: Option<String>,
    /// The query waiting for typing to pause.
    waiting: Option<String>,
    /// The server's latest answer, with the query it answers.
    answer: Option<(String, Result<Vec<ProjectEntry>, String>)>,
    _wait: Option<Task<()>>,
    scroll: ScrollHandle,
}

impl Menu {
    /// The menu of the composer whose text is `field`.
    pub fn new(field: Entity<TextareaState>) -> Self {
        Self {
            field,
            catalog: None,
            state: State::default(),
        }
    }

    /// Reads the provider's commands and skills from `source` from now on.
    pub fn set_catalog(&mut self, source: CatalogSource) {
        self.catalog = Some(source);
    }

    /// Forgets the files found, which belong to the folder on screen.
    pub fn reset(&mut self) {
        self.state = State::default();
    }

    /// Takes the server's answer to a file search. Returns whether the menu
    /// asked for it last, so its rows changed.
    pub fn take_files(
        &mut self,
        query: String,
        result: Result<SearchEntriesResult, String>,
    ) -> bool {
        let asked = self.state.asked.as_ref() == Some(&query);
        if asked {
            self.state.answer = Some((query, result.map(|result| result.entries)));
        }
        asked
    }

    fn commands(&self, cx: &mut App) -> CommandCatalog {
        self.catalog
            .as_ref()
            .map(|source| source(cx))
            .unwrap_or_default()
    }

    /// Why the file list is empty.
    fn files_empty_text(&self, trigger: &Trigger, cx: &App) -> SharedString {
        let t = t(cx);
        let query = file_picker::server_query(&trigger.query);
        let answered = self.state.answer.as_ref().map(|(asked, _)| asked) == Some(&query);
        match &self.state.answer {
            Some((_, Err(error))) if answered => error.clone().into(),
            _ if !answered => t.searching_files.into(),
            _ if query.is_empty() => t.no_files.into(),
            _ => t.no_matching_files.into(),
        }
    }
}

/// The trigger before the caret, while the composer has focus and the user
/// did not put it away.
fn active_trigger<V: Host>(view: &V, window: &Window, cx: &App) -> Option<Trigger> {
    if !view.opens_menu() {
        return None;
    }
    let menu = view.menu();
    let field = menu.field.read(cx);
    if !field.focus_handle(cx).is_focused(window) || !field.selected_range().is_empty() {
        return None;
    }
    let trigger = composer_menu::detect(&field.value(), field.cursor())?;
    let dismissed = menu.state.dismissed == Some((trigger.kind, trigger.range.start));
    (!dismissed).then_some(trigger)
}

/// Keeps the menu in step with the trigger: forgets a put-away trigger once
/// it is gone, starts the highlight over for a new query, and asks the
/// server for the files a new `@` query names. The view calls it as it
/// draws.
pub fn sync<V: Host>(view: &mut V, window: &Window, cx: &mut Context<V>) {
    let trigger = {
        let field = view.menu().field.read(cx);
        composer_menu::detect(&field.value(), field.cursor())
    };
    if let Some((kind, start)) = view.menu().state.dismissed
        && trigger
            .as_ref()
            .is_none_or(|trigger| (trigger.kind, trigger.range.start) != (kind, start))
    {
        view.menu_mut().state.dismissed = None;
    }
    let trigger = active_trigger(view, window, cx);
    let state = &mut view.menu_mut().state;
    let Some(trigger) = trigger else {
        state.shown = None;
        return;
    };
    let key = (trigger.kind, trigger.query.clone());
    if state.shown.as_ref() != Some(&key) {
        state.shown = Some(key);
        state.highlighted = 0;
        state.scroll.scroll_to_item(0);
    }
    if trigger.kind != TriggerKind::Path {
        return;
    }
    let query = file_picker::server_query(&trigger.query);
    if state.asked.as_ref() == Some(&query) || state.waiting.as_ref() == Some(&query) {
        return;
    }
    // The first files come at once; the rest wait for typing to pause.
    let delay = if state.asked.is_none() {
        0
    } else {
        file_picker::DEBOUNCE_MS
    };
    state.waiting = Some(query.clone());
    state._wait = Some(cx.spawn(async move |view, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(delay))
            .await;
        // The view outlives the wait, unless its window closed.
        let _ = view.update(cx, |view, cx| {
            let state = &mut view.menu_mut().state;
            state.waiting = None;
            state.asked = Some(query.clone());
            view.search_files(query, cx);
        });
    }));
}

/// The rows the menu lists for `trigger`.
fn rows<V: Host>(view: &V, trigger: &Trigger, cx: &mut App) -> Vec<Row> {
    let menu = view.menu();
    match trigger.kind {
        TriggerKind::Path => {
            let Some((query, Ok(entries))) = &menu.state.answer else {
                return Vec::new();
            };
            let fresh = *query == file_picker::server_query(&trigger.query);
            file_picker::matches(entries, &trigger.query, fresh)
                .into_iter()
                .take(MAX_ROWS)
                .map(Row::File)
                .collect()
        }
        TriggerKind::Command => {
            let catalog = menu.commands(cx);
            let text = menu.field.read(cx).value();
            let scope = view.menu_scope(cx);
            let place = Place {
                message_start: text[..trigger.range.start].trim().is_empty(),
                whole_message: text[trigger.range.end..].trim().is_empty() && !scope.attached,
                skills: scope.skills_in_commands,
                side_chat: scope.side_chat.then(|| {
                    let t = t(cx);
                    [t.side_command, t.btw_command]
                }),
            };
            let catalog = composer_menu::Catalog {
                commands: &catalog.commands,
                skills: &catalog.skills,
            };
            composer_menu::commands(catalog, place, t(cx).model_command, &trigger.query)
                .into_iter()
                .take(MAX_ROWS)
                .map(Row::Command)
                .collect()
        }
        TriggerKind::Skill => {
            let catalog = menu.commands(cx);
            let t = t(cx);
            let catalog = composer_menu::Catalog {
                commands: &catalog.commands,
                skills: &catalog.skills,
            };
            composer_menu::skills(catalog, &trigger.query)
                .into_iter()
                .take(MAX_ROWS)
                .map(|skill| {
                    Row::Command(CommandItem {
                        action: CommandAction::Skill(skill.name.clone()),
                        label: composer_menu::skill_label(skill).to_owned(),
                        description: Some(
                            skill
                                .short_description
                                .clone()
                                .or_else(|| skill.description.clone())
                                .or_else(|| skill.scope.as_deref().map(t.skill_scope))
                                .unwrap_or_else(|| t.provider_skill.to_owned()),
                        ),
                    })
                })
                .collect()
        }
    }
}

/// The open menu gets Up and Down before message history or caret movement.
fn arrow<V: Host>(view: &mut V, down: bool, window: &mut Window, cx: &mut Context<V>) {
    let Some(trigger) = active_trigger(view, window, cx) else {
        view.arrow(down, window, cx);
        return;
    };
    cx.stop_propagation();
    let count = rows(view, &trigger, cx).len();
    if count == 0 {
        return;
    }
    let state = &mut view.menu_mut().state;
    let current = state.highlighted.min(count - 1);
    state.highlighted = if down {
        (current + 1) % count
    } else {
        (current + count - 1) % count
    };
    state.scroll.scroll_to_item(state.highlighted);
    cx.notify();
}

/// Takes the highlighted row with Enter or Tab while the menu lists one.
/// Enter sends the message otherwise.
fn take<V: Host>(view: &mut V, window: &mut Window, cx: &mut Context<V>) {
    let Some(trigger) = active_trigger(view, window, cx) else {
        return;
    };
    let mut rows = rows(view, &trigger, cx);
    if rows.is_empty() {
        return;
    }
    let index = view.menu().state.highlighted.min(rows.len() - 1);
    let row = rows.swap_remove(index);
    cx.stop_propagation();
    choose(view, trigger, row, window, cx);
}

/// Puts the menu away with Escape until another trigger.
fn dismiss<V: Host>(view: &mut V, window: &mut Window, cx: &mut Context<V>) {
    let Some(trigger) = active_trigger(view, window, cx) else {
        return;
    };
    view.menu_mut().state.dismissed = Some((trigger.kind, trigger.range.start));
    cx.stop_propagation();
    cx.notify();
}

/// What choosing `row` does: a file becomes a mention, shown as a chip and
/// sent as a link; a command leaves its text, or acts at once.
fn choose<V: Host>(
    view: &mut V,
    trigger: Trigger,
    row: Row,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let field = view.menu().field.clone();
    let text = field.read(cx).value().to_string();
    match row {
        Row::File(file) => {
            let link = composer_menu::file_link(&file.path);
            let token = InlineToken::new(file.path.clone(), link.clone())
                .with_label(composer_menu::file_label(&file.path));
            let range = trigger.range.clone();
            let spaced = text[range.end..].starts_with(' ');
            let end = range.start + link.len();
            field.update(cx, |field, cx| {
                if field
                    .replace_range_with_token(range, token, window, cx)
                    .is_err()
                {
                    return;
                }
                if spaced {
                    field.set_selected_range(end + 1..end + 1, cx);
                } else {
                    field.set_selected_range(end..end, cx);
                    field.insert(" ", window, cx);
                }
            });
        }
        Row::Command(item) => {
            let replacement = item.action.text().unwrap_or_default();
            let range = composer_menu::replacement_range(&text, &trigger, &replacement);
            field.update(cx, |field, cx| {
                field.set_selected_range(range, cx);
                field.replace(replacement, window, cx);
            });
            if item.action == CommandAction::Model {
                V::open_model_menu(window, cx);
            }
        }
    }
    view.menu_mut().state.shown = None;
    cx.notify();
}

/// The key handlers the menu puts before the composer's own, so Up, Down,
/// Enter, Tab and Escape work the menu while it is open, and the composer as
/// always while it is not.
pub fn keys<V: Host>(element: Div, cx: &mut Context<V>) -> Div {
    element
        .capture_action(cx.listener(|view, _: &MoveUp, window, cx| arrow(view, false, window, cx)))
        .capture_action(cx.listener(|view, _: &MoveDown, window, cx| arrow(view, true, window, cx)))
        .capture_action(cx.listener(|view, action: &Enter, window, cx| {
            if !action.shift && !action.secondary {
                take(view, window, cx)
            }
        }))
        .capture_action(cx.listener(|view, _: &IndentInline, window, cx| take(view, window, cx)))
        .capture_action(cx.listener(|view, _: &Escape, window, cx| dismiss(view, window, cx)))
}

/// The menu above the composer card, while a trigger is open: its rows with
/// the highlighted one lit, or why there are none.
pub fn render<V: Host>(view: &V, window: &Window, cx: &mut Context<V>) -> Option<AnyElement> {
    let trigger = active_trigger(view, window, cx)?;
    let rows = rows(view, &trigger, cx);
    let highlighted = (view.menu().state.highlighted).min(rows.len().saturating_sub(1));
    Some(list(view, &trigger, rows, highlighted, cx))
}

/// The menu for `trigger`: `rows` with the one at `highlighted` lit, or why
/// there are none.
fn list<V: Host>(
    view: &V,
    trigger: &Trigger,
    rows: Vec<Row>,
    highlighted: usize,
    cx: &mut Context<V>,
) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let empty = rows.is_empty().then(|| {
        let text: SharedString = match trigger.kind {
            TriggerKind::Command => t.no_matching_commands.into(),
            TriggerKind::Skill => t.no_matching_skills.into(),
            TriggerKind::Path => view.menu().files_empty_text(trigger, cx),
        };
        div()
            .px_2()
            .py_1p5()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(text)
    });
    let items = rows.into_iter().enumerate().map(|(index, row)| {
        let selected = index == highlighted;
        let line = h_flex()
            .id(("composer-menu-row", index))
            .min_h(px(28.))
            .gap_2()
            .px_2()
            .py_1()
            .rounded(cx.theme().radius)
            .text_sm()
            .cursor_pointer()
            .when(selected, |this| this.bg(cx.theme().accent))
            .when(!selected, |this| {
                this.hover(|this| this.bg(look::hover_fill(cx)))
            });
        let line = match &row {
            Row::File(file) => line
                .child(
                    Icon::new(Lucide::File)
                        .size_3p5()
                        .flex_none()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(div().flex_none().child(file.name.clone()))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(file.folder.clone()),
                ),
            Row::Command(item) => line
                .child(
                    Icon::new(match item.action {
                        CommandAction::Skill(_) => Lucide::Sparkles,
                        _ => Lucide::SquareSlash,
                    })
                    .size_3p5()
                    .flex_none()
                    .text_color(cx.theme().muted_foreground),
                )
                .child(div().flex_none().child(item.label.clone()))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(
                            item.description
                                .clone()
                                .unwrap_or_else(|| t.provider_command.to_owned()),
                        ),
                ),
        };
        let trigger = trigger.clone();
        let row = std::cell::Cell::new(Some(row));
        line.on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this: &mut V, _, window, cx| {
                if let Some(row) = row.take() {
                    choose(this, trigger.clone(), row, window, cx);
                }
            }))
    });
    let theme = cx.theme();
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_full()
        .mb_1()
        .child(
            v_flex()
                .id("composer-menu")
                .occlude()
                .max_h(px(300.))
                .overflow_y_scroll()
                .track_scroll(&view.menu().state.scroll)
                .p_1()
                .gap_0p5()
                .rounded(px(look::RADIUS_LG))
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .shadow_md()
                .children(items)
                .children(empty),
        )
        .into_any_element()
}
