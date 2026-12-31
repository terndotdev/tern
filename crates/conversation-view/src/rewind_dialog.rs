//! The dialog that asks how to rewind the thread to before one of its
//! messages: the conversation alone, or its files too when a snapshot of
//! them was taken.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::ThreadId;

use crate::text::t;

/// What the user is asked about. Another thread can open while they are, which it is not
/// about.
#[derive(Clone)]
pub struct Rewind {
    pub thread: ThreadId,
    /// The turn count it goes back to.
    pub turn_count: u64,
    /// The words of the message rewound past, which the composer gets back.
    pub text: SharedString,
}

/// The view the dialog rewinds.
pub trait Host: Sized + 'static {
    /// Does as the user chose, with the files of the thread too when `restore_files`.
    fn rewind(&mut self, rewind: Rewind, restore_files: bool, cx: &mut Context<Self>);
}

/// Asks how to `rewind`. `files` is whether a snapshot of the files lets them go back too.
pub fn ask<V: Host>(
    rewind: Rewind,
    files: bool,
    view: WeakEntity<V>,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let t = t(cx);
        let choice = |id: &'static str, label: &'static str, restore_files: bool| {
            let (view, rewind) = (view.clone(), rewind.clone());
            Button::new(id).label(label).on_click(move |_, window, cx| {
                let rewind = rewind.clone();
                // The view outlives its dialogs.
                let _ = view.update(cx, |view, cx| view.rewind(rewind, restore_files, cx));
                window.close_dialog(cx);
            })
        };
        tern_ui::surfaces::dialog(dialog, t.rewind_title, t.rewind_body, cx).footer(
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
