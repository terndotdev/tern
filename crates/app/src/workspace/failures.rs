//! What a server refused, said in one place. The conversation says it while
//! it is on screen, and the sidebar's footer while it is not. What belongs to
//! no conversation, such as a Git step, is the footer's from the start.

use super::*;

#[cfg(test)]
mod tests;

impl Workspace {
    /// Takes in that the server at `from` refused a command, `attempt`.
    pub(super) fn command_refused(
        &mut self,
        from: &ServerKey,
        attempt: Attempt,
        reason: String,
        cx: &mut Context<Self>,
    ) {
        if !self.servers.is_active(from) {
            // Leaving that server ended what the refusal would end, and what
            // is under way here is another server's.
            self.say_in_footer(from, attempt, reason.into(), cx);
            return;
        }
        // A move whose new thread failed to start leaves the old one as it was.
        self.moving_from = None;
        // So does a side chat whose fork failed, whose question goes back to
        // its composer.
        self.side_chat_refused(reason.clone(), cx);
        self.thread_view
            .update(cx, |view, cx| view.command_failed(attempt, reason, cx));
        // Taken off the conversation, so that it is not news again once that is
        // back on screen.
        if !self.conversation_says_failures(cx)
            && let Some((attempt, reason)) = self.thread_view.update(cx, ThreadView::take_failure)
        {
            self.say_in_footer(from, attempt, reason, cx);
        }
        cx.notify();
    }

    /// Takes in that `message` did not go to the server at `from`. The
    /// conversation that sent it takes it back, whichever server is on screen
    /// by now. Any other, such as a move's, fails as any command does.
    pub(super) fn send_refused(
        &mut self,
        from: &ServerKey,
        message: &MessageId,
        reason: String,
        cx: &mut Context<Self>,
    ) {
        self.subagent_refused(message);
        let active = self.servers.is_active(from);
        let reason = SharedString::from(reason);
        let sender = [&self.thread_view, &self.side_view]
            .into_iter()
            .find_map(|view| {
                let attempt = view.update(cx, |view, cx| view.take_back(message, cx))?;
                Some((view.clone(), attempt))
            });
        let Some((sender, attempt)) = sender else {
            if active {
                self.moving_from = None;
            }
            self.say_in_footer(from, Attempt::Action, reason, cx);
            return;
        };
        let on_screen = if sender == self.thread_view {
            self.conversation_says_failures(cx)
        } else {
            // It stays with the tab beside the thread until that shows again.
            self.beside_shown(cx).is_some()
        };
        if active && on_screen {
            sender.update(cx, |view, cx| view.say_failure(attempt, reason, cx));
        } else {
            self.say_in_footer(from, attempt, reason, cx);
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

    /// Has the footer say what the server at `from` refused, by the server's
    /// name when it is not the one on screen.
    fn say_in_footer(
        &mut self,
        from: &ServerKey,
        attempt: Attempt,
        reason: SharedString,
        cx: &mut Context<Self>,
    ) {
        let elsewhere = !self.servers.is_active(from);
        let server = elsewhere.then(|| self.server_name(from)).flatten();
        self.error = Some(Failure {
            attempt,
            reason,
            server: server.map(Into::into),
        });
        cx.notify();
    }
}
