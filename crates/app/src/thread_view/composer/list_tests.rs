use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    ClipboardItem, Entity, EntityInputHandler as _, KeyDownEvent, KeyUpEvent, Keystroke,
    TestAppContext, VisualTestContext, px,
};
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
fn enter_commits_composition_before_the_next_press_sends(cx: &mut TestAppContext) {
    let (view, cx, sent) = thread(cx);
    let field = view.read_with(cx, |view, _| view.held.field.clone());
    for committed_first in [false, true] {
        set_draft(&view, "한", 3..3, cx);
        field.update_in(cx, |field, window, cx| {
            field.replace_and_mark_text_in_range(None, "글", Some(1..1), window, cx);
        });
        cx.run_until_parked();
        if committed_first {
            field.update_in(cx, |field, window, cx| {
                field.replace_text_in_range(None, "글", window, cx);
            });
        }
        let keystroke = Keystroke::parse("enter").unwrap();
        for is_held in [false, true] {
            cx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held,
                prefer_character_input: false,
            });
            assert!(sent.borrow().is_empty());
            assert_eq!(draft(&view, cx), "한글");
        }
        cx.simulate_event(KeyUpEvent { keystroke });
        field.update_in(cx, |field, window, cx| {
            assert_eq!(field.marked_text_range(window, cx), None);
        });
        cx.update(|window, cx| window.press("enter", cx));
        assert_eq!(sent.take(), ["한글"]);
        assert_eq!(draft(&view, cx), "");
    }
}

#[gpui_kit::test]
fn a_commit_without_inline_preedit_only_owns_its_own_key(cx: &mut TestAppContext) {
    let (view, cx, sent) = thread(cx);
    let field = view.read_with(cx, |view, _| view.held.field.clone());
    for released in [false, true] {
        set_draft(&view, "한", 3..3, cx);
        // XIM commits the syllable without ever marking it in the textarea.
        field.update_in(cx, |field, window, cx| {
            field.replace_text_in_range(None, "글", window, cx);
        });
        if released {
            // A different key finished the syllable. Enter should send at once.
            cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse("f").unwrap(),
            });
        } else {
            cx.update(|window, cx| window.press("enter", cx));
            assert!(sent.borrow().is_empty());
            assert_eq!(draft(&view, cx), "한글");
        }
        cx.update(|window, cx| window.press("enter", cx));
        assert_eq!(sent.take(), ["한글"]);
    }

    // Neither a regular edit nor a paste ending in Hangul is a commit.
    for text in ["abc", "pasted 한글"] {
        set_draft(&view, "", 0..0, cx);
        field.update_in(cx, |field, window, cx| {
            field.replace_text_in_range(None, text, window, cx);
        });
        cx.update(|window, cx| window.press("enter", cx));
        assert_eq!(sent.take(), [text]);
    }
}

#[gpui_kit::test]
fn pasting_a_single_syllable_does_not_consume_enter(cx: &mut TestAppContext) {
    let (view, cx, sent) = thread(cx);
    for from_menu in [true, false] {
        set_draft(&view, "", 0..0, cx);
        cx.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("한".into()));
            if from_menu {
                // The context menu dispatches Paste without a key release.
                window.dispatch_action(Box::new(gpui_kit::component::input::Paste), cx);
            } else {
                window.press(crate::keymap::primary_key!("v"), cx);
            }
        });
        cx.run_until_parked();
        assert_eq!(draft(&view, cx), "한");
        cx.update(|window, cx| window.press("enter", cx));
        assert_eq!(sent.take(), ["한"]);
    }
}

