//! Messages waiting for the run under way, as upstream's
//! `QueuedRunsControl`: sending one now, editing it in the composer and
//! removing it, and the composer's Resume thread for a queue a stop held.
//! `tern_conversation_view::queue` draws them.

use super::*;
use crate::keymap;
use tern_composer::command;
use tern_composer_view::text::t;
use tern_conversation_view::queue;

#[cfg(test)]
mod tests;

/// A queued message the composer holds for editing, with what the composer
/// held before, which comes back once the edit is saved or cancelled.
pub(super) struct QueuedEdit {
    pub run: RunId,
    /// The message's text when the edit began, to tell whether it changed.
    original: String,
    stash: drafts::Draft<Staged<attach::Preview>>,
}

impl ThreadView {
    /// Lets a queue a stop held go on: the composer's Resume thread.
    pub(super) fn resume_queue(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::resume_queue(thread)));
        cx.notify();
    }

    /// Whether the composer's button resumes a queue a stop held: nothing
    /// typed, nothing running, and messages held, as upstream's
    /// `canResume && !hasSendableContent`.
    pub(super) fn shows_resume(&self, empty: bool) -> bool {
        empty && self.queued_edit.is_none() && !self.working() && self.thread.queue_held()
    }

    /// Why queued messages cannot be edited now, if they cannot: an open
    /// question holds the composer.
    fn edit_blocked(&self, cx: &App) -> Option<&'static str> {
        self.active_question()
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
        let Some(text) = self
            .thread
            .queued_messages()
            .into_iter()
            .find(|message| *message.run == run)
            .map(|message| message.text.to_owned())
        else {
            return;
        };
        self.finish_composer_history();
        let stash = match self.queued_edit.take() {
            // Moving to another message keeps the composer's own draft.
            Some(edit) => edit.stash,
            None => drafts::Draft {
                text: self
                    .restore
                    .take()
                    .unwrap_or_else(|| self.composer.read(cx).value().to_string()),
                attachments: self.attachments.take(),
            },
        };
        self.queued_edit = Some(QueuedEdit {
            run,
            original: text.clone(),
            stash,
        });
        self.queue_notice = None;
        let end = text.len();
        self.composer.update(cx, |composer, cx| {
            composer.set_value(text, window, cx);
            composer.set_selected_range(end..end, cx);
        });
        self.composer.focus_handle(cx).focus(window, cx);
        self.remeasure_queue(cx);
        cx.notify();
    }

    /// Ends the edit and gives the composer back what it held before.
    pub(super) fn cancel_queued_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(edit) = self.queued_edit.take() {
            self.restore_stash(edit.stash);
            self.remeasure_queue(cx);
            cx.notify();
        }
    }

    fn restore_stash(&mut self, stash: drafts::Draft<Staged<attach::Preview>>) {
        self.attachments = attach::Attachments::from_items(stash.attachments);
        self.restore = Some(stash.text);
    }

    /// Saves the edit with the composer's text, as the composer's Update
    /// queued message, and gives the composer back what it held before.
    pub(super) fn save_queued_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.queued_edit.take() else {
            return;
        };
        let text = self.composer.read(cx).value().to_string();
        if let Some(thread) = self.open.clone() {
            let queued = self.thread.queued_messages();
            if let Some(message) = queued.iter().find(|message| *message.run == edit.run)
                && let Some(command) = command::edit_queued(thread, message, &text)
            {
                self.command_error = None;
                cx.emit(ThreadViewEvent::Dispatch(command));
            }
        }
        self.restore_stash(edit.stash);
        self.remeasure_queue(cx);
        cx.notify();
    }

    /// Ends an edit whose message left the queue, as when its run started:
    /// a changed text stays in the composer, as upstream's, and an
    /// unchanged one gives the composer back what it held.
    pub(super) fn end_stale_queued_edit(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.queued_edit.as_ref().map(|edit| edit.run.clone()) else {
            return;
        };
        if self
            .thread
            .queued_messages()
            .iter()
            .any(|message| *message.run == run)
        {
            return;
        }
        let Some(edit) = self.queued_edit.take() else {
            return;
        };
        let text = self
            .restore
            .clone()
            .unwrap_or_else(|| self.composer.read(cx).value().to_string());
        let kept = text != edit.original && !text.trim().is_empty();
        let t = t(cx);
        if kept {
            // The draft the edit set aside follows the kept edit.
            let draft = edit.stash.text.trim();
            self.restore = Some(if draft.is_empty() {
                text
            } else {
                format!("{text}\n\n{draft}")
            });
            self.attachments = attach::Attachments::from_items(edit.stash.attachments);
            self.queue_notice = Some(t.edit_kept.into());
        } else {
            self.restore_stash(edit.stash);
            self.queue_notice = Some(t.edit_discarded.into());
        }
        cx.notify();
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
            .thread
            .queued_messages()
            .last()
            .map(|message| message.run.clone());
        match last {
            Some(run) if self.queued_edit.is_none() && self.edit_blocked(cx).is_none() => {
                self.queue_show_all = true;
                self.begin_queued_edit(run, window, cx);
            }
            _ => cx.propagate(),
        }
    }

    /// Sends the first queued message now, as upstream's
    /// `thread.steerQueuedMessage` does, when it can go.
    pub fn steer_next(&mut self, cx: &mut Context<Self>) {
        let first = self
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
        let queued = self.thread.queued_messages();
        let Some(message) = queued.iter().find(|message| message.run == run) else {
            return;
        };
        if let Some(command) = command::send_queued_now(thread, message) {
            self.command_error = None;
            cx.emit(ThreadViewEvent::Dispatch(command));
            cx.notify();
        }
    }

    pub(super) fn cancel_queued(&mut self, run: RunId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::cancel_queued(
            thread, run,
        )));
        cx.notify();
    }

    pub(super) fn has_queued_rows(&self) -> bool {
        self.outbox.queued(self.shown_thread()).next().is_some()
            || !self.thread.queued_messages().is_empty()
    }

    /// Local changes to the queue can change the footer's height before the
    /// next server update.
    fn remeasure_queue(&self, cx: &mut Context<Self>) {
        if matches!(self.rows.last(), Some(Row::Queue)) {
            let end = self.rows.len();
            self.scroller.update(cx, |scroller, cx| {
                scroller.remeasure_items(end - 1..end, cx);
            });
        }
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
            queued: self.thread.queued_messages(),
            sending,
            show_all: self.queue_show_all,
            editing: self.queued_edit.as_ref().map(|edit| edit.run.clone()),
            blocked: self.edit_blocked(cx),
            open: &self.queue_open,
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
        if !self.queue_open.remove(run) {
            self.queue_open.insert(run.clone());
            self.scroller.read(cx).pause_following_tail();
        }
        self.remeasure_queue(cx);
        cx.notify();
    }

    fn toggle_show_all(&mut self, cx: &mut Context<Self>) {
        self.queue_show_all = !self.queue_show_all;
        self.remeasure_queue(cx);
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
