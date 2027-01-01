//! The menu typing `@`, `/` or `$` opens over the composer: the project's
//! files to mention, the commands to run, or the skills to use, anchored to
//! the composer card as `docs/ui.md` places a popover.
//!
//! Ported in behavior from `ComposerCommandMenu` and `onSelectComposerItem`
//! in `upstream/apps/web/src/components/chat/ChatComposer.tsx`.
//!
//! The composer holds the [`Menu`], keeps it in step with the text ([`sync`]),
//! draws it over the card ([`render`]) and lets it have the keys first
//! ([`keys`]).

use std::time::Duration;

use gpui_kit::component::input::{Enter, Escape, IndentInline, MoveDown, MoveUp};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_composer::composer_menu::{
    self, Catalog, CommandAction, CommandItem, Place, Trigger, TriggerKind,
};
use tern_core::file_picker::{self, FileMatch};
use tern_protocol::project::{ProjectEntry, SearchEntriesResult};
use tern_ui::look::{self, Lucide};

use crate::catalog::CommandCatalog;
use crate::chips;
use crate::composer::{Ask, Composer};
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

/// The menu of a composer, open or not, which the composer holds.
#[derive(Default)]
pub(crate) struct Menu {
    /// The provider's commands and skills.
    catalog: CommandCatalog,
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
    /// Offers the provider's commands and skills in `catalog` from now on.
    pub fn offer(&mut self, catalog: CommandCatalog) {
        self.catalog = catalog;
    }

    /// Starts over, as for the text of another conversation.
    pub fn reset(&mut self) {
        self.state = State::default();
    }

    /// Forgets the files found and asked for, which are of another folder than
    /// the composer's now. An open menu asks again as it is drawn.
    pub fn forget_files(&mut self) {
        self.state.asked = None;
        self.state.waiting = None;
        self.state.answer = None;
        self.state._wait = None;
    }

    /// Takes the answer to a file search in the folder of the composer.
    /// Returns whether the menu asked for it last, so its rows changed.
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

    fn catalog(&self) -> Catalog<'_> {
        let CommandCatalog { commands, skills } = &self.catalog;
        Catalog { commands, skills }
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
fn active_trigger(composer: &Composer, window: &Window, cx: &App) -> Option<Trigger> {
    // A sent message that was recalled as it was opens none, also where it ends in a trigger, such
    // as `/review`, so that the arrows go on browsing.
    if !composer.is_somewhere() || composer.held.history.shows_sent() {
        return None;
    }
    let menu = &composer.menu;
    let field = composer.field().read(cx);
    if !field.focus_handle(cx).is_focused(window) || !field.selected_range().is_empty() {
        return None;
    }
    let trigger = composer_menu::detect(&field.value(), field.cursor())?;
    let dismissed = menu.state.dismissed == Some((trigger.kind, trigger.range.start));
    (!dismissed).then_some(trigger)
}

/// Keeps the menu in step with the trigger: forgets a put-away trigger once
/// it is gone, starts the highlight over for a new query, and asks the
/// server for the files a new `@` query names. The composer calls it as
/// it is drawn.
pub(crate) fn sync(composer: &mut Composer, window: &Window, cx: &mut Context<Composer>) {
    let trigger = {
        let field = composer.field().read(cx);
        composer_menu::detect(&field.value(), field.cursor())
    };
    if let Some((kind, start)) = composer.menu.state.dismissed
        && trigger
            .as_ref()
            .is_none_or(|trigger| (trigger.kind, trigger.range.start) != (kind, start))
    {
        composer.menu.state.dismissed = None;
    }
    let trigger = active_trigger(composer, window, cx);
    let state = &mut composer.menu.state;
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
    state._wait = Some(cx.spawn(async move |composer, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(delay))
            .await;
        // The composer outlives the wait, unless its window closed.
        let _ = composer.update(cx, |composer, cx| {
            let state = &mut composer.menu.state;
            state.waiting = None;
            state.asked = Some(query.clone());
            let Some(folder) = composer.shown.folder.clone() else {
                // A new thread without a project has no folder yet, so no files.
                state.answer = Some((query, Ok(Vec::new())));
                return cx.notify();
            };
            composer.ask(Ask::Search { folder, query }, cx);
        });
    }));
}

#[cfg(any(test, feature = "testing"))]
impl Composer {
    /// The files and the commands that the open menu lists, by their paths and names.
    pub fn menu_rows(&self, window: &Window, cx: &App) -> Vec<String> {
        let Some(trigger) = active_trigger(self, window, cx) else {
            return Vec::new();
        };
        let rows = rows(self, &trigger, cx).into_iter();
        rows.map(|row| match row {
            Row::File(file) => file.path,
            Row::Command(item) => item.label,
        })
        .collect()
    }
}

