//! Messages waiting for the run under way, as upstream's
//! `QueuedRunsControl`: sending one now, editing it in the composer and
//! removing it, and the composer's Resume thread for a queue a stop held.
//! `tern_conversation_view::queue` draws them, and the state keeps the edit
//! under way.

use super::*;
use crate::keymap;
use crate::state::QueueNotice;
use tern_composer::command;
use tern_composer_view::text::t;
use tern_conversation_view::queue;

#[cfg(test)]
mod tests;

impl ThreadView {
    /// Lets a queue a stop held go on: the composer's Resume thread.
    pub(super) fn resume_queue(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        self.dispatch(command::resume_queue(thread), cx);
        cx.notify();
    }

    /// Whether the composer's button resumes a queue a stop held: nothing
    /// typed, nothing running, and messages held, as upstream's
    /// `canResume && !hasSendableContent`.
    pub(super) fn shows_resume(&self, empty: bool) -> bool {
        empty
            && self.talk.editing().is_none()
            && !self.working()
            && self.conversation.thread.queue_held()
    }

    /// Why queued messages cannot be edited now, if they cannot: an open
    /// question holds the composer.
    fn edit_blocked(&self, cx: &App) -> Option<&'static str> {
        self.question()
            .is_some()
            .then(|| t(cx).edit_blocked_by_question)
    }

    /// Puts the queued message that starts `run` in the composer to edit,
    /// keeping what the composer held until the edit ends.
    pub(super) fn begin_queued_edit(
        &mut self,
        run: RunId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit_blocked(cx).is_some() {
            return;
        }
        self.held.field.focus_handle(cx).focus(window, cx);
        self.held.end_browsing();
        if let Some(stream) = self.talk.stream() {
            cx.emit(ThreadViewEvent::BeginEdit {
                stream,
                run,
                held: self.held.draft(cx),
            });
        }
    }

    /// Puts the cursor after the text, as an edit begins.
    pub fn go_to_end(&self, cx: &mut Context<Self>) {
        self.held.field.update(cx, |composer, cx| {
            let end = composer.value().len();
            composer.set_selected_range(end..end, cx);
        });
    }

    /// Ends the edit and gives the composer back what it held before.
    pub(super) fn cancel_queued_edit(&mut self, cx: &mut Context<Self>) {
        self.end_queued_edit(None, cx);
    }

    /// Saves the edit with the composer's text, as the composer's Update
    /// queued message, and gives the composer back what it held before.
    pub(super) fn save_queued_edit(&mut self, cx: &mut Context<Self>) {
        let text = self.held.field.read(cx).value().to_string();
        self.end_queued_edit(Some(text), cx);
    }

    fn end_queued_edit(&self, saves: Option<String>, cx: &mut Context<Self>) {
        if let Some(stream) = self.talk.stream() {
            cx.emit(ThreadViewEvent::EndEdit { stream, saves });
        }
    }

    /// What became of an edit whose message left the queue.
    pub(super) fn queue_notice(&self, cx: &App) -> Option<SharedString> {
        let t = t(cx);
        let notice = match self.talk.queue_notice()? {
            QueueNotice::Kept => t.edit_kept,
            QueueNotice::Discarded => t.edit_discarded,
        };
        Some(notice.into())
    }

    /// Edits the last queued message in the composer, as upstream's
    /// `thread.editQueuedMessage`. Otherwise the key moves the caret.
    pub(super) fn edit_last_queued(
        &mut self,
        _: &crate::EditQueued,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let last = self
            .conversation
            .thread
            .queued_messages()
            .last()
            .map(|message| message.run.clone());
        match last {
            Some(run) if self.talk.editing().is_none() && self.edit_blocked(cx).is_none() => {
                self.conversation.queue_show_all = true;
                self.begin_queued_edit(run, window, cx);
            }
            _ => cx.propagate(),
        }
    }

    /// Sends the first queued message now, as upstream's
    /// `thread.steerQueuedMessage` does, when it can go.
    pub fn steer_next(&mut self, cx: &mut Context<Self>) {
        let first = self
            .conversation
            .thread
            .queued_messages()
            .first()
            .map(|message| message.run.clone());
        if let Some(run) = first {
            self.send_queued_now(&run, cx);
        }
    }

    /// Starts the run of the queued message that starts `run`, or sends it
    /// into the run under way.
    pub(super) fn send_queued_now(&mut self, run: &RunId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        let queued = self.conversation.thread.queued_messages();
        let Some(message) = queued.iter().find(|message| message.run == run) else {
            return;
        };
        if let Some(command) = command::send_queued_now(thread, message) {
            self.dispatch(command, cx);
            cx.notify();
        }
    }

    pub(super) fn cancel_queued(&mut self, run: RunId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        self.dispatch(command::cancel_queued(thread, run), cx);
        cx.notify();
    }

    pub(super) fn has_queued_rows(&self) -> bool {
        self.outbox.queued(self.shown_thread()).next().is_some()
            || !self.conversation.thread.queued_messages().is_empty()
    }

    /// The messages waiting behind the run in the timeline footer.
    pub(super) fn render_queued(
        &self,
        view: &Entity<Self>,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        let sending = self
            .outbox
            .queued(self.shown_thread())
            .map(|sent| queue::Sending {
                key: &sent.message.0,
                text: &sent.text,
                attachments: sent.sent_attachments(),
            })
            .collect();
        let queue = queue::Queue {
            queued: self.conversation.thread.queued_messages(),
            sending,
            show_all: self.conversation.queue_show_all,
            editing: self.talk.editing().cloned(),
            blocked: self.edit_blocked(cx),
            open: &self.conversation.queue_open,
            steer_shortcut: keymap::symbols_for("thread.steerQueuedMessage", cx),
            edit_shortcut: keymap::symbols_for("thread.editQueuedMessage", cx),
        };
        queue::queue(queue, view, window, cx)
    }
}

/// What the queue asks of the thread view.
impl queue::Host for ThreadView {
    fn send_queued_now(&mut self, run: &RunId, cx: &mut Context<Self>) {
        ThreadView::send_queued_now(self, run, cx);
    }

    fn begin_queued_edit(&mut self, run: RunId, window: &mut Window, cx: &mut Context<Self>) {
        ThreadView::begin_queued_edit(self, run, window, cx);
    }

    fn cancel_queued_edit(&mut self, cx: &mut Context<Self>) {
        ThreadView::cancel_queued_edit(self, cx);
    }

    fn cancel_queued(&mut self, run: RunId, cx: &mut Context<Self>) {
        ThreadView::cancel_queued(self, run, cx);
    }

    fn toggle_queued_fold(&mut self, run: &RunId, cx: &mut Context<Self>) {
        self.conversation.toggle_queued(run, cx);
        cx.notify();
    }

    fn toggle_show_all(&mut self, cx: &mut Context<Self>) {
        self.conversation.queue_show_all = !self.conversation.queue_show_all;
        self.conversation.remeasure_queue(cx);
        cx.notify();
    }

    fn labels(cx: &App) -> queue::Labels {
        let t = t(cx);
        queue::Labels {
            send_now: t.send_now,
            send_now_start_tooltip: t.send_now_start_tooltip,
            send_now_steer_tooltip: t.send_now_steer_tooltip,
            saving: t.saving,
            editing_in_composer: t.editing_in_composer,
            cancel: t.cancel,
            edit_in_composer: t.edit_in_composer,
            remove_from_queue: t.remove_from_queue,
            show_all_queued: t.show_all_queued,
            show_fewer: t.show_fewer,
        }
    }
}
