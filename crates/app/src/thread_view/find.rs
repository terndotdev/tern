//! Find over the open thread (Cmd-F), which
//! `tern_conversation_view::conversation` keeps, searches and moves through.
//! The thread view opens it over a thread, gives its focus back to the
//! composer and keeps toasts off its bar.

use tern_notifications_view::toast;
use tern_protocol::ids::MessageId;

use super::*;

impl ThreadView {
    /// Opens find over the conversation, or brings the open one forward.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_some() {
            finding::open(self, window, cx);
        }
    }

    /// Opens find on `query`, at the message `message` when it is given, as
    /// a match of the sidebar's search opens it.
    pub fn open_find_at(
        &mut self,
        query: String,
        message: Option<MessageId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open.is_some() {
            finding::open_at(self, query, message, window, cx);
        }
    }

    /// Closes find and puts the caret back in the composer.
    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.conversation.drop_find() {
            self.held
                .field
                .update(cx, |composer, cx| composer.focus(window, cx));
            cx.notify();
        }
    }

    /// The find bar, while find is open.
    pub(super) fn render_find_bar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.conversation.find_open() {
            return None;
        }
        let clear = toast::keep_clear("find-bar-clear", window, cx);
        self.conversation.find_bar(clear, cx)
    }
}