/// The rows the menu lists for `trigger`.
fn rows(composer: &Composer, trigger: &Trigger, cx: &App) -> Vec<Row> {
    let menu = &composer.menu;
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
            let text = composer.field().read(cx).value();
            let is_alone = composer.attachments().is_empty();
            let place = Place {
                message_start: text[..trigger.range.start].trim().is_empty(),
                whole_message: text[trigger.range.end..].trim().is_empty() && is_alone,
                skills: (composer.uses.settings)(cx).skills_in_commands,
                side_chat: composer.shown.side_chats.then(|| {
                    let t = t(cx);
                    [t.side_command, t.btw_command]
                }),
            };
            composer_menu::commands(menu.catalog(), place, t(cx).model_command, &trigger.query)
                .into_iter()
                .take(MAX_ROWS)
                .map(Row::Command)
                .collect()
        }
        TriggerKind::Skill => {
            let t = t(cx);
            composer_menu::skills(menu.catalog(), &trigger.query)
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
fn arrow(composer: &mut Composer, down: bool, window: &mut Window, cx: &mut Context<Composer>) {
    let Some(trigger) = active_trigger(composer, window, cx) else {
        composer.recall(down, window, cx);
        return;
    };
    cx.stop_propagation();
    let count = rows(composer, &trigger, cx).len();
    if count == 0 {
        return;
    }
    let state = &mut composer.menu.state;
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
fn take(composer: &mut Composer, window: &mut Window, cx: &mut Context<Composer>) {
    let Some(trigger) = active_trigger(composer, window, cx) else {
        return;
    };
    let mut rows = rows(composer, &trigger, cx);
    if rows.is_empty() {
        return;
    }
    let index = composer.menu.state.highlighted.min(rows.len() - 1);
    let row = rows.swap_remove(index);
    cx.stop_propagation();
    choose(composer, trigger, row, window, cx);
}

/// Puts the menu away with Escape until another trigger.
fn dismiss(composer: &mut Composer, window: &mut Window, cx: &mut Context<Composer>) {
    let Some(trigger) = active_trigger(composer, window, cx) else {
        return;
    };
    composer.menu.state.dismissed = Some((trigger.kind, trigger.range.start));
    cx.stop_propagation();
    cx.notify();
}

/// What choosing `row` does: a file becomes a mention, shown as a chip and
/// sent as a link; a command leaves its text, or acts at once.
fn choose(
    composer: &mut Composer,
    trigger: Trigger,
    row: Row,
    window: &mut Window,
    cx: &mut Context<Composer>,
) {
    let field = composer.field().clone();
    match row {
        Row::File(file) => {
            let token = chips::file_token(&file.path);
            field.update(cx, |field, cx| {
                chips::put(field, trigger.range, token, window, cx)
            });
        }
        Row::Command(item) => {
            let text = field.read(cx).value();
            let replacement = item.action.text().unwrap_or_default();
            let range = composer_menu::replacement_range(&text, &trigger, &replacement);
            field.update(cx, |field, cx| {
                field.set_selected_range(range, cx);
                field.replace(replacement, window, cx);
            });
            if item.action == CommandAction::Model {
                (composer.uses.open_models)(window, cx);
            }
        }
    }
    composer.menu.state.shown = None;
    cx.notify();
}

/// The key handlers the menu puts before the composer's own, so Up, Down,
/// Enter, Tab and Escape work the menu while it is open, and the composer as
/// always while it is not.
pub(crate) fn keys(element: Div, cx: &mut Context<Composer>) -> Div {
    element
        .capture_action(
            cx.listener(|composer, _: &MoveUp, window, cx| arrow(composer, false, window, cx)),
        )
        .capture_action(
            cx.listener(|composer, _: &MoveDown, window, cx| arrow(composer, true, window, cx)),
        )
        .capture_action(cx.listener(|composer, action: &Enter, window, cx| {
            if !action.shift && !action.secondary {
                take(composer, window, cx)
            }
        }))
        .capture_action(
            cx.listener(|composer, _: &IndentInline, window, cx| take(composer, window, cx)),
        )
        .capture_action(
            cx.listener(|composer, _: &Escape, window, cx| dismiss(composer, window, cx)),
        )
}

/// The menu above the composer card, while a trigger is open: its rows with
/// the highlighted one lit, or why there are none.
pub(crate) fn render(
    composer: &Composer,
    window: &Window,
    cx: &mut Context<Composer>,
) -> Option<AnyElement> {
    let trigger = active_trigger(composer, window, cx)?;
    let rows = rows(composer, &trigger, cx);
    let highlighted = (composer.menu.state.highlighted).min(rows.len().saturating_sub(1));
    Some(list(composer, &trigger, rows, highlighted, cx))
}

/// The menu for `trigger`: `rows` with the one at `highlighted` lit, or why
/// there are none.
fn list(
    composer: &Composer,
    trigger: &Trigger,
    rows: Vec<Row>,
    highlighted: usize,
    cx: &mut Context<Composer>,
) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let empty = rows.is_empty().then(|| {
        let text: SharedString = match trigger.kind {
            TriggerKind::Command => t.no_matching_commands.into(),
            TriggerKind::Skill => t.no_matching_skills.into(),
            TriggerKind::Path => composer.menu.files_empty_text(trigger, cx),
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
            .on_click(cx.listener(move |composer, _, window, cx| {
                if let Some(row) = row.take() {
                    choose(composer, trigger.clone(), row, window, cx);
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
                .track_scroll(&composer.menu.state.scroll)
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
