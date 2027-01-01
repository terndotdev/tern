//! The question before edits not saved go out of sight, with auto save off:
//! whether to save them, discard them or stay. T3 Code saves every edit on
//! its own and has no such question (`docs/ui.md`). And what says that a
//! server went without them.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_conversation::file_save::SaveTarget;
use tern_ui::Sends;
use tern_ui::look::Lucide;

use crate::text::t;

/// What the user chose for edits not saved. Cancel leaves everything as
/// it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Save,
    Discard,
}

/// A line of the list of the files.
const LINE_HEIGHT: f32 = 20.;
/// The tallest that list gets before it scrolls, about `max-h-40`. It ends halfway through a
/// line, so that it shows that there are more.
const LIST_HEIGHT: Pixels = px(7.5 * LINE_HEIGHT);

/// Says how many files servers went without the last edits of, in the size and color of the
/// text around it. They are listed below the button that sends whether they are to be, with
/// quiet paths: however many `files` there are, folded it is as tall.
pub fn left(files: &[SaveTarget], is_open: bool, open: Sends<bool>, cx: &App) -> AnyElement {
    let t = t(cx);
    // The button's own padding would push its arrow in from the text above.
    let button = h_flex().ml(px(-5.)).child(
        Button::new("left-unsaved")
            .ghost()
            .xsmall()
            .icon(match is_open {
                true => Lucide::ChevronDown,
                false => Lucide::ChevronRight,
            })
            .label(t.show_left_unsaved)
            .on_click(move |_, _, cx| open.send(!is_open, cx)),
    );
    let list = || {
        // Two files of a name are told apart by their folders, and a long path keeps its
        // end, which is the name.
        let paths = files.iter().map(|file| {
            div()
                .w_full()
                .flex_none()
                .h(px(LINE_HEIGHT))
                .line_height(px(LINE_HEIGHT))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_start()
                .child(file.relative_path.clone())
        });
        let scrolled = v_flex()
            .w_full()
            .max_h(LIST_HEIGHT)
            .pr_2()
            .text_color(cx.theme().muted_foreground)
            .children(paths)
            .overflow_y_scrollbar();
        div()
            .debug_selector(|| "left-unsaved-files".into())
            .w_full()
            .child(scrolled)
    };
    v_flex()
        .w_full()
        .min_w_0()
        .child((t.left_unsaved)(files.len()))
        .child(t.left_unsaved_help)
        .child(button)
        .children(is_open.then(list))
        .into_any_element()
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
        let body = div()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(t.unsaved_body);
        tern_ui::surfaces::dialog(dialog, title.clone(), body, cx)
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
