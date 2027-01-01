use gpui_kit::{
    Entity, EntityInputHandler as _, Focusable as _, TestAppContext, VisualTestContext, point, px,
    size,
};
use serde_json::{Value, json};
use tern_protocol::ids::ThreadId;
use tern_protocol::thread::{RunStatus, ThreadStreamItem};

use super::{Row, ThreadView};
use crate::state::DraftPlace;

fn history(count: usize) -> Vec<Value> {
    (0..count)
        .map(|position| {
            let id = format!("history-{position}");
            json!({
                "position": position,
                "visibility": "local",
                "sourceThreadId": "thread",
                "sourceItemId": id,
                "item": {
                    "id": id, "threadId": "thread", "ordinal": position,
                    "status": "completed", "type": "user_message",
                    "messageId": id, "inputIntent": "turn_start",
                    "text": format!("Earlier prompt {position}")
                }
            })
        })
        .collect()
}

fn thread(
    cx: &mut TestAppContext,
    history: Vec<Value>,
    queued: usize,
) -> (Entity<ThreadView>, &mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(ThreadView::new);
    cx.simulate_resize(size(px(720.), px(600.)));
    let runs: Vec<_> = (0..queued)
        .map(|index| {
            json!({
                "id": format!("run-{index}"), "ordinal": index, "status": "queued",
                "userMessageId": format!("message-{index}"), "queueHeld": true
            })
        })
        .collect();
    let messages: Vec<_> = (0..queued).map(|index| json!({
        "id": format!("message-{index}"), "runId": format!("run-{index}"), "role": "user",
        "text": format!("Queued prompt {index}\n{}", "An extended paragraph for the queued task.\n".repeat(18))
    })).collect();
    let snapshot: ThreadStreamItem = serde_json::from_value(json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": "thread" },
            "runs": runs, "messages": messages, "visibleTurnItems": history,
            "attempts": [], "runtimeRequests": [], "turnItems": []
        }
    }))
    .unwrap();
    view.update(cx, |view, cx| {
        let thread = ThreadId("thread".into());
        view.go(Some(thread.clone()), cx);
        view.apply(&thread, snapshot, cx);
    });
    cx.run_until_parked();
    (view, cx)
}

#[gpui_kit::test]
fn long_queued_rows_follow_the_tail_and_leave_room_to_read_history(cx: &mut TestAppContext) {
    let (view, cx) = thread(cx, history(28), 4);
    let (scroller, footer) = view.read_with(cx, |view, _| {
        assert!(matches!(view.conversation.rows().last(), Some(Row::Queue)));
        (
            view.conversation.scroller().clone(),
            view.conversation.rows().len() - 1,
        )
    });
    scroller.read_with(cx, |state, _| {
        assert!(state.is_following_tail());
        assert_eq!(state.item_count(), footer + 1);
        let queue = state.item_bounds(footer).unwrap();
        let viewport = state.viewport();
        assert!(queue.size.height > viewport.size.height);
        assert!(viewport.size.height > px(400.));
        assert_eq!(queue.bottom(), viewport.bottom());
    });
    scroller.update(cx, |state, cx| {
        state.scroll_to_item(0, cx);
    });
    cx.run_until_parked();
    scroller.read_with(cx, |state, _| {
        assert!(!state.is_following_tail());
        assert_eq!(state.logical_scroll_top().item_ix, 0);
        assert!(state.item_bounds(0).is_some());
    });

    // The composer shortcut can still edit a queued item while reading
    // history, without turning tail-following back on.
    view.update_in(cx, |view, window, cx| {
        view.edit_last_queued(&crate::EditQueued, window, cx);
        assert!(view.held.field.focus_handle(cx).is_focused(window));
    });
    cx.run_until_parked();
    scroller.read_with(cx, |state, _| {
        assert!(!state.is_following_tail());
        assert_eq!(state.logical_scroll_top().item_ix, 0);
    });
}

