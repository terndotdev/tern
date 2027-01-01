use gpui_kit::{
    Context, Entity, EntityInputHandler as _, Focusable as _, TestAppContext, VisualTestContext,
    Window, px, size,
};
use tern_composer_view::composer::Composer;
use tern_conversation::outbox::{Intent, Sent};
use tern_protocol::ids::{MessageId, ThreadId};

use super::super::testing::{record, show_sent};
use super::ThreadView;

fn thread<'a>(
    messages: &[&str],
    cx: &'a mut TestAppContext,
) -> (Entity<ThreadView>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(ThreadView::alone);
    cx.simulate_resize(size(px(900.), px(750.)));
    view.update(cx, |view, cx| {
        let thread = ThreadId("history".into());
        view.go(Some(thread.clone()), cx);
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
    record(&view, cx);
    input(&view, cx, "", 0);
    (view, cx)
}

fn input(view: &Entity<ThreadView>, cx: &mut VisualTestContext, text: &str, caret: usize) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.field(cx).update(cx, |composer, cx| {
                composer.set_value(
                    tern_composer_view::chips::with_mention_chips(text.to_owned()),
                    window,
                    cx,
                );
                composer.set_selected_range(caret..caret, cx);
            });
            view.field(cx).focus_handle(cx).focus(window, cx);
            cx.notify();
        })
    });
    cx.run_until_parked();
}

fn value(view: &Entity<ThreadView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.field(cx).read(cx).value().to_string())
}

fn caret(view: &Entity<ThreadView>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |view, cx| view.field(cx).read(cx).cursor())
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
        view.field(cx).read(cx).display_map().wrap_row_count() > 1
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
        for key in ["up", "down"] {
            cx.simulate_keystrokes(key);
            assert_eq!(value(&view, cx), trigger);
        }
    }
}

#[gpui_kit::test]
fn history_leaves_ime_preedit_in_the_composer(cx: &mut TestAppContext) {
    let (view, cx) = thread(&["Prior prompt"], cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.field(cx).update(cx, |composer, cx| {
                composer.replace_and_mark_text_in_range(None, "한", Some(1..1), window, cx);
            });
        })
    });
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), "한");
}

#[gpui_kit::test]
fn history_keeps_draft_attachments_and_recalls_only_old_text(cx: &mut TestAppContext) {
    let (view, cx) = thread(
        &["Look at ![old.png](tern-context://v1/image/image_old)"],
        cx,
    );
    let chip = view.update(cx, |view, cx| {
        view.with_files(cx, |files| files.begin("draft.txt", true).chip())
    });
    let draft = format!("My {chip} draft");
    input(&view, cx, &draft, 0);
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), format!("Look at old.png {chip}"));
    assert_eq!(
        view.read_with(cx, |view, cx| view
            .composer
            .read(cx)
            .attachments()
            .items()
            .len()),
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
    let composer = view.read_with(cx, |view, _| view.composer.clone());
    let left = composer.update(cx, |composer, cx| composer.leave(cx));
    assert_eq!(left.text, "My draft");
}

#[gpui_kit::test]
fn a_message_put_in_the_composer_goes_below_the_draft_while_only_browsing(cx: &mut TestAppContext) {
    type Puts = fn(&mut Composer, &mut Window, &mut Context<Composer>);
    let ways: [(&str, Puts); 2] = [
        ("of an issue", |composer, window, cx| {
            composer.fill("Another", window, cx)
        }),
        ("of a rewind", |composer, _, cx| {
            composer.put_back("Another", cx)
        }),
    ];
    let (view, cx) = thread(&["Prior prompt"], cx);
    let composer = view.read_with(cx, |view, _| view.composer.clone());
    for (name, puts) in ways {
        input(&view, cx, "My draft", 0);
        cx.simulate_keystrokes("up");
        assert_eq!(value(&view, cx), "Prior prompt");
        cx.update(|window, cx| {
            composer.update(cx, |composer, cx| {
                puts(composer, window, cx);
                // The second one finds the first before any render.
                puts(composer, window, cx);
            });
        });
        cx.run_until_parked();
        let all = match name {
            "of an issue" => "My draft\n\nAnother",
            _ => "My draft\n\nAnother\n\nAnother",
        };
        assert_eq!(value(&view, cx), all, "{name}");
        let left = composer.update(cx, |composer, cx| composer.leave(cx));
        assert_eq!(left.text, all, "{name}");
    }
}
