//! Finding text in the conversation (Cmd-F), as upstream's `chat.find`: the
//! bar over the conversation (`ThreadFindBar`), the matches it counts in the
//! thread's rows (`tern_conversation::find`), and the marks it leaves in the
//! rows on screen (`threadFindHighlights`), with the selected match brought
//! into view (`useThreadFindNavigation`).
//!
//! The list draws only the rows on screen, so find searches the thread's
//! rows as data and marks a row's text when the row is drawn. Upstream's
//! server counts the whole thread; tern counts the rows it holds and loads
//! the older pages while a query is typed, so the count grows to the whole
//! thread.

use std::ops::Range;

use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::text::TextViewState;
use tern_conversation::find::{self, Finder, Hit, Occurrence, Place, Segment};
use tern_conversation::markdown::composed_link_labels;
use tern_conversation::timeline::Entry;
use tern_conversation_view::code_block::CodeFind;
use tern_conversation_view::find_marks::{self, Marks};
use tern_notifications_view::toast;
use tern_protocol::ids::MessageId;
use tern_protocol::thread::TurnItemContent;

use super::*;

/// How far below the top of the conversation the selected match's row
/// lands, upstream's `FIND_MATCH_VIEW_MARGIN`, which keeps it clear of the bar.
const VIEW_MARGIN: Pixels = px(96.);
/// The bar's width, upstream's `--thread-details-panel-width`.
const BAR_WIDTH: Pixels = px(280.);

/// Find, open over the conversation.
pub(super) struct Find {
    input: Entity<InputState>,
    _input_events: Subscription,
    finder: Finder,
    /// The rows that can match, in order, each with the text it is searched
    /// by and the text that was read from, so it is read again only when
    /// that changes.
    rows: Vec<Searched>,
    /// The occurrences of the query in each row that has one.
    found: Rc<HashMap<SharedString, Rc<[Occurrence]>>>,
    /// The finished turn each row folded in a turn is in, by the row.
    folds: HashMap<SharedString, String>,
    /// Bumped by each search and step, so the view brings the selected match
    /// into view once for each.
    navigation: u64,
    /// The message a match of the sidebar's search opened find at, until its
    /// row has loaded.
    start: Option<MessageId>,
}

struct Searched {
    id: SharedString,
    from: String,
    segments: Rc<[Segment]>,
}

/// What the rows on screen need of find to mark their matches.
pub(super) struct FindPaint {
    query: SharedString,
    found: Rc<HashMap<SharedString, Rc<[Occurrence]>>>,
    hit: Option<(SharedString, usize)>,
    navigation: u64,
}

/// What find marks in one row.
#[derive(Default)]
pub(super) struct RowMarks {
    /// The state its Markdown is drawn from, with the marks set on it.
    pub text: Option<Entity<TextViewState>>,
    /// For text drawn as it is, the ranges to mark and whether each is the
    /// selected match.
    pub plain: Vec<(Range<usize>, bool)>,
    /// What its code blocks mark.
    pub code: Option<CodeFind>,
}