#[gpui_kit::test]
fn alternate_send_takes_marked_hangul_and_confirms_other_marked_text(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;

    use tern_composer::attachments;
    use tern_composer::dispatch::FollowUp;
    use tern_protocol::command::{Command, DispatchMode};

    let (view, cx) = thread(cx, Vec::new(), 1);
    cx.update(|_, cx| {
        cx.set_global(crate::prefs::Prefs {
            follow_up: FollowUp::Steer,
            ..Default::default()
        });
        crate::keymap::apply(cx);
    });
    let sent = Rc::new(RefCell::new(Vec::new()));
    view.update(cx, |view, cx| {
        view.conversation.thread.projection.as_mut().unwrap().runs[0].status = RunStatus::Running;
        assert!(view.conversation.thread.run_under_way());
        let place = DraftPlace::Thread(ThreadId("thread".into()));
        view.leave_place(Some(place), cx);
        let sent = sent.clone();
        cx.subscribe_self(move |_, event: &super::super::ThreadViewEvent, _| {
            if let super::super::ThreadViewEvent::Send(
                Command::MessageDispatch {
                    text,
                    dispatch_mode,
                    ..
                },
                attached,
            ) = event
            {
                sent.borrow_mut()
                    .push((text.clone(), *dispatch_mode, attached.len()));
            }
        })
        .detach();
    });
    let compose = |text: &str, cx: &mut VisualTestContext| {
        view.update_in(cx, |view, window, cx| {
            view.focus_composer(window, cx);
            view.held.field.update(cx, |composer, cx| {
                composer.replace_and_mark_text_in_range(None, text, None, window, cx);
            });
        });
        cx.run_until_parked();
    };
    let press = |cx: &mut VisualTestContext| {
        cx.simulate_keystrokes(crate::keymap::primary_key!("enter"));
        view.read_with(cx, |view, cx| view.held.field.read(cx).value().to_string())
    };
    let queued = |text: &str| [(text.to_owned(), DispatchMode::QueueAfterActive, 0)];

    compose("한", cx);
    assert_eq!(press(cx), "");
    assert_eq!(sent.take(), queued("한"));

    compose("変換", cx);
    assert_eq!(press(cx), "変換");
    assert!(sent.borrow().is_empty());
    assert_eq!(press(cx), "");
    assert_eq!(sent.take(), queued("変換"));

    // Composed over the chip of a file, it leaves the file behind.
    view.update_in(cx, |view, window, cx| {
        let attached = &mut view.held.attachments;
        let id = attached.begin("notes.md", true).id.clone();
        attached.finish(&id, attachments::attach("notes.md", b"# hi".to_vec()), None);
        let chip = attached.items()[0].chip();
        view.held.field.update(cx, |composer, cx| {
            composer.set_value(chip.clone(), window, cx);
            composer.set_selected_range(0..chip.len(), cx);
        });
    });
    compose("한", cx);
    assert_eq!(press(cx), "");
    assert_eq!(sent.take(), queued("한"));
}

#[gpui_kit::test]
fn a_long_server_message_can_expand_and_collapse_again(cx: &mut TestAppContext) {
    let mut history = history(2);
    let text = json!("Checks passed\nLinux passed\nmacOS passed\nReady for review");
    history[0]["item"]["text"] = text.clone();
    history[1]["item"]["text"] = text;
    history[1]["item"]["createdBy"] = json!("agent");
    history[1]["item"]["creationSource"] = json!("server");
    let (view, cx) = thread(cx, history, 0);
    let scroller = view.read_with(cx, |view, _| view.conversation.scroller().clone());
    let bounds = |cx: &mut VisualTestContext, index| {
        scroller.read_with(cx, |state, _| state.item_bounds(index).unwrap())
    };
    let click_header = |cx: &mut VisualTestContext| {
        let row = bounds(cx, 1);
        cx.simulate_click(
            point(row.right() - px(80.), row.top() + px(12.)),
            Default::default(),
        );
        cx.run_until_parked();
    };
    let user = bounds(cx, 0).size.height;
    let collapsed = bounds(cx, 1).size.height;
    assert!(user > collapsed);
    click_header(cx);
    assert!(bounds(cx, 1).size.height > user);
    click_header(cx);
    assert_eq!(bounds(cx, 1).size.height, collapsed);
    assert_eq!(bounds(cx, 0).size.height, user);
}

