//! What a server refused, said in one place. The conversation says it while
//! it is on screen, and the sidebar's footer while it is not. What belongs to
//! no conversation, such as a Git step, is the footer's from the start.

use super::*;

#[cfg(test)]
mod tests;

impl Workspace {
    /// Takes in that the server refused a command, `attempt`.
    pub(super) fn command_refused(
        &mut self,
        attempt: Attempt,
        reason: String,
        cx: &mut Context<Self>,
    ) {
        // A move whose new thread failed to start leaves the old one as it was.
        self.moving_from = None;
        // So does a side chat whose fork failed, whose question goes back to
        // its composer.
        self.side_chat_refused(reason.clone(), cx);
        self.thread_view
            .update(cx, |view, cx| view.command_failed(attempt, reason, cx));
        // Taken off the conversation, so that it is not news again once that is
        // back on screen.
        if !self.conversation_says_failures(cx) {
            let taken = self.thread_view.update(cx, ThreadView::take_failure);
            self.error = taken.map(|(attempt, reason)| Failure { attempt, reason });
        }
        cx.notify();
    }

    /// Takes in that `message` did not go. The conversation that sent it takes
    /// it back. Any other, such as a move's, fails as any command does.
    pub(super) fn send_refused(
        &mut self,
        message: &MessageId,
        reason: String,
        cx: &mut Context<Self>,
    ) {
        self.subagent_refused(message);
        let reason = SharedString::from(reason);
        let sender = [&self.thread_view, &self.side_view]
            .into_iter()
            .find_map(|view| {
                let attempt = view.update(cx, |view, cx| view.take_back(message, cx))?;
                Some((view.clone(), attempt))
            });
        let Some((sender, attempt)) = sender else {
            self.moving_from = None;
            self.error = Some(reason.into());
            cx.notify();
            return;
        };
        let on_screen = if sender == self.thread_view {
            self.conversation_says_failures(cx)
        } else {
            // It stays with the tab beside the thread until that shows again.
            self.beside_shown(cx).is_some()
        };
        if on_screen {
            sender.update(cx, |view, cx| view.say_failure(attempt, reason, cx));
        } else {
            self.error = Some(Failure { attempt, reason });
            cx.notify();
        }
    }

    /// Whether the thread's conversation is where the user reads what failed.
    /// It is while it is on screen. With the sidebar put away it also is while
    /// something hides it, since the footer would not be there to read when
    /// the user comes back.
    fn conversation_says_failures(&self, cx: &App) -> bool {
        // What `render_main` draws the conversation for.
        let new_thread = self.draft.as_ref().is_some_and(|draft| {
            let mut projects = self.shell().projects.iter();
            projects.any(|project| &project.id == draft)
        });
        let open =
            new_thread || self.selected_thread().is_some() || self.opened_subagent_title.is_some();
        let hidden =
            self.settings.is_some() || self.page_shows() || self.dock_hides_conversation(cx);
        open && (!hidden || self.sidebar_hidden)
    }
}
