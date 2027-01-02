//! Rewinding the thread to before one of its messages.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use super::*;
use tern_conversation::rewind;
use tern_conversation_view::rewind_dialog::{self, Rewind};

impl ThreadView {
    /// Whether the thread's provider can rewind, as the server says.
    pub(super) fn set_rewind_supported(&mut self, supported: bool, cx: &mut Context<Self>) {
        if self.rewind_supported != supported {
            self.rewind_supported = supported;
            self.set_rows(cx);
        }
    }

    /// Asks how to do `rewind`: the conversation alone, or its files too when a
    /// snapshot of them was taken. Another thread can have taken the place of
    /// the one that it is of, as while the menu of a message was open.
    pub(super) fn ask_rewind(
        &mut self,
        rewind: Rewind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open.as_ref() != Some(&rewind.thread) {
            return;
        }
        if self.conversation.thread.is_working() {
            let why = t(cx).stop_before_rewinding.to_owned();
            self.ask(TalkAsk::Fail(Attempt::Action, why), cx);
            return;
        }
        let Some(projection) = &self.conversation.thread.projection else {
            return;
        };
        let files = rewind::can_restore_files(projection, rewind.turn_count);
        rewind_dialog::ask(rewind, files, cx.entity().downgrade(), window, cx);
    }
}

/// What the rewind dialog asks of the thread view.
impl rewind_dialog::Host for ThreadView {
    fn rewind(&mut self, rewind: Rewind, restore_files: bool, cx: &mut Context<Self>) {
        let Rewind {
            thread,
            turn_count,
            text,
        } = rewind;
        // The checkpoints of another thread are not those the user was asked about.
        let is_open = self.open.as_ref() == Some(&thread);
        let projection = self.conversation.thread.projection.as_ref();
        let Some(projection) = projection.filter(|_| is_open) else {
            return;
        };
        let Some(command) = rewind::rewind(thread, projection, turn_count, restore_files) else {
            let why = t(cx).nothing_to_rewind.to_owned();
            self.ask(TalkAsk::Fail(Attempt::Action, why), cx);
            return;
        };
        self.dispatch(command, cx);
        // The message goes back into the composer, after anything already typed.
        self.composer
            .update(cx, |composer, cx| composer.put_back(&text, cx));
    }
}
