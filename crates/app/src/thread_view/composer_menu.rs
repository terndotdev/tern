//! The menu typing `@`, `/` or `$` opens over the composer: the project's
//! files to mention, the commands to run, or the skills to use.
//!
//! Ported in behavior from `ComposerCommandMenu` and `onSelectComposerItem`
//! in `upstream/apps/web/src/components/chat/ChatComposer.tsx`. The menu is
//! anchored to the composer card, as `docs/ui.md` places a popover.

use std::time::Duration;

use gpui_kit::component::input::{Enter, Escape, IndentInline, InlineToken, MoveDown, MoveUp};
use tern_composer::composer_menu::{self, CommandAction, CommandItem, Place, Trigger, TriggerKind};
use tern_composer_view::catalog::CatalogSource;
use tern_composer_view::text::t;
use tern_core::file_picker::{self, FileMatch};
use tern_protocol::project::{ProjectEntry, SearchEntriesResult};

use super::*;
use crate::ToggleModelPicker;

/// The most rows the menu lists.
const MAX_ROWS: usize = 50;

/// What the menu holds between frames.
#[derive(Default)]
pub(super) struct MenuState {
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

/// A row of the open menu.
enum MenuRow {
    File(FileMatch),
    Command(CommandItem),
}

impl ThreadView {
    pub fn set_command_catalog(&mut self, source: CatalogSource) {
        self.command_catalog = Some(source);
    }

    /// The trigger before the caret, while the composer has focus and the
    /// user did not put it away. A recalled message that ends in one, such
    /// as `/review`, opens no menu until it is edited, so the arrows keep
    /// browsing history.
    fn active_trigger(&self, window: &Window, cx: &App) -> Option<Trigger> {
        if (self.open.is_none() && self.draft.is_none()) || self.browsing_history() {
            return None;
        }
        let composer = self.composer.read(cx);
        if !composer.focus_handle(cx).is_focused(window) || !composer.selected_range().is_empty() {
            return None;
        }
        let trigger = composer_menu::detect(&composer.value(), composer.cursor())?;
        let dismissed = self.mention_menu.dismissed == Some((trigger.kind, trigger.range.start));
        (!dismissed).then_some(trigger)
    }

