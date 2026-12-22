//! Browsing the user's sent prompts from the composer, which
//! `tern_composer_view::history` does over the thread's rows.

use tern_conversation_view::rows::sent_prompts;

use super::*;

#[cfg(test)]
mod tests;

impl ThreadView {
    /// Takes Up, or Down when `down`, to browse the open thread's sent
    /// prompts. A queued message being edited and a waiting question hold
    /// the composer.
    pub(super) fn recall_message(
        &mut self,
        down: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open.is_none()
            || self.restore.is_some()
            || self.queued_edit.is_some()
            || self.active_question().is_some()
        {
            return;
        }
        let changed = self.composer_history.browse(
            down,
            &self.composer,
            &self.attachments,
            || sent_prompts(self.conversation.rows()),
            window,
            cx,
        );
        if changed {
            cx.notify();
        }
    }

    /// Ends the browsing, giving the composer its draft back unless the user
    /// edited the prompt it holds.
    pub(super) fn finish_composer_history(&mut self) {
        if let Some(draft) = self.composer_history.finish(&self.attachments) {
            self.restore = Some(draft);
        }
    }
}
