use gpui_kit::{
    Entity, EntityInputHandler as _, Focusable as _, TestAppContext, VisualTestContext, point, px,
    size,
};
use serde_json::{Value, json};
use tern_protocol::ids::{RunId, ThreadId};
use tern_protocol::thread::{RunStatus, ThreadStreamItem};

use super::{Row, ThreadView};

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
        view.open(Some(thread.clone()), cx);
        view.apply(&thread, snapshot, cx);
    });
    cx.run_until_parked();
    (view, cx)
}

#[gpui_kit::test]
fn long_queued_rows_follow_the_tail_and_leave_room_to_read_history(cx: &mut TestAppContext) {
    let (view, cx) = thread(cx, history(28), 4);
    let (scroller, footer) = view.read_with(cx, |view, _| {
        assert!(matches!(view.rows.last(), Some(Row::Queue)));
        (view.scroller.clone(), view.rows.len() - 1)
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
        assert_eq!(
            view.queued_edit.as_ref().unwrap().run,
            RunId("run-3".into())
        );
        assert!(view.composer.focus_handle(cx).is_focused(window));
    });
    cx.run_until_parked();
    scroller.read_with(cx, |state, _| {
        assert!(!state.is_following_tail());
        assert_eq!(state.logical_scroll_top().item_ix, 0);
    });
}

#[gpui_kit::test]
fn alternate_send_waits_for_ime_composition(cx: &mut TestAppContext) {
    let (view, cx) = thread(cx, Vec::new(), 1);
    view.update_in(cx, |view, window, cx| {
        view.thread.projection.as_mut().unwrap().runs[0].status = RunStatus::Running;
        assert!(view.thread.run_under_way());
        view.focus_composer(window, cx);
        view.composer.update(cx, |composer, cx| {
            composer.replace_and_mark_text_in_range(None, "한", Some(1..1), window, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.dispatch_action(Box::new(crate::SendAlternate), cx));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.composer.read(cx).value().to_string(), "한");
    });

    view.update_in(cx, |view, window, cx| {
        view.composer.update(cx, |composer, cx| {
            composer.unmark_text(window, cx);
        });
    });
    cx.update(|window, cx| window.dispatch_action(Box::new(crate::SendAlternate), cx));
    view.read_with(cx, |view, cx| {
        assert!(view.composer.read(cx).value().to_string().is_empty());
    });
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
    let scroller = view.read_with(cx, |view, _| view.scroller.clone());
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