#[gpui_kit::test]
fn committing_over_a_selection_keeps_the_replacement_in_the_draft(cx: &mut TestAppContext) {
    let (view, cx, sent) = thread(cx);
    let field = view.read_with(cx, |view, _| view.held.field.clone());
    for inline in [false, true] {
        set_draft(&view, "a word here", 2..6, cx);
        if inline {
            field.update_in(cx, |field, window, cx| {
                field.replace_and_mark_text_in_range(None, "한", Some(1..1), window, cx);
            });
        }
        field.update_in(cx, |field, window, cx| {
            field.replace_text_in_range(None, "한", window, cx);
        });
        cx.update(|window, cx| window.press("enter", cx));
        assert!(sent.borrow().is_empty(), "inline preedit: {inline}");
        assert_eq!(draft(&view, cx), "a 한 here");
        cx.update(|window, cx| window.press("enter", cx));
        assert_eq!(sent.take(), ["a 한 here"]);
    }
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
        assert!(hidden(&view, cx).is_empty());
        let end = prefix.len() + opener.len();
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(draft(&view, cx), format!("{prefix}{opener}\n\n```"));
        assert_eq!(selection(&view, cx), end + 1..end + 1);
        assert_eq!(hidden(&view, cx).len(), 2);
        cx.simulate_keystrokes(crate::keymap::primary_key!("z"));
        assert_eq!(draft(&view, cx), format!("{prefix}{opener}"));
        assert_eq!(selection(&view, cx), end..end);
        assert!(hidden(&view, cx).is_empty());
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

fn hidden(view: &Entity<ThreadView>, cx: &mut VisualTestContext) -> Vec<Range<usize>> {
    view.read_with(cx, |view, cx| {
        view.held
            .field
            .read(cx)
            .decorations()
            .iter()
            .filter(|mark| mark.style.fade_out == Some(1.))
            .map(|mark| mark.range.clone())
            .collect()
    })
}

#[gpui_kit::test]
fn moving_into_a_fence_reveals_it_for_selection_deletion_and_undo(cx: &mut TestAppContext) {
    let (view, cx, _) = thread(cx);
    let text = "```rust\nx\n```";
    let [open, close] = [0..3, 10..13];
    set_draft(&view, text, 8..8, cx);
    assert_eq!(hidden(&view, cx), [open.clone(), close.clone()]);
    cx.simulate_keystrokes("left home right");
    assert_eq!(selection(&view, cx), 1..1);
    assert_eq!(hidden(&view, cx), std::slice::from_ref(&close));
    cx.simulate_keystrokes("right right");
    assert_eq!(selection(&view, cx), 3..3);
    assert_eq!(hidden(&view, cx), [open.clone(), close.clone()]);
    cx.simulate_keystrokes("shift-left");
    assert_eq!(selection(&view, cx), 2..3);
    assert_eq!(hidden(&view, cx), std::slice::from_ref(&close));
    cx.simulate_keystrokes("backspace");
    assert_eq!(draft(&view, cx), "``rust\nx\n```");
    assert!(hidden(&view, cx).is_empty());
    cx.simulate_keystrokes(crate::keymap::primary_key!("z"));
    assert_eq!(draft(&view, cx), text);

    set_draft(&view, text, 13..13, cx);
    cx.simulate_keystrokes("left");
    assert_eq!(selection(&view, cx), 12..12);
    assert_eq!(hidden(&view, cx), [open]);
    cx.simulate_keystrokes("delete");
    assert_eq!(draft(&view, cx), "```rust\nx\n``");
    assert!(hidden(&view, cx).is_empty());
    cx.simulate_keystrokes(crate::keymap::primary_key!("z"));
    assert_eq!(draft(&view, cx), text);
}

#[gpui_kit::test]
fn copy_paste_and_dispatch_preserve_fence_lengths_and_whitespace(cx: &mut TestAppContext) {
    let (view, cx, sent) = thread(cx);
    let text = "  `inline` 🐦\n  ```` rust  \r\n  ```\r\n\t`한글`  \r\n ````` \r\n\n```\n\n```\n\n";
    set_draft(&view, text, text.len()..text.len(), cx);
    let fences = hidden(&view, cx);
    assert_eq!(
        fences.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>(),
        ["````", "`````", "```", "```"]
    );
    cx.simulate_keystrokes(crate::keymap::primary_key!("a"));
    assert!(hidden(&view, cx).is_empty());
    cx.simulate_keystrokes(crate::keymap::primary_key!("c"));
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some(text));
    cx.simulate_keystrokes("backspace");
    assert_eq!(draft(&view, cx), "");
    cx.simulate_keystrokes(crate::keymap::primary_key!("v"));
    cx.run_until_parked();
    assert_eq!(draft(&view, cx), text);
    assert_eq!(hidden(&view, cx), fences);
    cx.update(|window, cx| window.press("enter", cx));
    assert_eq!(sent.take(), [text]);
}

