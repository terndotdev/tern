//! Finding text in the conversation (Cmd-F), as upstream's `chat.find`: the
//! bar over the conversation (`ThreadFindBar`), the matches it counts in the
//! thread's rows (`tern_conversation::find`), and which of them each row on
//! screen marks (`threadFindHighlights`), set by
//! [`find_marks`](crate::find_marks).
//!
//! The list draws only the rows on screen, so find searches the thread's
//! rows as data and marks a row's text when the row is drawn.
//! [`crate::conversation`] keeps the rows and gives them to
//! [`Find::read_rows`]; the thread view brings the selected match into view
//! and loads the older pages while a query is typed.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_conversation::Author;
use tern_conversation::find::{self, Finder, Hit, Occurrence, Place, Segment};
use tern_conversation::markdown::composed_link_labels;
use tern_conversation::message_context::{answer_text, display_text};
use tern_conversation::timeline::Entry;
use tern_conversation::work_log::Turn;
use tern_l10n::Locale;
use tern_protocol::ids::MessageId;
use tern_ui::look::{self, Lucide};

use crate::chip_text::{self, ChipText};
use crate::code_block::CodeFind;
use crate::find_marks::{self, Marks, RowMarks};
use crate::text::{t, text};

/// The bar's width, upstream's `--thread-details-panel-width`.
const BAR_WIDTH: Pixels = px(280.);

/// The view find is open in: it searches again as the query changes, moves
/// between the matches and closes find.
pub trait Host: Sized + 'static {
    /// Searches for the query as it is now typed.
    fn find_typed(&mut self, cx: &mut Context<Self>);

    /// Selects the match `delta` after the selected one and brings it into
    /// view.
    fn find_step(&mut self, delta: isize, cx: &mut Context<Self>);

    /// Closes find and takes its marks off the rows.
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>);
}

/// Find, open over the conversation.
pub struct Find {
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
pub struct FindPaint {
    query: SharedString,
    found: Rc<HashMap<SharedString, Rc<[Occurrence]>>>,
    hit: Option<(SharedString, usize)>,
    navigation: u64,
}

/// What a row that can match draws its text from.
pub enum Drawn<'a> {
    /// The words of a message of the user's, as typed.
    Typed,
    /// A message of the user's with its chips.
    Chips(&'a ChipText),
    /// The Markdown of an answer or a plan, whose code blocks are drawn on
    /// their own.
    Markdown(&'a SharedString),
}

impl Find {
    /// Find with nothing typed, whose field tells `cx`'s view what is typed
    /// and stepped to in it.
    pub fn new<V: Host>(window: &mut Window, cx: &mut Context<V>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(cx).find_in_thread)
                .validate(|text, _| text.chars().count() <= find::QUERY_MAX_LENGTH)
        });
        let events = cx.subscribe(&input, |view, _, event: &InputEvent, cx| match event {
            InputEvent::Change => view.find_typed(cx),
            InputEvent::PressEnter { shift, .. } => view.find_step(if *shift { -1 } else { 1 }, cx),
            _ => {}
        });
        Self {
            input,
            _input_events: events,
            finder: Finder::default(),
            rows: Vec::new(),
            found: Rc::default(),
            folds: HashMap::new(),
            navigation: 0,
            start: None,
        }
    }

    /// Puts the caret in the field with the query selected.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    /// Types `query`, to select its first match at the message `message`
    /// when it is given.
    pub fn set_query(
        &mut self,
        query: String,
        message: Option<MessageId>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.start = message;
        let query: String = query.chars().take(find::QUERY_MAX_LENGTH).collect();
        self.input.update(cx, |input, cx| {
            input.set_value(query, window, cx);
            input.select_all(window, cx);
        });
    }

    /// Shows the field's placeholder in `locale`.
    pub fn relocalize(&self, locale: Locale, window: &mut Window, cx: &mut App) {
        let placeholder = text(locale).find_in_thread;
        self.input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx)
        });
    }

    /// The message find was opened at, until its row has loaded.
    pub fn start(&self) -> Option<&MessageId> {
        self.start.as_ref()
    }

    /// Stops waiting for the message find was opened at.
    pub fn clear_start(&mut self) {
        self.start = None;
    }

    /// Whether a query is typed.
    pub fn has_query(&self, cx: &App) -> bool {
        !self.input.read(cx).value().trim().is_empty()
    }

    /// Searches the rows for the query and selects the first match from
    /// `start`.
    pub fn search(&mut self, start: Option<&Hit>, cx: &App) {
        let counts = self.count(cx);
        self.finder.search(counts, start);
        self.navigation += 1;
    }

    /// Counts the rows again after they changed, keeping the selected match.
    /// Returns whether another match is selected, as when its row lost it.
    pub fn refresh(&mut self, cx: &App) -> bool {
        let before = self.finder.hit().cloned();
        let counts = self.count(cx);
        self.finder.refresh(counts, None);
        let moved = self.finder.hit() != before.as_ref() && self.finder.hit().is_some();
        if moved {
            self.navigation += 1;
        }
        moved
    }

    /// Selects the match `delta` after the selected one. Returns whether
    /// there was one to move to.
    pub fn step(&mut self, delta: isize) -> bool {
        if self.start.is_some() || !self.finder.step(delta) {
            return false;
        }
        self.navigation += 1;
        true
    }

    /// Finds the query in each row, and says how many times each holds it.
    fn count(&mut self, cx: &App) -> Vec<(String, usize)> {
        let query = self.input.read(cx).value();
        let query = query.trim();
        let mut found = HashMap::new();
        let counts = self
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
        self.found = Rc::new(found);
        counts
    }

    /// The first row drawn at `top` or below it, to search from, as
    /// upstream's `readThreadFindPosition`. `drawn` is where each row the
    /// list draws is, by its id; a row folded in a turn is where its turn is.
    pub fn first_from(&self, top: usize, drawn: &HashMap<&SharedString, usize>) -> Option<Hit> {
        self.rows
            .iter()
            .find(|row| {
                let at = drawn.get(&row.id).copied().or_else(|| {
                    let turn = SharedString::from(format!("turn-{}", self.folds.get(&row.id)?));
                    drawn.get(&turn).copied()
                });
                at.is_some_and(|at| at >= top)
            })
            .map(|row| Hit {
                row: row.id.to_string(),
                occurrence: 0,
            })
    }

    /// The row of the selected match, with the finished turn it is folded
    /// in.
    pub fn hit_row(&self) -> Option<(SharedString, Option<&String>)> {
        let id = SharedString::from(self.finder.hit()?.row.clone());
        let turn = self.folds.get(&id);
        Some((id, turn))
    }

    /// What the rows on screen mark, while a query has matches.
    pub fn paint(&self, cx: &App) -> Option<Rc<FindPaint>> {
        let query = self.input.read(cx).value();
        let query = query.trim();
        if query.is_empty() || self.found.is_empty() {
            return None;
        }
        Some(Rc::new(FindPaint {
            query: SharedString::from(query.to_owned()),
            found: self.found.clone(),
            hit: self
                .finder
                .hit()
                .filter(|_| self.start.is_none())
                .map(|hit| (SharedString::from(hit.row.clone()), hit.occurrence)),
            navigation: self.navigation,
        }))
    }

    /// Reads the rows find searches from the conversation's entries, as
    /// they are drawn: a user's message as typed or with its chips, an
    /// answer and a plan as Markdown. Rows whose text did not change keep
    /// what was read. The view they are drawn in is `V`.
    pub fn read_rows<V: chip_text::Host>(&mut self, entries: &[Entry<'_>], locale: Locale) {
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
                        match chip_text::chip_text::<V>(
                            message.text,
                            message.context,
                            &message.attachments,
                            locale,
                        ) {
                            Some(chips) => find::markdown_segments(chips.source(), false),
                            None => {
                                let (shown, _) = V::show_mentions(&display_text(message.text));
                                find::plain_segments(&shown)
                            }
                        }
                    }
                    Entry::Message(message) => {
                        find::markdown_segments(&answer_text(message.text), true)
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
    pub fn set_folds<'a>(&mut self, turns: impl Iterator<Item = &'a Turn<'a>>) {
        self.folds = turns
            .flat_map(|turn| {
                turn.hidden
                    .iter()
                    .map(|item| (SharedString::from(item.0.clone()), turn.key.clone()))
            })
            .collect();
    }
}