impl ThreadView {
    /// Opens find over the conversation, or brings the open one forward and
    /// searches again from the rows on screen, as upstream's `openThreadFind`.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_none() {
            return;
        }
        match &self.find {
            Some(_) => {
                let start = self.find_viewport_start(cx);
                self.find_search(start, cx);
            }
            None => {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(t(cx).find_in_thread)
                        .validate(|text, _| text.chars().count() <= find::QUERY_MAX_LENGTH)
                });
                let events = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => {
                        if let Some(find) = &mut this.find {
                            find.start = None;
                        }
                        this.find_query_changed(cx);
                    }
                    InputEvent::PressEnter { shift, .. } => {
                        this.find_step(if *shift { -1 } else { 1 }, cx)
                    }
                    _ => {}
                });
                self.find = Some(Find {
                    input,
                    _input_events: events,
                    finder: Finder::default(),
                    rows: Vec::new(),
                    found: Rc::default(),
                    folds: HashMap::new(),
                    navigation: 0,
                    start: None,
                });
                // The rows are read for find as they are built.
                self.set_rows(cx);
            }
        }
        if let Some(find) = &self.find {
            find.input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
        cx.notify();
    }

    /// Opens find on `query`, at the message `message` when it is given, as
    /// a match of the sidebar's search opens it, upstream's
    /// `openThreadFindOnQuery`.
    pub fn open_find_at(
        &mut self,
        query: String,
        message: Option<MessageId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_find(window, cx);
        let Some(find) = &mut self.find else {
            return;
        };
        find.start = message;
        let query: String = query.chars().take(find::QUERY_MAX_LENGTH).collect();
        find.input.update(cx, |input, cx| {
            input.set_value(query, window, cx);
            input.select_all(window, cx);
        });
        self.find_query_changed(cx);
    }

    /// Closes find and takes its marks off the rows.
    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            self.composer
                .update(cx, |composer, cx| composer.focus(window, cx));
            cx.notify();
        }
    }

    /// Closes find without moving the focus, as when another thread opens.
    pub(super) fn drop_find(&mut self) {
        self.find = None;
    }

    pub(super) fn find_open(&self) -> bool {
        self.find.is_some()
    }

    pub(super) fn relocalize_find(
        &mut self,
        locale: Locale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(find) = &self.find {
            let placeholder = tern_conversation_view::text::text(locale).find_in_thread;
            find.input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
    }

    fn find_query_changed(&mut self, cx: &mut Context<Self>) {
        let waiting_for_start = self.thread.projection.is_none()
            || (self.thread.has_older() && self.thread.older_error().is_none());
        let (start, resolved) = match self.find.as_ref().and_then(|find| find.start.clone()) {
            Some(message) => match self.row_of_message(&message) {
                Some(row) => (
                    Some(Hit {
                        row: row.to_string(),
                        occurrence: 0,
                    }),
                    true,
                ),
                // Not loaded yet: wait for the snapshot and older pages, then
                // select once it arrives.
                None if waiting_for_start => (None, false),
                None => (self.find_viewport_start(cx), true),
            },
            None => (self.find_viewport_start(cx), false),
        };
        if let Some(find) = &mut self.find
            && resolved
        {
            find.start = None;
        }
        self.find_search(start, cx);
        self.find_load_older(cx);
    }

    /// Searches the rows for the query and selects the first match from
    /// `start`, then brings it into view.
    fn find_search(&mut self, start: Option<Hit>, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        let query = find.input.read(cx).value();
        let query = query.trim();
        let mut found = HashMap::new();
        let counts: Vec<(String, usize)> = find
            .rows
            .iter()
            .map(|row| {
                let occurrences = if query.is_empty() {
                    Vec::new()
                } else {
                    find::find_in(&row.segments, query)
                };
                let count = occurrences.len();
                if count > 0 {
                    found.insert(row.id.clone(), Rc::from(occurrences));
                }
                (row.id.to_string(), count)
            })
            .collect();
        find.found = Rc::new(found);
        find.finder.search(counts, start.as_ref());
        find.navigation += 1;
        // While the message it was opened at loads, nothing is selected.
        if find.start.is_none() {
            self.show_find_hit(cx);
        }
        cx.notify();
    }

    fn find_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        if find.start.is_some() || !find.finder.step(delta) {
            return;
        }
        find.navigation += 1;
        self.show_find_hit(cx);
        cx.notify();
    }

    /// The first row at or below the top of the conversation on screen, to
    /// search from, as upstream's `readThreadFindPosition`.
    fn find_viewport_start(&self, cx: &App) -> Option<Hit> {
        let find = self.find.as_ref()?;
        let top = self.scroller.read(cx).logical_scroll_top().item_ix;
        let index: HashMap<&SharedString, usize> = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| (row.id(), index))
            .collect();
        find.rows
            .iter()
            .find(|row| {
                let drawn = index.get(&row.id).copied().or_else(|| {
                    let turn = SharedString::from(format!("turn-{}", find.folds.get(&row.id)?));
                    index.get(&turn).copied()
                });
                drawn.is_some_and(|drawn| drawn >= top)
            })
            .map(|row| Hit {
                row: row.id.to_string(),
                occurrence: 0,
            })
    }

    /// The row of the message `message`, if it is loaded.
    fn row_of_message(&self, message: &MessageId) -> Option<SharedString> {
        let projection = self.thread.projection.as_ref()?;
        projection
            .visible_turn_items
            .iter()
            .find(|row| match &row.item.content {
                TurnItemContent::UserMessage { message_id, .. }
                | TurnItemContent::AssistantMessage { message_id, .. } => message_id == message,
                _ => false,
            })
            .map(|row| SharedString::from(row.item.id.0.clone()))
    }

    /// Counts the rows again after they changed, keeping the selected match,
    /// and selects the message find was opened at once it has loaded.
    pub(super) fn find_refresh(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        if find.start.is_some() {
            self.find_query_changed(cx);
            return;
        }
        let before = find.finder.hit().cloned();
        let query = find.input.read(cx).value();
        let query = query.trim();
        let mut found = HashMap::new();
        let counts: Vec<(String, usize)> = find
            .rows
            .iter()
            .map(|row| {
                let occurrences = if query.is_empty() {
                    Vec::new()
                } else {
                    find::find_in(&row.segments, query)
                };
                let count = occurrences.len();
                if count > 0 {
                    found.insert(row.id.clone(), Rc::from(occurrences));
                }
                (row.id.to_string(), count)
            })
            .collect();
        find.found = Rc::new(found);
        find.finder.refresh(counts, None);
        // The selected match moves only when its row lost it.
        if find.finder.hit() != before.as_ref() && find.finder.hit().is_some() {
            find.navigation += 1;
            self.show_find_hit(cx);
        }
        self.find_load_older(cx);
    }

    /// Asks for the page before the loaded rows while a query is typed, so
    /// find counts the whole thread.
    fn find_load_older(&mut self, cx: &mut Context<Self>) {
        let searching = self
            .find
            .as_ref()
            .is_some_and(|find| !find.input.read(cx).value().trim().is_empty());
        if searching && self.thread.older_error().is_none() {
            self.load_older(cx);
        }
    }

    /// Brings the selected match's row into view: a turn folded over it
    /// opens, as does a folded or long message of the user's, and the list
    /// scrolls the row below the bar unless it is already in view.
    fn show_find_hit(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &self.find else {
            return;
        };
        let Some(hit) = find.finder.hit() else {
            return;
        };
        let id = SharedString::from(hit.row.clone());
        if let Some(turn) = find.folds.get(&id).cloned()
            && self.open_turns.insert(turn)
        {
            self.set_rows(cx);
        }
        let Some(index) = self.rows.iter().position(|row| row.id() == &id) else {
            return;
        };
        if matches!(
            &self.rows[index],
            Row::Message {
                author: Author::User,
                ..
            }
        ) {
            let expanded = Rc::make_mut(&mut self.expanded);
            let opened = expanded.insert(id.clone())
                | expanded.insert(SharedString::from(format!("full-{id}")));
            if opened {
                self.scroller.update(cx, |scroller, cx| {
                    scroller.remeasure_items(index..index + 1, cx)
                });
            }
        }
        self.scroller.update(cx, |scroller, cx| {
            let in_view = scroller.item_bounds(index).is_some_and(|bounds| {
                let viewport = scroller.viewport();
                // Its top in view below the bar, or above the top while
                // the row runs into view, where the text view scrolls to
                // the line.
                bounds.bottom() > viewport.top()
                    && bounds.top() < viewport.bottom() - VIEW_MARGIN
                    && (bounds.top() < viewport.top()
                        || bounds.top() >= viewport.top() + VIEW_MARGIN)
            });
            if !in_view {
                scroller.scroll_to_item_below(index, VIEW_MARGIN, cx);
            }
        });
    }

    /// What the rows on screen mark, while find has a query.
    pub(super) fn find_paint(&self, cx: &App) -> Option<Rc<FindPaint>> {
        let find = self.find.as_ref()?;
        let query = find.input.read(cx).value();
        let query = query.trim();
        if query.is_empty() || find.found.is_empty() {
            return None;
        }
        Some(Rc::new(FindPaint {
            query: SharedString::from(query.to_owned()),
            found: find.found.clone(),
            hit: find
                .finder
                .hit()
                .filter(|_| find.start.is_none())
                .map(|hit| (SharedString::from(hit.row.clone()), hit.occurrence)),
            navigation: find.navigation,
        }))
    }

    /// The bar over the top right of the conversation, as upstream's
    /// `ThreadFindBar`: the query, how many it found and which one is
    /// selected, the previous and next buttons, and close.
    pub(super) fn render_find_bar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let t = t(cx);
        let theme = cx.theme();
        let has_query = !find.input.read(cx).value().trim().is_empty();
        let loading = (self.thread.projection.is_none() && self.closed.is_none())
            || (self.thread.has_older() && self.thread.older_error().is_none());
        let counting = has_query && (find.start.is_some() || loading);
        let total = find.finder.total();
        let label: SharedString = if !has_query {
            SharedString::default()
        } else if counting && total == 0 {
            t.find_searching.into()
        } else if counting {
            // The count is still growing, as upstream's "1/…".
            find.finder
                .label()
                .split('/')
                .next()
                .map(|index| format!("{index}/…"))
                .unwrap_or_default()
                .into()
        } else {
            find.finder.label().into()
        };
        let none = has_query && !counting && total == 0;
        let can_step = total > 0 && find.start.is_none();
        let button = |id: &'static str, icon: Lucide, tooltip: &'static str| {
            look::icon_button(id, icon, tooltip).disabled(!can_step)
        };
        Some(
            div()
                .id("find-bar")
                .key_context("FindBar")
                .absolute()
                .top_3()
                .right_3()
                .w(BAR_WIDTH)
                .capture_action(
                    cx.listener(|this, _: &Escape, window, cx| this.close_find(window, cx)),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    h_flex()
                        .h(px(36.))
                        .pl_3()
                        .pr_1()
                        .gap_1()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .shadow_lg()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .child(Input::new(&find.input).appearance(false).small()),
                        )
                        .child(
                            div()
                                .min_w(px(40.))
                                .text_center()
                                .text_xs()
                                .text_color(if none {
                                    theme.danger
                                } else {
                                    theme.muted_foreground
                                })
                                .child(label),
                        )
                        .child(
                            button("find-previous", Lucide::ChevronUp, t.find_previous)
                                .on_click(cx.listener(|this, _, _, cx| this.find_step(-1, cx))),
                        )
                        .child(
                            button("find-next", Lucide::ChevronDown, t.find_next)
                                .on_click(cx.listener(|this, _, _, cx| this.find_step(1, cx))),
                        )
                        .child(
                            look::icon_button("find-close", Lucide::X, t.find_close).on_click(
                                cx.listener(|this, _, window, cx| this.close_find(window, cx)),
                            ),
                        ),
                )
                .child(toast::keep_clear("find-bar-clear", window, cx))
                .into_any_element(),
        )
    }
}

