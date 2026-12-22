//! The question before edits not saved go out of sight, with auto save off:
//! whether to save them, discard them or stay. T3 Code saves every edit on
//! its own and has no such question (`docs/ui.md`).

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_conversation::file_save::SaveTarget;

use crate::text::t;

/// What the user chose for edits not saved. Cancel leaves everything as
/// it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Save,
    Discard,
}

/// Asks what to do with the edits of `targets`, as desktop editors ask it:
/// Save, Don't Save or Cancel. Enter saves. `answered` gets the files back
/// with the first answer, once the dialog closed. Cancel, or closing the
/// question, does nothing.
pub fn ask(
    targets: Vec<SaveTarget>,
    window: &mut Window,
    cx: &mut App,
    answered: impl FnOnce(Vec<SaveTarget>, Answer, &mut App) + 'static,
) {
    let words = t(cx);
    let title = match targets.as_slice() {
        [one] => (words.unsaved_one_title)(one.file_name()),
        many => (words.unsaved_many_title)(many.len()),
    };
    // Taken by the first answer.
    let asked = Rc::new(RefCell::new(Some((targets, answered))));
    window.open_dialog(cx, move |dialog, _, cx| {
        let t = t(cx);
        let answer = |answer: Answer| {
            let asked = asked.clone();
            move |window: &mut Window, cx: &mut App| {
                window.close_dialog(cx);
                let taken = asked.borrow_mut().take();
                if let Some((targets, answered)) = taken {
                    answered(targets, answer, cx);
                }
            }
        };
        let (save, enter, discard) = (
            answer(Answer::Save),
            answer(Answer::Save),
            answer(Answer::Discard),
        );
        tern_ui::surfaces::dialog(dialog, cx)
            .title(title.clone())
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t.unsaved_body),
            )
            .on_ok(move |_, window, cx| {
                enter(window, cx);
                false
            })
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("unsaved-discard")
                            .outline()
                            .label(t.dont_save)
                            .on_click(move |_, window, cx| discard(window, cx)),
                    )
                    .child(tern_ui::surfaces::dialog_cancel(t.cancel))
                    .child(
                        Button::new("unsaved-save")
                            .primary()
                            .label(t.save)
                            .on_click(move |_, window, cx| save(window, cx)),
                    ),
            )
    });
}