/// The bar over the top right of the conversation, as upstream's
/// `ThreadFindBar`: the query, how many it found and which one is selected,
/// the previous and next buttons, and close. `loading` is whether rows are
/// still to come, so the count may grow, and `clear` a child that fills the
/// bar, which keeps what floats over the window off it.
pub fn bar<V: Host>(
    find: &Find,
    loading: bool,
    clear: impl IntoElement,
    cx: &mut Context<V>,
) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let has_query = find.has_query(cx);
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
    div()
        .id("find-bar")
        .key_context("FindBar")
        .absolute()
        .top_3()
        .right_3()
        .w(BAR_WIDTH)
        .capture_action(cx.listener(|view, _: &Escape, window, cx| view.close_find(window, cx)))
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
                        .on_click(cx.listener(|view, _, _, cx| view.find_step(-1, cx))),
                )
                .child(
                    button("find-next", Lucide::ChevronDown, t.find_next)
                        .on_click(cx.listener(|view, _, _, cx| view.find_step(1, cx))),
                )
                .child(
                    look::icon_button("find-close", Lucide::X, t.find_close)
                        .on_click(cx.listener(|view, _, window, cx| view.close_find(window, cx))),
                ),
        )
        .child(clear)
        .into_any_element()
}

impl FindPaint {
    /// What find marks in the row `id`, read from `drawn` as it is drawn. A
    /// Markdown row with a match in its text is drawn from a state of its
    /// own with the marks set; the selected match scrolls into view once its
    /// row stopped moving, which `positioning` says it has not.
    pub fn marks(
        &self,
        id: &SharedString,
        drawn: Drawn<'_>,
        positioning: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<RowMarks> {
        let occurrences = self.found.get(id)?;
        let active = self
            .hit
            .as_ref()
            .filter(|(hit, _)| hit == id)
            .map(|(_, occurrence)| *occurrence);
        let reveal = (!positioning).then_some(self.navigation);
        let (source, code_blocks) = match drawn {
            Drawn::Typed => {
                return Some(RowMarks {
                    plain: occurrences
                        .iter()
                        .enumerate()
                        .map(|(index, found)| (found.range.clone(), Some(index) == active))
                        .collect(),
                    ..RowMarks::default()
                });
            }
            Drawn::Chips(chips) => (chips.source(), false),
            Drawn::Markdown(markdown) => (markdown, true),
        };
        let in_text: Vec<(usize, &Occurrence)> = occurrences
            .iter()
            .enumerate()
            .filter(|(_, found)| found.place == Place::Text)
            .collect();
        let text = (!in_text.is_empty()).then(|| {
            let local = active.and_then(|active| in_text.iter().position(|(at, _)| *at == active));
            find_marks::marked_state(
                SharedString::from(format!("find-{id}")),
                source,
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