impl Find {
    /// Reads the rows find searches from the conversation's entries, as
    /// they are drawn: a user's message as typed or with its chips, an
    /// answer and a plan as Markdown. Rows whose text did not change keep
    /// what was read.
    pub(super) fn read_rows(&mut self, entries: &[Entry<'_>], locale: Locale) {
        let mut kept: HashMap<SharedString, Searched> = std::mem::take(&mut self.rows)
            .into_iter()
            .map(|row| (row.id.clone(), row))
            .collect();
        self.rows = entries
            .iter()
            .filter_map(|entry| {
                let (id, from) = find::entry_source(entry)?;
                let id = SharedString::from(id.0.clone());
                if let Some(row) = kept.remove(&id).filter(|row| row.from == from) {
                    return Some(row);
                }
                let segments = match entry {
                    Entry::Message(message) if message.author == Author::User => {
                        match chips::chip_text(
                            message.text,
                            message.context,
                            &message.attachments,
                            locale,
                        ) {
                            Some(chips) => find::markdown_segments(chips.source(), false),
                            None => {
                                let shown = relocate::display_text(message.text);
                                let (shown, _) =
                                    tern_composer::composer_menu::show_mentions(&shown);
                                find::plain_segments(&shown)
                            }
                        }
                    }
                    Entry::Message(message) => {
                        find::markdown_segments(&rows::answer_text(message.text), true)
                    }
                    Entry::Plan { markdown, .. } => {
                        find::markdown_segments(&composed_link_labels(markdown), true)
                    }
                    Entry::Page { .. } | Entry::Work(_) => return None,
                };
                Some(Searched {
                    id,
                    from: from.to_owned(),
                    segments: segments.into(),
                })
            })
            .collect();
    }

    /// Notes the rows each of `turns`, the finished turns, folds.
    pub(super) fn set_folds<'a>(
        &mut self,
        turns: impl Iterator<Item = &'a tern_conversation::work_log::Turn<'a>>,
    ) {
        self.folds = turns
            .flat_map(|turn| {
                turn.hidden
                    .iter()
                    .map(|item| (SharedString::from(item.0.clone()), turn.key.clone()))
            })
            .collect();
    }
}

