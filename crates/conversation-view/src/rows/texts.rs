//! The parsed texts of the answers and plans in the rows.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::text::TextViewState;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_conversation::Author;

use super::{Kept, Row, RowContext};
use crate::answers;
use crate::find_marks::RowMarks;

/// A text view parses a new text longer than this off the main thread, and a
/// shorter one as it gets it: the kit's `MAX_SYNC_FULL_REPLACE_BYTES`.
const LONG: usize = 4 * 1024;

/// How many empty parsed texts are kept ready, about as many long ones as show
/// at once.
const READY: usize = 4;

/// The parsed text of each answer and plan in the rows, by row, with the
/// text it was given. A text view parses a long text off the main thread
/// and draws nothing until it is done, and one made as its row is drawn is
/// dropped once the row leaves the list. A long answer that came back into
/// view measured a few pixels tall and grew a frame later, so the rows below
/// it jumped. Kept here, each is parsed once, as its row arrives.
///
/// A text view only learns how tern reads code, diagrams and images as it is
/// laid out. A long text given before that was parsed as plain Markdown, and
/// again once its row came near the view, and got another height with the
/// reader already in it (#1736). So it goes to a text view that was laid out
/// empty: to one made ready before, or in the next frame ([`Self::prepare`]).
#[derive(Default)]
pub struct Texts {
    kept: Kept,
    /// The rows whose long text waits for the next frame.
    waiting: RefCell<HashSet<SharedString>>,
    /// Empty ones that know how to read a text.
    ready: Rc<RefCell<Vec<Entity<TextViewState>>>>,
}

impl Texts {
    /// Keeps a parsed text for each answer and plan in `rows` and lets go of
    /// those whose rows are gone. A text that changed, as an answer does
    /// while it streams, is handed to its parsed text, which parses only
    /// what was added when the text grew.
    pub fn keep(&mut self, rows: &[Row], cx: &mut App) {
        let mut before = self.kept.take();
        let mut kept = HashMap::with_capacity(before.len());
        let waiting = self.waiting.get_mut();
        // The newest first, which show as a thread opens.
        for row in rows.iter().rev() {
            let (id, text) = match row {
                Row::Message {
                    id,
                    author: Author::Assistant,
                    text,
                    ..
                } => (id, text),
                Row::Plan { id, markdown } => (id, markdown),
                _ => continue,
            };
            let state = match before.remove(id) {
                Some((given, state)) => {
                    if given != *text && !waiting.contains(id) {
                        state.update(cx, |state, cx| state.set_text(text, cx));
                    }
                    state
                }
                None if text.len() <= LONG => cx.new(|cx| TextViewState::markdown(text, cx)),
                None => match self.ready.borrow_mut().pop() {
                    Some(state) => {
                        state.update(cx, |state, cx| state.set_text(text, cx));
                        state
                    }
                    None => {
                        waiting.insert(id.clone());
                        cx.new(|cx| TextViewState::markdown("", cx))
                    }
                },
            };
            kept.insert(id.clone(), (text.clone(), state));
        }
        waiting.retain(|id| kept.contains_key(id));
        self.kept.replace(kept);
    }

    /// Those of all rows, to draw the rows with.
    pub fn kept(&self) -> Kept {
        self.kept.clone()
    }

    /// The parsed text of the row `id`.
    pub fn get(&self, id: &SharedString) -> Option<Entity<TextViewState>> {
        self.kept.borrow().get(id).map(|(_, state)| state.clone())
    }

    #[cfg(test)]
    pub(crate) fn waiting(&self) -> Vec<SharedString> {
        let mut waiting: Vec<_> = self.waiting.borrow().iter().cloned().collect();
        waiting.sort();
        waiting
    }

    /// Gives the texts that wait to their text views, and makes others ready
    /// for the next ones, read as in `context`. It draws nothing, and goes
    /// before the list, which may draw their rows in the same frame.
    pub fn prepare(&self, context: RowContext) -> AnyElement {
        let waiting: Vec<_> = (self.waiting.take().iter())
            .filter_map(|id| self.kept.borrow().get(id).cloned())
            .collect();
        let ready = self.ready.clone();
        let done = waiting.is_empty() && ready.borrow().len() >= READY;
        div()
            .when(!done, |this| {
                this.child(canvas(
                    move |_, window, cx| {
                        for (text, state) in waiting {
                            learn_to_read(&state, &context, window, cx);
                            state.update(cx, |state, cx| state.set_text(&text, cx));
                        }
                        while ready.borrow().len() < READY {
                            let state = cx.new(|cx| TextViewState::markdown("", cx));
                            learn_to_read(&state, &context, window, cx);
                            ready.borrow_mut().push(state);
                        }
                    },
                    |_, _, _, _| {},
                ))
            })
            .into_any_element()
    }
}

/// Lays the empty `state` out, which is how it is told what an answer drawn with
/// `context` is read with. What that draws names the answer, but how it is parsed does
/// not, so any answer can have it.
fn learn_to_read(
    state: &Entity<TextViewState>,
    context: &RowContext,
    window: &mut Window,
    cx: &mut App,
) {
    let drawn_from = RowMarks {
        text: Some(state.clone()),
        ..RowMarks::default()
    };
    let (id, text, color) = ("text-to-read", "", cx.theme().foreground);
    answers::markdown(
        id.into(),
        text.into(),
        color,
        false,
        context,
        Some(&drawn_from),
        cx,
    )
    .into_any_element()
    .layout_as_root(AvailableSpace::min_size(), window, cx);
}
