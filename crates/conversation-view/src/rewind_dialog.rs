//! The dialog that asks how to rewind the thread to before one of its
//! messages: the conversation alone, or its files too when a snapshot of
//! them was taken.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::text::t;

/// The view the dialog rewinds.
pub trait Host: Sized + 'static {
    /// Rewinds the thread to the turn count `turn_count`, its files too when
    /// `restore_files`, giving the composer back `text`, the words of the
    /// message rewound past.
    fn rewind(
        &mut self,
        turn_count: u64,
        restore_files: bool,
        text: SharedString,
        cx: &mut Context<Self>,
    );
}

/// Asks how to rewind to `turn_count`, before the message that reads
/// `text`. `files` is whether a snapshot of the files lets them go back too.
pub fn ask<V: Host>(
    turn_count: u64,
    text: SharedString,
    files: bool,
    view: WeakEntity<V>,
    window: &mut Window,
    cx: &mut App,
) {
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
                            choice("rewind-files", t.rewind_conversation_and_files, true).outline(),
                        )
                    })
                    .child(choice("rewind-conversation", t.rewind_conversation, false).danger()),
            )
    });
}
