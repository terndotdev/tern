use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{ClipboardItem, Entity, TestAppContext, VisualTestContext};
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;

use super::super::{ThreadView, ThreadViewEvent};
use crate::prefs::Prefs;

fn set_draft(
    view: &Entity<ThreadView>,
    text: &str,
    selection: Range<usize>,
    cx: &mut VisualTestContext,
) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.held.field.update(cx, |composer, cx| {
                composer.set_value(text, window, cx);
                composer.set_selected_range(selection, cx);
            });
            view.focus_composer(window, cx);
        })
    });
    cx.run_until_parked();
}

fn draft(view: &Entity<ThreadView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.held.field.read(cx).value().to_string())
}

type Sent = Rc<RefCell<Vec<String>>>;

fn thread(cx: &mut TestAppContext) -> (Entity<ThreadView>, &mut VisualTestContext, Sent) {
    cx.update(gpui_kit::component::init);
    cx.update(crate::keymap::apply);
    let (view, cx) = cx.add_window_view(ThreadView::new);
    let sent = Rc::new(RefCell::new(Vec::new()));
    view.update(cx, |view, cx| {
        let thread = ThreadId("list-thread".into());
        view.open = Some(thread.clone());
        view.move_draft(cx);
        let sent = sent.clone();
        cx.subscribe_self(move |_, event: &ThreadViewEvent, _| {
            if let ThreadViewEvent::Send(Command::MessageDispatch { text, .. }, ..) = event {
                sent.borrow_mut().push(text.clone());
            }
        })
        .detach();
    });
    (view, cx, sent)
}

#[gpui_kit::test]
fn list_newline_is_one_undo_step_and_enter_sends_the_draft(cx: &mut TestAppContext) {
    let (view, cx, sent) = thread(cx);
    let text = "- Parent 🐦\n  - [x] 한글";
    let end = text.len();
    let continued = format!("{text}\n  - [ ] ");
    let undo = crate::keymap::primary_key!("z");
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
    let (view, cx, _) = thread(cx);
    set_draft(&view, "", 0..0, cx);
    let pasted = "1. first\n2. second";
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(pasted.into())));
    cx.simulate_keystrokes(crate::keymap::primary_key!("v"));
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

fn selection(view: &Entity<ThreadView>, cx: &mut VisualTestContext) -> Range<usize> {
    view.read_with(cx, |view, cx| view.held.field.read(cx).selected_range())
}

#[gpui_kit::test]
fn opening_fence_places_the_caret_and_undo_restores_the_typed_line(cx: &mut TestAppContext) {
    let (view, cx, sent) = thread(cx);
    cx.update(|_, cx| {
        cx.set_global(Prefs {
            continue_markdown_lists: false,
            ..Prefs::default()
        })
    });
    for opener in ["```", "```rust"] {
        let prefix = "한글 🐦\n";
        set_draft(&view, prefix, prefix.len()..prefix.len(), cx);
        cx.simulate_input(opener);
        let end = prefix.len() + opener.len();
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(draft(&view, cx), format!("{prefix}{opener}\n\n```"));
        assert_eq!(selection(&view, cx), end + 1..end + 1);
        cx.simulate_keystrokes(crate::keymap::primary_key!("z"));
        assert_eq!(draft(&view, cx), format!("{prefix}{opener}"));
        assert_eq!(selection(&view, cx), end..end);
    }
    assert!(sent.borrow().is_empty());
}

#[gpui_kit::test]
fn newlines_reuse_a_closer_and_keep_markers_literal_only_inside_code(cx: &mut TestAppContext) {
    let (view, cx, _) = thread(cx);
    for (before, after, insertion) in [
        ("```rust", "\n```", "\n"),
        ("```rust", "\nlet x = 1;\n```\ntext", "\n"),
        ("```\n- [ ]", "\n```", "\n"),
        ("```\n1. value", "\n```", "\n"),
        ("```\n- value\n```", "", "\n"),
        ("```\n- value\n```\n- text", "", "\n- "),
        ("inside a sentence ```", "", "\n"),
    ] {
        let end = before.len();
        set_draft(&view, &format!("{before}{after}"), end..end, cx);
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(draft(&view, cx), format!("{before}{insertion}{after}"));
        let caret = end + insertion.len();
        assert_eq!(selection(&view, cx), caret..caret);
    }
}

#[gpui_kit::test]
fn pasted_code_keeps_its_source_and_link_through_both_send_keys(cx: &mut TestAppContext) {
    let (view, cx, sent) = thread(cx);
    let code = "```rust\n  // https://example.com\n  // ![shot](tern-context://v1/image/sample)\n  let name = \"한글\";\n```";
    let text = format!("Review 🐦\n{code}\n");
    for key in ["enter", crate::keymap::primary_key!("enter")] {
        set_draft(&view, "", 0..0, cx);
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())));
        cx.simulate_keystrokes(crate::keymap::primary_key!("v"));
        cx.run_until_parked();
        assert_eq!(draft(&view, cx), text);
        view.read_with(cx, |view, cx| {
            let marks = view.held.field.read(cx).decorations();
            assert!(marks.iter().any(|mark| mark.style.underline.is_some()
                && &text[mark.range.clone()] == "https://example.com"));
        });
        cx.update(|window, cx| window.press(key, cx));
        assert_eq!(draft(&view, cx), "");
        assert_eq!(sent.take(), std::slice::from_ref(&text));

        // Only the newline shortcut may complete a fence.
        set_draft(&view, "```rust", 7..7, cx);
        cx.update(|window, cx| window.press(key, cx));
        assert_eq!(sent.take(), ["```rust"]);
    }
}