#[gpui_kit::test]
fn composing_in_an_empty_block_tracks_the_source_caret(cx: &mut TestAppContext) {
    let (view, cx, sent) = thread(cx);
    let start = "🐦\n```\n";
    let text = format!("{start}\n```");
    set_draft(&view, &text, start.len()..start.len(), cx);
    let field = view.read_with(cx, |view, _| view.held.field.clone());
    for syllable in ["ㅎ", "하", "한"] {
        field.update_in(cx, |field, window, cx| {
            field.replace_and_mark_text_in_range(None, syllable, Some(1..1), window, cx);
            let at = start.encode_utf16().count();
            assert_eq!(field.marked_text_range(window, cx), Some(at..at + 1));
        });
        cx.run_until_parked();
        assert_eq!(hidden(&view, cx).len(), 2);
        assert_eq!(draft(&view, cx), format!("{start}{syllable}\n```"));
    }
    field.update_in(cx, |field, window, cx| {
        field.replace_text_in_range(None, "한", window, cx);
    });
    let end = start.len() + "한".len();
    assert_eq!(selection(&view, cx), end..end);
    cx.simulate_keystrokes(crate::keymap::primary_key!("z"));
    assert_eq!(draft(&view, cx), text);
    assert!(sent.borrow().is_empty());
}

#[gpui_kit::test]
fn collapsed_closers_keep_body_rows_and_source_navigation(cx: &mut TestAppContext) {
    let (view, cx, sent) = thread(cx);
    let draft_text = "Before\n```rust\nx\n```\nAfter\n```\n\n```\nEnd";
    let end = "Before\n```rust\nx".len();
    set_draft(&view, draft_text, end..end, cx);
    let field = view.read_with(cx, |view, _| view.held.field.clone());
    field.read_with(cx, |field, _| {
        let map = field.display_map();
        assert_eq!(map.display_row_count(), 7);
        assert_eq!(
            field.row_bounds(0).unwrap().bottom() + px(16.),
            field.row_bounds(1).unwrap().top()
        );
        assert_eq!(
            field.row_bounds(1).unwrap().bottom() + px(6.),
            field.row_bounds(2).unwrap().top()
        );
        assert!(map.is_buffer_line_hidden(3));
        assert!(map.is_buffer_line_hidden(7));
        assert_eq!(
            field.row_bounds(2).unwrap().bottom() + px(16.),
            field.row_bounds(4).unwrap().top()
        );
        assert_eq!(
            field.row_bounds(6).unwrap().bottom() + px(16.),
            field.row_bounds(8).unwrap().top()
        );
        assert_eq!(
            field.row_bounds(6).unwrap().size.height,
            field.line_height().unwrap()
        );
    });
    cx.simulate_keystrokes("down");
    let after = draft_text.find("After").unwrap();
    assert!((after..=after + 5).contains(&selection(&view, cx).start));
    cx.simulate_keystrokes("home left");
    assert_eq!(selection(&view, cx), after - 1..after - 1);
    field.read_with(cx, |field, _| {
        assert_eq!(field.display_map().display_row_count(), 8);
        assert!(field.row_bounds(3).is_some());
    });
    cx.simulate_keystrokes("right");
    assert_eq!(selection(&view, cx), after..after);
    field.read_with(cx, |field, _| assert!(field.row_bounds(3).is_none()));
    cx.simulate_keystrokes("backspace");
    assert_eq!(
        draft(&view, cx),
        draft_text.replacen("```\nAfter", "```After", 1)
    );
    cx.simulate_keystrokes(crate::keymap::primary_key!("z"));
    assert_eq!(draft(&view, cx), draft_text);
    cx.update(|window, cx| window.press("enter", cx));
    assert_eq!(sent.take(), [draft_text]);
}

#[gpui_kit::test]
fn adjacent_blocks_share_one_gap_and_leave_plain_lines_unchanged(cx: &mut TestAppContext) {
    let (view, cx, _) = thread(cx);
    let text = "```\nx\n```\n```\n```\nA\nB";
    set_draft(&view, text, 4..4, cx);
    let field = view.read_with(cx, |view, _| view.held.field.clone());
    field.read_with(cx, |field, _| {
        let row = |n| field.row_bounds(n).unwrap();
        assert_eq!(row(0).top() - field.input_bounds().top(), px(8.));
        assert_eq!(row(3).top() - row(1).bottom(), px(24.));
        assert_eq!(row(5).top() - row(3).bottom(), px(16.));
        assert_eq!(row(5).bottom(), row(6).top());
        assert_eq!(
            field.input_bounds().size.height,
            field.line_height().unwrap() * 5. + px(54.)
        );
    });
    assert_eq!(draft(&view, cx), text);
}