    /// Keeps the menu in step with the trigger: forgets a put-away trigger
    /// once it is gone, starts the highlight over for a new query, and asks
    /// the server for the files a new `@` query names.
    pub(super) fn sync_menu(&mut self, window: &Window, cx: &mut Context<Self>) {
        let trigger = {
            let composer = self.composer.read(cx);
            composer_menu::detect(&composer.value(), composer.cursor())
        };
        if let Some((kind, start)) = self.mention_menu.dismissed
            && trigger
                .as_ref()
                .is_none_or(|trigger| (trigger.kind, trigger.range.start) != (kind, start))
        {
            self.mention_menu.dismissed = None;
        }
        let Some(trigger) = self.active_trigger(window, cx) else {
            self.mention_menu.shown = None;
            return;
        };
        let key = (trigger.kind, trigger.query.clone());
        if self.mention_menu.shown.as_ref() != Some(&key) {
            self.mention_menu.shown = Some(key);
            self.mention_menu.highlighted = 0;
            self.mention_menu.scroll.scroll_to_item(0);
        }
        if trigger.kind != TriggerKind::Path {
            return;
        }
        let query = file_picker::server_query(&trigger.query);
        if self.mention_menu.asked.as_ref() == Some(&query)
            || self.mention_menu.waiting.as_ref() == Some(&query)
        {
            return;
        }
        // The first files come at once; the rest wait for typing to pause.
        let delay = if self.mention_menu.asked.is_none() {
            0
        } else {
            file_picker::DEBOUNCE_MS
        };
        self.mention_menu.waiting = Some(query.clone());
        self.mention_menu._wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.mention_menu.waiting = None;
                this.mention_menu.asked = Some(query.clone());
                cx.emit(ThreadViewEvent::SearchFiles(query));
            });
        }));
    }

    /// Takes the server's answer to a file search the menu asked for.
    pub fn receive_files(
        &mut self,
        query: String,
        result: Result<SearchEntriesResult, String>,
        cx: &mut Context<Self>,
    ) {
        if self.mention_menu.asked.as_ref() == Some(&query) {
            self.mention_menu.answer = Some((query, result.map(|result| result.entries)));
            cx.notify();
        }
    }

    /// Forgets the files found, which belong to the folder on screen.
    pub(super) fn reset_menu(&mut self) {
        self.mention_menu = MenuState::default();
    }

    /// Whether the `/` menu offers `/side` and `/btw`: in the main view, on
    /// a thread that can start a side chat.
    fn offers_side_chat(&self) -> bool {
        !self.side_pane
            && self.shell_thread.as_ref().is_some_and(|shell| {
                Some(&shell.id) == self.open.as_ref()
                    && tern_conversation::side_chat::blocked(Some(shell), self.side_chat_support)
                        .is_none()
            })
    }

    /// The rows the menu lists for `trigger`.
    fn menu_rows(&self, trigger: &Trigger, cx: &mut App) -> Vec<MenuRow> {
        match trigger.kind {
            TriggerKind::Path => {
                let Some((query, Ok(entries))) = &self.mention_menu.answer else {
                    return Vec::new();
                };
                let fresh = *query == file_picker::server_query(&trigger.query);
                file_picker::matches(entries, &trigger.query, fresh)
                    .into_iter()
                    .take(MAX_ROWS)
                    .map(MenuRow::File)
                    .collect()
            }
            TriggerKind::Command => {
                let catalog = self
                    .command_catalog
                    .as_ref()
                    .map(|source| source(cx))
                    .unwrap_or_default();
                let text = self.composer.read(cx).value();
                let place = Place {
                    message_start: text[..trigger.range.start].trim().is_empty(),
                    whole_message: text[trigger.range.end..].trim().is_empty()
                        && self.attachments.is_empty(),
                    skills: prefs::get(cx).skills_in_slash_menu,
                    side_chat: self.offers_side_chat().then(|| {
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
                    .map(MenuRow::Command)
                    .collect()
            }
            TriggerKind::Skill => {
                let catalog = self
                    .command_catalog
                    .as_ref()
                    .map(|source| source(cx))
                    .unwrap_or_default();
                let t = t(cx);
                let catalog_ref = composer_menu::Catalog {
                    commands: &catalog.commands,
                    skills: &catalog.skills,
                };
                composer_menu::skills(catalog_ref, &trigger.query)
                    .into_iter()
                    .take(MAX_ROWS)
                    .map(|skill| {
                        MenuRow::Command(CommandItem {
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
    fn composer_arrow(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(trigger) = self.active_trigger(window, cx) else {
            self.recall_message(down, window, cx);
            return;
        };
        cx.stop_propagation();
        let count = self.menu_rows(&trigger, cx).len();
        if count == 0 {
            return;
        }
        let current = self.mention_menu.highlighted.min(count - 1);
        self.mention_menu.highlighted = if down {
            (current + 1) % count
        } else {
            (current + count - 1) % count
        };
        self.mention_menu
            .scroll
            .scroll_to_item(self.mention_menu.highlighted);
        cx.notify();
    }

    /// Takes the highlighted row with Enter or Tab while the menu lists one.
    /// Enter sends the message otherwise.
    pub(super) fn menu_take(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(trigger) = self.active_trigger(window, cx) else {
            return;
        };
        let mut rows = self.menu_rows(&trigger, cx);
        if rows.is_empty() {
            return;
        }
        let index = self.mention_menu.highlighted.min(rows.len() - 1);
        let row = rows.swap_remove(index);
        cx.stop_propagation();
        self.choose(trigger, row, window, cx);
    }

    /// Puts the menu away with Escape until another trigger.
    pub(super) fn menu_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(trigger) = self.active_trigger(window, cx) else {
            return;
        };
        self.mention_menu.dismissed = Some((trigger.kind, trigger.range.start));
        cx.stop_propagation();
        cx.notify();
    }

    /// What choosing `row` does: a file becomes a mention, shown as a chip
    /// and sent as a link; a command leaves its text, or acts at once.
    fn choose(
        &mut self,
        trigger: Trigger,
        row: MenuRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.composer.read(cx).value().to_string();
        match row {
            MenuRow::File(file) => {
                let link = composer_menu::file_link(&file.path);
                let token = InlineToken::new(file.path.clone(), link.clone())
                    .with_label(composer_menu::file_label(&file.path));
                let range = trigger.range.clone();
                let spaced = text[range.end..].starts_with(' ');
                let end = range.start + link.len();
                self.composer.update(cx, |composer, cx| {
                    if composer
                        .replace_range_with_token(range, token, window, cx)
                        .is_err()
                    {
                        return;
                    }
                    if spaced {
                        composer.set_selected_range(end + 1..end + 1, cx);
                    } else {
                        composer.set_selected_range(end..end, cx);
                        composer.insert(" ", window, cx);
                    }
                });
            }
            MenuRow::Command(item) => {
                let replacement = item.action.text().unwrap_or_default();
                let range = composer_menu::replacement_range(&text, &trigger, &replacement);
                self.composer.update(cx, |composer, cx| {
                    composer.set_selected_range(range, cx);
                    composer.replace(replacement, window, cx);
                });
                if item.action == CommandAction::Model {
                    window.dispatch_action(Box::new(ToggleModelPicker), cx);
                }
            }
        }
        self.mention_menu.shown = None;
        cx.notify();
    }

    /// The menu above the composer card, while a trigger is open.
    pub(super) fn render_mention_menu(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let trigger = self.active_trigger(window, cx)?;
        let rows = self.menu_rows(&trigger, cx);
        let t = t(cx);
        let highlighted = self
            .mention_menu
            .highlighted
            .min(rows.len().saturating_sub(1));
        let theme = cx.theme();
        let empty = rows.is_empty().then(|| {
            let text: SharedString = match trigger.kind {
                TriggerKind::Command => t.no_matching_commands.into(),
                TriggerKind::Skill => t.no_matching_skills.into(),
                TriggerKind::Path => self.files_empty_text(&trigger, cx),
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
                MenuRow::File(file) => line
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
                MenuRow::Command(item) => line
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
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(row) = row.take() {
                        this.choose(trigger.clone(), row, window, cx);
                    }
                }))
        });
        let theme = cx.theme();
        Some(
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
                        .track_scroll(&self.mention_menu.scroll)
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
                .into_any_element(),
        )
    }

    /// Why the file list is empty.
    fn files_empty_text(&self, trigger: &Trigger, cx: &App) -> SharedString {
        let t = t(cx);
        let query = file_picker::server_query(&trigger.query);
        let answered = self.mention_menu.answer.as_ref().map(|(asked, _)| asked) == Some(&query);
        match &self.mention_menu.answer {
            Some((_, Err(error))) if answered => error.clone().into(),
            _ if !answered => t.searching_files.into(),
            _ if query.is_empty() => t.no_files.into(),
            _ => t.no_matching_files.into(),
        }
    }

    /// The key handlers the menu puts before the composer's own, so Up,
    /// Down, Enter, Tab and Escape work the menu while it is open, and the
    /// composer as always while it is not.
    pub(super) fn menu_keys(&self, element: Div, cx: &mut Context<Self>) -> Div {
        element
            .capture_action(
                cx.listener(|this, _: &MoveUp, window, cx| this.composer_arrow(false, window, cx)),
            )
            .capture_action(
                cx.listener(|this, _: &MoveDown, window, cx| this.composer_arrow(true, window, cx)),
            )
            .capture_action(cx.listener(|this, action: &Enter, window, cx| {
                if !action.shift && !action.secondary {
                    this.menu_take(window, cx)
                }
            }))
            .capture_action(
                cx.listener(|this, _: &IndentInline, window, cx| this.menu_take(window, cx)),
            )
            .capture_action(
                cx.listener(|this, _: &Escape, window, cx| this.menu_dismiss(window, cx)),
            )
    }
}