impl FindPaint {
    /// What find marks in `row`, read as it is drawn. A Markdown row with a
    /// match in its text is drawn from a state of its own with the marks
    /// set; the selected match scrolls into view once its row stopped
    /// moving.
    pub(super) fn marks(
        &self,
        row: &Row,
        positioning: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<RowMarks> {
        let occurrences = self.found.get(row.id())?;
        let active = self
            .hit
            .as_ref()
            .filter(|(id, _)| id == row.id())
            .map(|(_, occurrence)| *occurrence);
        let reveal = (!positioning).then_some(self.navigation);
        let (source, code_blocks) = match row {
            Row::Message {
                author: Author::User,
                chips: None,
                ..
            } => {
                return Some(RowMarks {
                    plain: occurrences
                        .iter()
                        .enumerate()
                        .map(|(index, found)| (found.range.clone(), Some(index) == active))
                        .collect(),
                    ..RowMarks::default()
                });
            }
            Row::Message {
                author: Author::User,
                chips: Some(chips),
                ..
            } => (chips.source().clone(), false),
            Row::Message { text, .. } => (text.clone(), true),
            Row::Plan { markdown, .. } => (markdown.clone(), true),
            _ => return None,
        };
        let in_text: Vec<(usize, &Occurrence)> = occurrences
            .iter()
            .enumerate()
            .filter(|(_, found)| found.place == Place::Text)
            .collect();
        let text = (!in_text.is_empty()).then(|| {
            let local = active.and_then(|active| in_text.iter().position(|(at, _)| *at == active));
            find_marks::marked_state(
                SharedString::from(format!("find-{}", row.id())),
                &source,
                Marks {
                    query: &self.query,
                    active: local,
                    reveal: reveal.filter(|_| local.is_some()),
                },
                |rendered| {
                    in_text
                        .iter()
                        .map(|(_, found)| rendered.range_for_source(found.range.clone()))
                        .collect()
                },
                window,
                cx,
            )
        });
        let code = code_blocks.then(|| {
            let mut blocks: Vec<usize> = Vec::new();
            for found in occurrences.iter() {
                if let Place::Code(start) = found.place
                    && !blocks.contains(&start)
                {
                    blocks.push(start);
                }
            }
            let active = active.and_then(|active| match occurrences[active].place {
                Place::Code(start) => Some((
                    start,
                    occurrences[..active]
                        .iter()
                        .filter(|found| found.place == Place::Code(start))
                        .count(),
                )),
                Place::Text => None,
            });
            CodeFind {
                query: self.query.clone(),
                blocks: blocks.into(),
                active,
                reveal,
            }
        });
        Some(RowMarks {
            text,
            plain: Vec::new(),
            code: code.filter(|code| !code.blocks.is_empty()),
        })
    }
}
