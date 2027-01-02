//! Messages waiting for the run under way, as upstream's
//! `QueuedRunsControl`: sending one now, editing it in the composer and
//! removing it.
//! `tern_conversation_view::queue` draws them, and the state keeps the edit
//! under way.

use super::*;
use crate::keymap;
use crate::state::QueueNotice;
use tern_composer::command;
use tern_composer_view::text::t;
use tern_conversation_view::queue::{self, QueueAsk};

#[cfg(test)]
mod tests;

impl ThreadView {
    /// Why queued messages cannot be edited now, if they cannot: an open
    /// question holds the composer.
    fn edit_blocked(&self, cx: &App) -> Option<&'static str> {
        self.question()
            .is_some()
            .then(|| t(cx).edit_blocked_by_question)
    }

    /// Puts the queued message that starts `run` in the composer to edit,
    /// keeping what the composer held until the edit ends.
    pub(crate) fn begin_queued_edit(
        &mut self,
        run: RunId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit_blocked(cx).is_some() {
            return;
        }
        let composer = self.composer.clone();
        let held = composer.update(cx, |composer, cx| composer.begin_edit(window, cx));
        if let Some(stream) = self.talk.stream() {
            self.asks.send(PaneAsk::BeginEdit { stream, run, held }, cx);
        }
    }

    /// Ends the edit and gives the composer back what it held before.
    pub(crate) fn cancel_queued_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(stream) = self.talk.stream() {
            self.asks.send(PaneAsk::CancelEdit(stream), cx);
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

    /// Does what the user did to the queue.
    fn take_queue_ask(&mut self, ask: QueueAsk, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            QueueAsk::SendNow(run) => self.ask(TalkAsk::SendQueued(run), cx),
            QueueAsk::Edit(run) => self.begin_queued_edit(run, window, cx),
            QueueAsk::CancelEdit => self.cancel_queued_edit(cx),
            QueueAsk::Remove(run) => self.cancel_queued(run, cx),
            QueueAsk::Fold(run) => {
                self.conversation.toggle_queued(&run, cx);
                cx.notify();
            }
            QueueAsk::ShowAll => {
                self.conversation.queue_show_all = !self.conversation.queue_show_all;
                self.conversation.remeasure_queue(cx);
                cx.notify();
            }
        }
    }

    fn cancel_queued(&mut self, run: RunId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        self.dispatch(command::cancel_queued(thread, run), cx);
        cx.notify();
    }

    pub(super) fn has_queued_rows(&self) -> bool {
        self.talk.sending().queued().next().is_some()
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
            .talk
            .sending()
            .queued()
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
            labels: labels(cx),
        };
        let (view, window) = (view.downgrade(), window.window_handle());
        let asks = Sends::new(view, window, |ask| ask, Self::take_queue_ask);
        queue::queue(queue, &self.images, &asks, &uses::USES, cx)
    }
}

/// What the queue's buttons say, as the composer names them.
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