#[gpui_kit::test]
fn padded_block_scrolls_to_the_last_line_and_clears_with_the_draft(cx: &mut TestAppContext) {
    let (view, cx, _) = thread(cx);
    let text = format!("Before\n```rust\n{}```\nAfter", "let x = 1;\n".repeat(16));
    let end = text.len();
    // Loading a draft explicitly resets the scroll to the first line.
    // Move the caret after layout, as when navigating in the field.
    set_draft(&view, &text, 0..0, cx);
    cx.simulate_keystrokes(crate::keymap::primary_key!("a"));
    cx.simulate_keystrokes("right");
    assert_eq!(selection(&view, cx), end..end);
    let field = view.read_with(cx, |view, _| view.held.field.clone());
    field.read_with(cx, |field, _| {
        let viewport = field.input_bounds();
        assert_eq!(viewport.size.height, field.line_height().unwrap() * 10.);
        assert_eq!(field.row_bounds(19).unwrap().bottom(), viewport.bottom());
        assert_eq!(
            field.row_bounds(17).unwrap().bottom() + px(16.),
            field.row_bounds(19).unwrap().top()
        );
        assert!(field.row_bounds(0).is_none());
    });
    assert_eq!(draft(&view, cx), text);
    set_draft(&view, "A\nB", 0..0, cx);
    field.read_with(cx, |field, _| {
        assert_eq!(
            field.input_bounds().size.height,
            field.line_height().unwrap() * 2.
        );
        assert_eq!(
            field.row_bounds(0).unwrap().bottom(),
            field.row_bounds(1).unwrap().top()
        );
    });
}

#[gpui_kit::test]
fn opening_fences_reserve_three_ticks_until_edited(cx: &mut TestAppContext) {
    let (view, cx, sent) = thread(cx);
    let text = "```rust\nx\n```\n````rust\ny\n````\n`````  \trust\nz\n`````";
    set_draft(&view, text, 8..8, cx);
    let field = view.read_with(cx, |view, _| view.held.field.clone());
    let starts: Vec<_> = text.match_indices("rust").map(|(i, _)| i).collect();
    let label_x = |offset, cx: &mut VisualTestContext| {
        field.read_with(cx, |field, _| {
            field.range_to_bounds(&(offset..offset + 1)).unwrap().left()
        })
    };
    let x = label_x(starts[0], cx);
    let body_x = label_x(8, cx);
    assert_eq!(label_x(0, cx) - body_x, px(4.5));
    for &offset in &starts {
        assert_eq!(label_x(offset, cx), x);
        field.read_with(cx, |field, _| {
            let cell = field.range_to_bounds(&(offset..offset + 1)).unwrap();
            assert!(matches!(
                field
                    .hit_test(gpui_kit::point(cell.left() + px(0.1), cell.center().y))
                    .unwrap()
                    .area,
                gpui_kit::component::input::InputHitArea::Text { offset: actual, .. } if actual == offset
            ));
        });
    }
    let at = starts[1];
    set_draft(&view, text, at..at, cx);
    cx.simulate_keystrokes("left");
    assert_eq!(selection(&view, cx), at - 1..at - 1);
    assert_eq!(label_x(at - 4, cx), body_x);
    cx.simulate_keystrokes("shift-left");
    assert_eq!(selection(&view, cx), at - 2..at - 1);
    cx.simulate_keystrokes("backspace");
    assert_eq!(draft(&view, cx), text.replacen("````rust", "```rust", 1));
    cx.simulate_keystrokes(crate::keymap::primary_key!("z"));
    assert_eq!(draft(&view, cx), text);
    cx.simulate_keystrokes("right end");
    assert_eq!(label_x(at, cx), x);
    cx.update(|window, cx| window.press("enter", cx));
    assert_eq!(sent.take(), [text]);
}

#[gpui_kit::test]
fn a_long_language_wraps_the_same_after_short_and_long_fences(cx: &mut TestAppContext) {
    let (view, cx, _) = thread(cx);
    let field = view.read_with(cx, |view, _| view.held.field.clone());
    let mut heights = Vec::new();
    for marker in ["```", "`````"] {
        let text = format!("{marker}{}\nx\n{marker}", "rust".repeat(50));
        set_draft(&view, &text, 0..0, cx);
        field.read_with(cx, |field, _| {
            let height = field.row_bounds(0).unwrap().size.height;
            assert!(height > field.line_height().unwrap());
            heights.push(height);
        });
        assert_eq!(draft(&view, cx), text);
    }
    assert_eq!(heights[0], heights[1]);
}
