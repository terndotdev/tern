//! Rewinding the thread to before one of its messages.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use super::*;
use tern_conversation::rewind;
use tern_conversation_view::rewind_dialog;

impl ThreadView {
    /// Whether the thread's provider can rewind, as the server says.
    pub(super) fn set_rewind_supported(&mut self, supported: bool, cx: &mut Context<Self>) {
        if self.rewind_supported != supported {
            self.rewind_supported = supported;
            self.set_rows(cx);
        }
    }

    /// Asks how to rewind to `turn_count`, before the message that reads
    /// `text`: the conversation alone, or its files too when a snapshot of
    /// them was taken.
    pub(super) fn ask_rewind(
        &mut self,
        turn_count: u64,
        text: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.conversation.thread.is_working() {
            self.command_error = Some((Attempt::Action, t(cx).stop_before_rewinding.into()));
            cx.notify();
            return;
        }
        let Some(projection) = &self.conversation.thread.projection else {
            return;
        };
        let files = rewind::can_restore_files(projection, turn_count);
        rewind_dialog::ask(turn_count, text, files, cx.entity().downgrade(), window, cx);
    }
}

/// What the rewind dialog asks of the thread view.
impl rewind_dialog::Host for ThreadView {
    fn rewind(
        &mut self,
        turn_count: u64,
        restore_files: bool,
        text: SharedString,
        cx: &mut Context<Self>,
    ) {
        let (Some(thread), Some(projection)) =
            (self.open.clone(), &self.conversation.thread.projection)
        else {
            return;
        };
        let Some(command) = rewind::rewind(thread, projection, turn_count, restore_files) else {
            self.command_error = Some((Attempt::Action, t(cx).nothing_to_rewind.into()));
            cx.notify();
            return;
        };
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command));
        // The message goes back into the composer, after anything already typed.
        let typed = self.held.field.read(cx).value();
        self.held.put_text(if typed.trim().is_empty() {
            text.to_string()
        } else {
            format!("{typed}\n\n{text}")
        });
        cx.notify();
    }
}
