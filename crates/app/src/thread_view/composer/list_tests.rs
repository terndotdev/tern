use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{ClipboardItem, Entity, TestAppContext, VisualTestContext};
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;

use super::super::{Place, ThreadView, ThreadViewEvent};
use crate::prefs::Prefs;

fn set_draft(
    view: &Entity<ThreadView>,
    text: &str,
    selection: Range<usize>,
    cx: &mut VisualTestContext,
) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |composer, cx| {
                composer.set_value(text, window, cx);
                composer.set_selected_range(selection, cx);
            });
            view.focus_composer(window, cx);
        })
    });
    cx.run_until_parked();
}

fn draft(view: &Entity<ThreadView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.composer.read(cx).value().to_string())
}

#[gpui_kit::test]
fn list_newline_is_one_undo_step_and_enter_sends_the_draft(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(ThreadView::new);
    let sent = Rc::new(RefCell::new(Vec::new()));
    view.update(cx, |view, cx| {
        let thread = ThreadId("list-thread".into());
        view.open = Some(thread.clone());
        view.place = Some(Place::Thread(thread));
        let sent = sent.clone();
        cx.subscribe_self(move |_, event: &ThreadViewEvent, _| {
            if let ThreadViewEvent::Send(Command::MessageDispatch { text, .. }, ..) = event {
                sent.borrow_mut().push(text.clone());
            }
        })
        .detach();
    });
    let text = "- Parent 🐦\n  - [x] 한글";
    let end = text.len();
    let continued = format!("{text}\n  - [ ] ");
    let undo = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    set_draft(&view, text, end..end, cx);

    cx.simulate_keystrokes("shift-enter");
    assert_eq!(draft(&view, cx), continued);
    assert!(sent.borrow().is_empty());
    cx.simulate_keystrokes("shift-enter");
    assert_eq!(draft(&view, cx), format!("{text}\n"));
    cx.simulate_keystrokes(undo);
    assert_eq!(draft(&view, cx), continued);
    cx.simulate_keystrokes(undo);
    assert_eq!(draft(&view, cx), text);
    cx.update(|window, cx| window.press("enter", cx));
    assert_eq!(draft(&view, cx), "");
    assert_eq!(sent.borrow().as_slice(), &[text]);
}

#[gpui_kit::test]
fn pasting_and_ordinary_newlines_keep_the_textarea_behavior(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(ThreadView::new);
    view.update(cx, |view, _| {
        let thread = ThreadId("list-thread".into());
        view.open = Some(thread.clone());
        view.place = Some(Place::Thread(thread));
    });
    set_draft(&view, "", 0..0, cx);
    let pasted = "1. first\n2. second";
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(pasted.into())));
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    });
    cx.run_until_parked();
    assert_eq!(draft(&view, cx), pasted);

    for (selection, expected) in [(5..5, "1. fi\nrst"), (3..8, "1. \n")] {
        set_draft(&view, "1. first", selection, cx);
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(draft(&view, cx), expected);
    }

    cx.update(|_, cx| {
        cx.set_global(Prefs {
            continue_markdown_lists: false,
            ..Prefs::default()
        })
    });
    set_draft(&view, "1. first", 8..8, cx);
    cx.simulate_keystrokes("shift-enter");
    assert_eq!(draft(&view, cx), "1. first\n");
}
