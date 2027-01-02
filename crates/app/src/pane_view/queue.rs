//! Messages waiting for the run under way, as upstream's
//! `QueuedRunsControl`: sending one now, editing it in the composer and
//! removing it.
//! `tern_conversation_view::queue` draws them, and the state keeps the edit
//! under way.

use super::*;
use crate::keymap;
use crate::state::QueueNotice;
use tern_composer_view::text::t;
use tern_conversation_view::queue;

#[cfg(test)]
mod tests;

impl PaneView {
    /// Puts the queued message that starts `run` in the composer to edit,
    /// keeping what the composer held until the edit ends.
    pub(crate) fn begin_queued_edit(
        &mut self,
        run: RunId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // An open question holds the composer.
        if self.question().is_some() {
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
        let thread = &self.conversation.read(cx).reading.thread;
        let last = thread.queued_messages().last().map(|last| last.run.clone());
        match last {
            Some(run) if self.talk.editing().is_none() && self.question().is_none() => {
                self.conversation
                    .update(cx, |conversation, _| conversation.queue_show_all = true);
                self.begin_queued_edit(run, window, cx);
            }
            _ => cx.propagate(),
        }
    }
}

/// What the queue says, as the composer names it, and its keys.
pub(super) fn words(cx: &App) -> queue::Words {
    let t = t(cx);
    let labels = queue::Labels {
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
        edit_blocked: t.edit_blocked_by_question,
    };
    queue::Words {
        labels,
        steer_shortcut: keymap::symbols_for("thread.steerQueuedMessage", cx),
        edit_shortcut: keymap::symbols_for("thread.editQueuedMessage", cx),
    }
}