#[gpui_kit::test]
fn reassigning_alternate_send_frees_the_secondary_enter(cx: &mut TestAppContext) {
    use crate::prefs::Prefs;
    use crate::{ToggleModePicker, keymap};
    use std::{cell::RefCell, rc::Rc};
    use tern_composer::dispatch::FollowUp;
    use tern_protocol::command::{Command, DispatchMode};
    use tern_shortcuts_view::keybindings::Overrides;

    // Cmd+Enter on macOS and Ctrl+Enter on Linux, where the input component
    // also submits.
    let secondary = keymap::primary_key!("enter");
    let (view, cx) = thread(cx, Vec::new(), 1);
    let sent = Rc::new(RefCell::new(Vec::new()));
    view.update(cx, |view, cx| {
        view.conversation.thread.projection.as_mut().unwrap().runs[0].status = RunStatus::Running;
        let place = DraftPlace::Thread(ThreadId("thread".into()));
        view.leave_place(Some(place), cx);
        let sent = sent.clone();
        cx.subscribe_self(move |_, event: &super::super::ThreadViewEvent, _| {
            if let super::super::ThreadViewEvent::Send(
                Command::MessageDispatch { dispatch_mode, .. },
                ..,
            ) = event
            {
                sent.borrow_mut().push(*dispatch_mode);
            }
        })
        .detach();
    });
    let other_action = Rc::new(std::cell::Cell::new(0));
    cx.update(|_, cx| {
        let other_action = other_action.clone();
        cx.on_action(move |_: &ToggleModePicker, _| other_action.set(other_action.get() + 1));
    });
    for (saved, alternate, other_binding) in [
        (json!({}), Some(secondary), false),
        (
            json!({"composer.sendAlternate": "alt-enter"}),
            Some("alt-enter"),
            false,
        ),
        (json!({"composer.sendAlternate": null}), None, false),
        (json!({"composer.mode": secondary}), None, true),
    ] {
        cx.update(|_, cx| {
            cx.set_global(Prefs {
                follow_up: FollowUp::Steer,
                keybindings: Overrides::read(Some(&saved), keymap::commands()),
                ..Prefs::default()
            });
            keymap::apply(cx);
        });
        view.update_in(cx, |view, window, cx| {
            view.focus_composer(window, cx);
            view.held
                .field
                .update(cx, |editor, cx| editor.set_value("draft", window, cx));
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("shift-enter");
        view.read_with(cx, |view, cx| {
            assert!(view.held.field.read(cx).value().to_string().contains('\n'));
        });
        assert!(sent.borrow().is_empty());

        other_action.set(0);
        cx.simulate_keystrokes(secondary);
        if alternate == Some(secondary) {
            assert_eq!(sent.take(), [DispatchMode::QueueAfterActive]);
            continue;
        }
        assert!(sent.borrow().is_empty(), "{secondary} sent with {saved}");
        assert_eq!(other_action.get(), i32::from(other_binding));
        view.read_with(cx, |view, cx| {
            assert!(
                view.held
                    .field
                    .read(cx)
                    .value()
                    .to_string()
                    .contains("draft")
            );
        });
        if let Some(chord) = alternate {
            cx.simulate_keystrokes(chord);
            assert_eq!(sent.take(), [DispatchMode::QueueAfterActive]);
        } else {
            cx.simulate_keystrokes("enter");
            assert_eq!(sent.take(), [DispatchMode::StartImmediately]);
        }
    }
}
