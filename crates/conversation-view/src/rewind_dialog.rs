//! The dialog that asks how to rewind the thread to before one of its
//! messages: the conversation alone, or its files too when a snapshot of
//! them was taken.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::ThreadId;
use tern_ui::Sends;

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

/// How the user chose to rewind.
pub struct Chosen {
    pub rewind: Rewind,
    /// Whether the files of the thread go back too.
    pub restore_files: bool,
}

/// Asks how to `rewind`. `files` is whether a snapshot of the files lets them go back too.
pub fn ask(rewind: Rewind, files: bool, asks: Sends<Chosen>, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let t = t(cx);
        let choice = |id: &'static str, label: &'static str, restore_files: bool| {
            let (asks, rewind) = (asks.clone(), rewind.clone());
            Button::new(id).label(label).on_click(move |_, window, cx| {
                let rewind = rewind.clone();
                let chosen = Chosen {
                    rewind,
                    restore_files,
                };
                asks.send(chosen, cx);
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
