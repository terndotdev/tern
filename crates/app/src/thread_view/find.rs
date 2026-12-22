//! Finding text in the open thread (Cmd-F). `tern_conversation_view::find`
//! counts the matches, draws the bar and says what each row marks; here the
//! selected match is brought into view (`useThreadFindNavigation`).
//!
//! Upstream's server counts the whole thread; tern counts the rows it holds
//! and loads the older pages while a query is typed, so the count grows to
//! the whole thread.

use tern_conversation::find::Hit;
use tern_conversation_view::find::{self, Drawn, Find, FindPaint};
use tern_notifications_view::toast;
use tern_protocol::ids::MessageId;
use tern_protocol::thread::TurnItemContent;

use super::*;

/// How far below the top of the conversation the selected match's row
/// lands, upstream's `FIND_MATCH_VIEW_MARGIN`, which keeps it clear of the bar.
const VIEW_MARGIN: Pixels = px(96.);

impl ThreadView {
    /// Opens find over the conversation, or brings the open one forward and
    /// searches again from the rows on screen, as upstream's `openThreadFind`.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_none() {
            return;
        }
        if self.find.is_some() {
            let start = self.find_viewport_start(cx);
            self.find_search(start, cx);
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
        find.set_query(query, message, window, cx);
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
            find.relocalize(locale, window, cx);
        }
    }

    fn find_query_changed(&mut self, cx: &mut Context<Self>) {
        let waiting_for_start = self.thread.projection.is_none()
            || (self.thread.has_older() && self.thread.older_error().is_none());
        let (start, resolved) = match self.find.as_ref().and_then(|find| find.start().cloned()) {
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
            find.clear_start();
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
        find.search(start.as_ref(), cx);
        // While the message it was opened at loads, nothing is selected.
        if find.start().is_none() {
            self.show_find_hit(cx);
        }
        cx.notify();
    }

    /// The first row at or below the top of the conversation on screen, to
    /// search from.
    fn find_viewport_start(&self, cx: &App) -> Option<Hit> {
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

    /// Counts the rows again after they changed, keeping the selected match,
    /// and selects the message find was opened at once it has loaded.
    pub(super) fn find_refresh(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        if find.start().is_some() {
            self.find_query_changed(cx);
            return;
        }
        if find.refresh(cx) {
            self.show_find_hit(cx);
        }
        self.find_load_older(cx);
    }

    /// Asks for the page before the loaded rows while a query is typed, so
    /// find counts the whole thread.
    fn find_load_older(&mut self, cx: &mut Context<Self>) {
        let searching = self.find.as_ref().is_some_and(|find| find.has_query(cx));
        if searching && self.thread.older_error().is_none() {
            self.load_older(cx);
        }
    }

    /// Brings the selected match's row into view: a turn folded over it
    /// opens, as does a folded or long message of the user's, and the list
    /// scrolls the row below the bar unless it is already in view.
    fn show_find_hit(&mut self, cx: &mut Context<Self>) {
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
        self.find.as_ref()?.paint(cx)
    }

    /// The find bar over the top right of the conversation, while it is open.
    pub(super) fn render_find_bar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let loading = (self.thread.projection.is_none() && self.closed.is_none())
            || (self.thread.has_older() && self.thread.older_error().is_none());
        let clear = toast::keep_clear("find-bar-clear", window, cx);
        Some(find::bar(find, loading, clear, cx))
    }
}

/// What find asks of the thread view.
impl find::Host for ThreadView {
    fn find_typed(&mut self, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.find {
            find.clear_start();
        }
        self.find_query_changed(cx);
    }

    fn find_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.find.as_mut().is_some_and(|find| find.step(delta)) {
            self.show_find_hit(cx);
            cx.notify();
        }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        ThreadView::close_find(self, window, cx);
    }
}

impl Row {
    /// What the row draws its text from, for a row find searches.
    pub(super) fn searched(&self) -> Option<Drawn<'_>> {
        match self {
            Self::Message {
                author: Author::User,
                chips,
                ..
            } => Some(chips.as_ref().map_or(Drawn::Typed, Drawn::Chips)),
            Self::Message { text, .. } => Some(Drawn::Markdown(text)),
            Self::Plan { markdown, .. } => Some(Drawn::Markdown(markdown)),
            _ => None,
        }
    }
}
