//! Find over the conversation: whether it is open, its bar, and where in the
//! rows a search starts. [`crate::find`] counts the matches and draws the
//! bar.

use gpui_kit::*;
use tern_conversation::find::Hit;
use tern_l10n::Locale;
use tern_protocol::ids::MessageId;
use tern_protocol::thread::TurnItemContent;

use super::Conversation;
use crate::find;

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
    pub fn find_bar<V: find::Host>(
        &self,
        clear: impl IntoElement,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let loading =
            (self.thread.projection.is_none() && self.closed.is_none()) || self.older_to_come();
        Some(find::bar(find, loading, clear, cx))
    }

    /// The first row at or below the top of the conversation on screen, to
    /// search from.
    pub fn viewport_start(&self, cx: &App) -> Option<Hit> {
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
    pub fn row_of_message(&self, message: &MessageId) -> Option<SharedString> {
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
}
