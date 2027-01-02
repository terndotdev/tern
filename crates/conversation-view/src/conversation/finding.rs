//! Moving through what find found in the conversation, as upstream's
//! `useThreadFindNavigation`: where a search starts, and bringing the
//! selected match into view. [`crate::find`] counts the matches and draws
//! the bar.
//!
//! Upstream's server counts the whole thread; tern counts the rows it holds
//! and loads the older pages while a query is typed, so the count grows to
//! the whole thread.

use std::rc::Rc;

use gpui_kit::*;
use tern_conversation::Author;
use tern_conversation::find::Hit;
use tern_l10n::Locale;
use tern_protocol::ids::MessageId;
use tern_protocol::thread::TurnItemContent;

use super::Conversation;
use crate::find::{self, Find};
use crate::rows::Row;

/// How far below the top of the conversation the selected match's row
/// lands, upstream's `FIND_MATCH_VIEW_MARGIN`, which keeps it clear of the bar.
const VIEW_MARGIN: Pixels = px(96.);

impl Conversation {
    pub fn find_open(&self) -> bool {
        self.find.is_some()
    }

    /// Closes find and takes its marks off the rows. Returns whether it was
    /// open.
    pub fn drop_find(&mut self) -> bool {
        self.find.take().is_some()
    }

    /// Shows the bar in `locale`.
    pub fn relocalize_find(&self, locale: Locale, window: &mut Window, cx: &mut App) {
        if let Some(find) = &self.find {
            find.relocalize(locale, window, cx);
        }
    }

    /// The find bar over the top right of the conversation, while it is
    /// open. `clear` is a child that fills it, which keeps what floats over
    /// the window off it.
    pub fn find_bar(&self, clear: impl IntoElement, cx: &mut Context<Self>) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let loading =
            (self.thread.projection.is_none() && self.closed.is_none()) || self.older_to_come();
        Some(find::bar(find, loading, clear, cx))
    }

    /// The first row at or below the top of the conversation on screen, to
    /// search from.
    fn viewport_start(&self, cx: &App) -> Option<Hit> {
        let find = self.find.as_ref()?;
        let top = self.scroller.read(cx).logical_scroll_top().item_ix;
        let drawn = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| (row.id(), index))
            .collect();
        find.first_from(top, &drawn)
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

    /// Opens find over the conversation, or brings the open one forward and
    /// searches again from the rows on screen, as upstream's `openThreadFind`.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_some() {
            let start = self.viewport_start(cx);
            self.search_find(start, cx);
        } else {
            self.find = Some(Find::new(window, cx));
            // The rows are read for find as they are built.
            self.set_rows(cx);
        }
        if let Some(find) = &self.find {
            find.focus(window, cx);
        }
        cx.notify();
    }

    /// Opens find on `query`, at the message `message` when it is given, as a
    /// match of the sidebar's search opens it, upstream's `openThreadFindOnQuery`.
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
        find.set_query(query, message, window, cx);
        self.find_query_changed(cx);
    }

    /// Searches for the query as it is now typed.
    pub(crate) fn find_typed(&mut self, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.find {
            find.clear_start();
        }
        self.find_query_changed(cx);
    }

    /// Selects the match `delta` after the selected one and brings it into view.
    pub(crate) fn find_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let find = self.find.as_mut();
        if find.is_some_and(|find| find.step(delta)) {
            self.show_hit(cx);
            cx.notify();
        }
    }

    /// Counts the rows again after they changed, keeping the selected match, and
    /// selects the message find was opened at once it has loaded.
    pub fn refresh_find(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        if find.start().is_some() {
            self.find_query_changed(cx);
            return;
        }
        if find.refresh(cx) {
            self.show_hit(cx);
        }
        self.load_searched(cx);
    }

    fn find_query_changed(&mut self, cx: &mut Context<Self>) {
        let waiting_for_start = self.thread.projection.is_none() || self.older_to_come();
        let start = self.find.as_ref().and_then(Find::start);
        let (start, resolved) = match start {
            Some(message) => match self.row_of_message(message) {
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
                None => (self.viewport_start(cx), true),
            },
            None => (self.viewport_start(cx), false),
        };
        if let Some(find) = &mut self.find
            && resolved
        {
            find.clear_start();
        }
        self.search_find(start, cx);
        self.load_searched(cx);
    }

    /// Searches the rows for the query and selects the first match from `start`,
    /// then brings it into view.
    fn search_find(&mut self, start: Option<Hit>, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        find.search(start.as_ref(), cx);
        // While the message it was opened at loads, nothing is selected.
        if find.start().is_none() {
            self.show_hit(cx);
        }
        cx.notify();
    }

    /// Asks for the page before the loaded rows while a query is typed, so find
    /// counts the whole thread.
    fn load_searched(&mut self, cx: &mut Context<Self>) {
        let searching = self.find.as_ref().is_some_and(|find| find.has_query(cx));
        if searching && self.older_to_come() {
            self.load_older(cx);
        }
    }

    /// Brings the selected match's row into view: a turn folded over it opens,
    /// as does a folded or long message of the user's, and the list scrolls the
    /// row below the bar unless it is already in view.
    fn show_hit(&mut self, cx: &mut Context<Self>) {
        let Some((id, turn)) = self.find.as_ref().and_then(Find::hit_row) else {
            return;
        };
        if let Some(turn) = turn.cloned()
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
                self.remeasure_row(index, cx);
            }
        }
        self.scroller.update(cx, |scroller, cx| {
            let in_view = scroller.item_bounds(index).is_some_and(|bounds| {
                let viewport = scroller.viewport();
                // Its top in view below the bar, or above the top while the row
                // runs into view, where the text view scrolls to the line.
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
}
