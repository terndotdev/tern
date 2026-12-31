use gpui_kit::{
    Entity, EntityInputHandler as _, Focusable as _, TestAppContext, VisualTestContext, px, size,
};
use tern_conversation::outbox::{Intent, Sent};
use tern_protocol::ids::{MessageId, ThreadId};

use super::super::sending::testing::show_sent;
use super::ThreadView;
use crate::state::DraftPlace;

fn thread<'a>(
    messages: &[&str],
    cx: &'a mut TestAppContext,
) -> (Entity<ThreadView>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(ThreadView::new);
    cx.simulate_resize(size(px(900.), px(750.)));
    view.update(cx, |view, cx| {
        let thread = ThreadId("history".into());
        view.open = Some(thread.clone());
        view.leave_place(Some(DraftPlace::Thread(thread.clone())), cx);
        let sent = messages.iter().enumerate().map(|(index, message)| {
            Sent::new(
                thread.clone(),
                MessageId(format!("prompt-{index}")),
                (*message).into(),
                Vec::new(),
                Intent::Turn,
                "2026-12-24T00:00:00Z".into(),
            )
        });
        show_sent(view, sent.collect(), cx);
    });
    input(&view, cx, "", 0);
    (view, cx)
}

fn input(view: &Entity<ThreadView>, cx: &mut VisualTestContext, text: &str, caret: usize) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.held.field.update(cx, |composer, cx| {
                composer.set_value(
                    tern_composer_view::chips::with_mention_chips(text.to_owned()),
                    window,
                    cx,
                );
                composer.set_selected_range(caret..caret, cx);
            });
            view.held.field.focus_handle(cx).focus(window, cx);
            cx.notify();
        })
    });
    cx.run_until_parked();
}

fn value(view: &Entity<ThreadView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.held.field.read(cx).value().to_string())
}

fn caret(view: &Entity<ThreadView>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |view, cx| view.held.field.read(cx).cursor())
}

#[gpui_kit::test]
fn arrows_browse_sent_messages_and_restore_the_empty_composer(cx: &mut TestAppContext) {
    let (view, cx) = thread(&["First prompt", "Latest prompt"], cx);
    cx.simulate_keystrokes("down");
    assert_eq!(value(&view, cx), "");
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), "Latest prompt");
    cx.simulate_keystrokes("up up");
    assert_eq!(value(&view, cx), "First prompt");
    cx.simulate_keystrokes("down");
    assert_eq!(value(&view, cx), "Latest prompt");
    cx.simulate_keystrokes("down");
    assert_eq!(value(&view, cx), "");
}

#[gpui_kit::test]
fn arrows_move_inside_multiline_text_before_entering_history(cx: &mut TestAppContext) {
    let (view, cx) = thread(&["An earlier prompt", "First line\nLast line"], cx);
    let draft = "첫 줄\n둘째 줄\n마지막 줄";
    input(&view, cx, draft, "첫 줄\n둘".len());
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), draft);
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), "First line\nLast line");
    cx.simulate_keystrokes("down");
    assert_eq!(value(&view, cx), draft);
}

#[gpui_kit::test]
fn recalled_messages_put_the_caret_at_their_end(cx: &mut TestAppContext) {
    let long = "첫 줄\n둘째 줄\n마지막 줄";
    let (view, cx) = thread(&["Oldest", long, "Latest prompt"], cx);
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), "Latest prompt");
    assert_eq!(caret(&view, cx), "Latest prompt".len());
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), long);
    assert_eq!(caret(&view, cx), long.len());
    // Up goes through the message's lines, then recalls the one before.
    cx.simulate_keystrokes("up up");
    assert_eq!(value(&view, cx), long);
    assert!(caret(&view, cx) <= "첫 줄".len());
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), "Oldest");
    assert_eq!(caret(&view, cx), "Oldest".len());
    cx.simulate_keystrokes("down");
    assert_eq!(value(&view, cx), long);
    assert_eq!(caret(&view, cx), long.len());
}

#[gpui_kit::test]
fn recalled_triggers_open_no_menu_until_edited(cx: &mut TestAppContext) {
    let (view, cx) = thread(&["Oldest", "/", "Ask @", "Use $"], cx);
    for recalled in ["Use $", "Ask @", "/", "Oldest"] {
        cx.simulate_keystrokes("up");
        assert_eq!(value(&view, cx), recalled);
    }
    cx.simulate_keystrokes("down");
    assert_eq!(value(&view, cx), "/");
    cx.simulate_input("m");
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), "/m");
}

#[gpui_kit::test]
fn history_waits_for_the_first_wrapped_line(cx: &mut TestAppContext) {
    let (view, cx) = thread(&["Prior prompt"], cx);
    let draft = "A long draft with words that wrap in the editor. ".repeat(8);
    input(&view, cx, &draft, draft.len());
    assert!(view.read_with(cx, |view, cx| {
        view.held.field.read(cx).display_map().wrap_row_count() > 1
    }));
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), draft);
    input(&view, cx, &draft, 0);
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), "Prior prompt");
}

#[gpui_kit::test]
fn composer_menus_take_arrows_before_history(cx: &mut TestAppContext) {
    let (view, cx) = thread(&["Prior prompt"], cx);
    for trigger in ["/", "@", "$"] {
        input(&view, cx, trigger, trigger.len());
        cx.simulate_keystrokes("up down");
        assert_eq!(value(&view, cx), trigger);
        assert!(view.read_with(cx, |view, _| !view.held.history.is_open()));
    }
}

#[gpui_kit::test]
fn history_leaves_ime_preedit_in_the_composer(cx: &mut TestAppContext) {
    let (view, cx) = thread(&["Prior prompt"], cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.held.field.update(cx, |composer, cx| {
                composer.replace_and_mark_text_in_range(None, "한", Some(1..1), window, cx);
            });
        })
    });
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), "한");
    assert!(view.read_with(cx, |view, _| !view.held.history.is_open()));
}

#[gpui_kit::test]
fn history_keeps_draft_attachments_and_recalls_only_old_text(cx: &mut TestAppContext) {
    let (view, cx) = thread(
        &["Look at ![old.png](tern-context://v1/image/image_old)"],
        cx,
    );
    let chip = view.update(cx, |view, _| {
        view.held.attachments.begin("draft.txt", true).chip()
    });
    let draft = format!("My {chip} draft");
    input(&view, cx, &draft, 0);
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), format!("Look at old.png {chip}"));
    assert_eq!(
        view.read_with(cx, |view, _| view.held.attachments.items().len()),
        1
    );
    cx.simulate_keystrokes("down");
    assert_eq!(value(&view, cx), draft);
}

#[gpui_kit::test]
fn switching_threads_keeps_the_draft_while_only_browsing(cx: &mut TestAppContext) {
    let (view, cx) = thread(&["Prior prompt"], cx);
    input(&view, cx, "My draft", 0);
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), "Prior prompt");
    let other = DraftPlace::Thread(ThreadId("other".into()));
    let left = view.update(cx, |view, cx| view.leave_place(Some(other), cx));
    let (from, draft) = left.unwrap();
    let history = DraftPlace::Thread(ThreadId("history".into()));
    assert_eq!((from, draft.text.as_str()), (Some(history), "My draft"));
}
