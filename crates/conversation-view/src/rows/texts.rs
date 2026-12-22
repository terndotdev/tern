//! The parsed texts of the answers and plans in the rows.

use std::collections::HashMap;

use gpui_kit::component::text::TextViewState;
use gpui_kit::*;
use tern_conversation::Author;

use super::Row;

/// The parsed text of each answer and plan in the rows, by row, with the
/// text it was given. A text view parses a long text off the main thread
/// and draws nothing until it is done, and one made as its row is drawn is
/// dropped once the row leaves the list. A long answer that came back into
/// view measured a few pixels tall and grew a frame later, so the rows below
/// it jumped. Kept here, each is parsed once, as its row arrives.
#[derive(Default)]
pub struct Texts(HashMap<SharedString, (SharedString, Entity<TextViewState>)>);

impl Texts {
    /// Keeps a parsed text for each answer and plan in `rows` and lets go of
    /// those whose rows are gone. A text that changed, as an answer does
    /// while it streams, is handed to its parsed text, which parses only
    /// what was added when the text grew.
    pub fn keep(&mut self, rows: &[Row], cx: &mut App) {
        let mut kept = HashMap::with_capacity(self.0.len());
        for row in rows {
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
            let state = match self.0.remove(id) {
                Some((given, state)) => {
                    if given != *text {
                        state.update(cx, |state, cx| state.set_text(text, cx));
                    }
                    state
                }
                None => cx.new(|cx| TextViewState::markdown(text, cx)),
            };
            kept.insert(id.clone(), (text.clone(), state));
        }
        self.0 = kept;
    }

    /// The parsed text of the row `id`.
    pub fn get(&self, id: &SharedString) -> Option<Entity<TextViewState>> {
        self.0.get(id).map(|(_, state)| state.clone())
    }
}
