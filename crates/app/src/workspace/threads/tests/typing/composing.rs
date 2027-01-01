//! What becomes of a character that an input method still composes as the composer lets go of
//! its text or gets another.

use gpui_kit::component::input::{Enter, TextareaState};
use gpui_kit::{Context, Window};

use super::*;

/// Does what an input method asks of the field of `view`.
fn field<R>(
    desk: &mut Desk<'_>,
    view: &Entity<ThreadView>,
    ask: impl FnOnce(&mut TextareaState, &mut Window, &mut Context<TextareaState>) -> R,
) -> R {
    let asked = desk.cx.update(|window, cx| {
        let field = view.read(cx).field().clone();
        field.update(cx, |field, cx| ask(field, window, cx))
    });
    desk.cx.run_until_parked();
    asked
}

/// Has an input method compose `text` after what `view` holds.
pub(super) fn compose(desk: &mut Desk<'_>, view: &Entity<ThreadView>, text: &str) {
    desk.draw();
    desk.cx.update(|window, cx| {
        let field = view.read(cx).field().clone();
        field.focus_handle(cx).focus(window, cx);
        field.update(cx, |field, cx| {
            let end = field.value().len();
            field.set_selected_range(end..end, cx);
            field.replace_and_mark_text_in_range(None, text, None, window, cx);
        });
    });
    desk.cx.run_until_parked();
}

/// Whether anything is marked in `view` as being composed.
pub(super) fn composes(desk: &mut Desk<'_>, view: &Entity<ThreadView>) -> bool {
    field(desk, view, |field, window, cx| {
        field.marked_text_range(window, cx).is_some()
    })
}

#[test]
fn a_syllable_stays_with_the_text_it_was_typed_in() {
    run("composing::syllable_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn syllable_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();

    // To another thread and back.
    desk.type_in(&view, "한");
    compose(&mut desk, &view, "글");
    desk.update(|this, cx| this.select(Some(id("b")), cx));
    assert_eq!(desk.shows(&view).0, "");
    assert!(!composes(&mut desk, &view));
    compose(&mut desk, &view, "나");
    desk.update(|this, cx| this.select(Some(id("a")), cx));
    assert_eq!(desk.shows(&view).0, "한글");
    assert!(!composes(&mut desk, &view));
    desk.update(|this, cx| this.select(Some(id("b")), cx));
    assert_eq!(desk.shows(&view).0, "나");
    desk.type_in(&view, "");
    desk.update(|this, cx| this.select(Some(id("a")), cx));

    // Sent by a click, and by the key.
    for key in [false, true] {
        desk.type_in(&view, "한");
        compose(&mut desk, &view, "글");
        if key {
            desk.cx.dispatch_action(Enter {
                secondary: false,
                shift: false,
            });
        } else {
            desk.press(&view, false);
        }
        let said = desk.said_once();
        assert_eq!(said.text, "한글", "by the key: {key}");
        assert_eq!(desk.shows(&view).0, "");
        assert!(!composes(&mut desk, &view));

        // What is composed as it comes back goes on as it was, and has it below once it is
        // done.
        compose(&mut desk, &view, "다");
        desk.refuse(&said);
        assert!(composes(&mut desk, &view));
        assert_eq!(desk.shows(&view).0, "다");
        field(&mut desk, &view, |field, window, cx| {
            field.replace_and_mark_text_in_range(None, "달", None, window, cx);
        });
        assert_eq!(desk.shows(&view).0, "달");
        field(&mut desk, &view, |field, window, cx| {
            field.replace_text_in_range(None, "달", window, cx);
        });
        assert_eq!(desk.shows(&view).0, "달\n\n한글");
        // The next one goes where the user was.
        field(&mut desk, &view, |field, window, cx| {
            field.replace_and_mark_text_in_range(None, "빛", None, window, cx);
        });
        assert_eq!(desk.shows(&view).0, "달빛\n\n한글");
        field(&mut desk, &view, |field, window, cx| {
            field.unmark_text(window, cx);
        });
    }

    // Nor is it held up where what was composed is taken away.
    desk.type_in(&view, "한글");
    desk.press(&view, false);
    let said = desk.said_once();
    compose(&mut desk, &view, "다");
    desk.refuse(&said);
    field(&mut desk, &view, |field, window, cx| {
        field.replace_and_mark_text_in_range(None, "", None, window, cx);
        field.unmark_text(window, cx);
    });
    assert_eq!(desk.shows(&view).0, "한글");
}

#[test]
fn a_syllable_goes_with_the_question_of_a_side_chat() {
    run("composing::aside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn aside_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    for key in [false, true] {
        desk.type_in(&view, "/side 정");
        compose(&mut desk, &view, "말");
        if key {
            desk.cx.dispatch_action(Enter {
                secondary: false,
                shift: false,
            });
        } else {
            desk.press(&view, false);
        }
        assert_eq!(desk.shows(&view).0, "", "by the key: {key}");
        assert!(!composes(&mut desk, &view));
        let side = desk.list_side_chat();
        let said = desk.said_once();
        assert_eq!((said.thread, said.text.as_str()), (side, "정말"));
    }
}
