//! Rewinding the thread to before one of its messages.

use super::*;
use tern_conversation::rewind;

impl ThreadView {
    /// Whether the thread's provider can rewind, as the server says.
    pub fn set_rewind_supported(&mut self, supported: bool, cx: &mut Context<Self>) {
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
        if self.thread.is_working() {
            self.command_error = Some((Attempt::Action, t(cx).stop_before_rewinding.into()));
            cx.notify();
            return;
        }
        let Some(projection) = &self.thread.projection else {
            return;
        };
        let files = rewind::can_restore_files(projection, turn_count);
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let t = t(cx);
            let choice = |id: &'static str, label: &'static str, restore_files: bool| {
                let (view, text) = (view.clone(), text.clone());
                Button::new(id).label(label).on_click(move |_, window, cx| {
                    let text = text.clone();
                    // The view outlives its dialogs.
                    let _ = view.update(cx, |view, cx| {
                        view.rewind(turn_count, restore_files, text, cx)
                    });
                    window.close_dialog(cx);
                })
            };
            tern_ui::surfaces::dialog(dialog, cx)
                .title(t.rewind_title)
                .child(t.rewind_body)
                .footer(
                    DialogFooter::new()
                        .child(tern_ui::surfaces::dialog_cancel(t.cancel))
                        .when(files, |footer| {
                            footer.child(
                                choice("rewind-files", t.rewind_conversation_and_files, true)
                                    .outline(),
                            )
                        })
                        .child(
                            choice("rewind-conversation", t.rewind_conversation, false).danger(),
                        ),
                )
        });
    }

    fn rewind(
        &mut self,
        turn_count: u64,
        restore_files: bool,
        text: SharedString,
        cx: &mut Context<Self>,
    ) {
        let (Some(thread), Some(projection)) = (self.open.clone(), &self.thread.projection) else {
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
        let typed = self.composer.read(cx).value();
        self.restore = Some(if typed.trim().is_empty() {
            text.to_string()
        } else {
            format!("{typed}\n\n{text}")
        });
        cx.notify();
    }
}
