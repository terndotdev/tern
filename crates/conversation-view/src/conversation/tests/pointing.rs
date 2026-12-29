//! The pointer between the marks of the message rail and the card.

use std::time::Duration;

use gpui_kit::{
    Bounds, Entity, MouseMoveEvent, Pixels, PlatformInput, Point, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, point, px, size,
};
use serde_json::json;

use super::super::rail::GRACE;
use super::{View, marks, reading, receive_with, rest_on, turns, whole_rail};

/// The time between two moves of the pointer.
const FRAME: Duration = Duration::from_millis(8);

/// A view of ten questions, whose cards have one line of the answer, or three.
fn ten(long: bool, cx: &mut TestAppContext) -> (Entity<View>, &mut VisualTestContext) {
    let (view, cx) = whole_rail(10, 0, cx);
    let mut rows = turns(0..10);
    if long {
        for row in rows.iter_mut().skip(1).step_by(2) {
            row["item"]["text"] = json!("A line that fills the card. ".repeat(6));
        }
    }
    receive_with(&view, rows, None, None, cx);
    (view, cx)
}

/// Where the card shows, whichever question it is of.
fn card(cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    (0..10).find_map(|n| cx.debug_bounds(format!("preview-q{n}").leak()))
}

fn wait(time: Duration, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(time);
    cx.run_until_parked();
}

/// Moves the pointer in a straight line at `speed` pixels a second.
fn go(from: Point<Pixels>, to: Point<Pixels>, speed: f32, cx: &mut VisualTestContext) {
    let far = (to - from).magnitude() as f32;
    let moves = (far / (speed * FRAME.as_secs_f32())).ceil();
    for at in 1..=moves as usize {
        let position = from + (to - from) * (at as f32 / moves);
        cx.simulate_mouse_move(position, None, Default::default());
        wait(FRAME, cx);
    }
}

#[gpui_kit::test]
fn the_card_stays_for_a_pointer_that_goes_to_it(cx: &mut TestAppContext) {
    for long in [false, true] {
        let (_, cx) = ten(long, cx);
        let marks = marks(cx);
        // Just onto it, slowly too, and fast to its middle and its corners.
        let slow = [(2., 0.), (20., -0.9), (20., 0.9)].map(|to| (to, 40.));
        let steady = [(2., 0.), (20., -0.9), (150., 0.9)].map(|to| (to, 300.));
        let fast = [(20., 0.9), (150., -0.9), (300., 0.9)].map(|to| (to, 1500.));
        let leap = [(20., -0.9), (150., 0.), (300., -0.9)].map(|to| (to, 6000.));
        let ways = [slow, steady, fast, leap].concat();
        for from in [0, 1, 5, 9].map(|mark: usize| marks[mark].center()) {
            for ((x, y), speed) in &ways {
                cx.simulate_mouse_move(point(px(700.), px(20.)), None, Default::default());
                wait(GRACE, cx);
                assert_eq!(card(cx), None);
                rest_on(from, cx);
                let shown = card(cx).unwrap();
                let y = shown.center().y + shown.size.height / 2. * *y;
                let to = point(shown.left() + px(*x), y);
                go(from, to, *speed, cx);
                // And it stays while the pointer rests on it.
                wait(GRACE * 2, cx);
                let kept = card(cx).is_some_and(|card| card.contains(&to));
                assert!(kept, "{from:?} to {to:?} at {speed}px a second");
            }
        }
    }
}

#[gpui_kit::test]
fn the_border_of_the_card_is_part_of_it(cx: &mut TestAppContext) {
    let (view, cx) = ten(false, cx);
    let mark = marks(cx)[5].center();
    rest_on(mark, cx);
    let shown = card(cx).unwrap();
    let edges = [
        point(shown.left() + px(0.5), shown.center().y),
        point(shown.right() - px(0.5), shown.center().y),
        point(shown.center().x, shown.top() + px(0.5)),
        point(shown.center().x, shown.bottom() - px(0.5)),
    ];
    for edge in edges {
        cx.simulate_mouse_move(edge, None, Default::default());
        wait(GRACE * 2, cx);
        assert_eq!(card(cx), Some(shown), "{edge:?}");
    }
    cx.simulate_click(edges[0], Default::default());
    cx.run_until_parked();
    assert_eq!(reading(&view, cx), ("q5".into(), px(0.)));
    assert!(view.read_with(cx, |view, _| view.clicked.is_empty()));
}

#[gpui_kit::test]
fn the_card_goes_soon_after_the_pointer_left_it(cx: &mut TestAppContext) {
    let (_, cx) = ten(false, cx);
    let mark = marks(cx)[5].center();
    let marks_top = cx.debug_bounds("rail-marks").unwrap().top();
    rest_on(mark, cx);
    let shown = card(cx).unwrap();
    // To the text beside it, the room over it and the arrow over the marks.
    for left in [
        point(shown.right() + px(60.), shown.center().y),
        point(shown.center().x, shown.top() - px(10.)),
        point(mark.x, marks_top - px(10.)),
    ] {
        for from in [mark, shown.center()] {
            rest_on(mark, cx);
            cx.simulate_mouse_move(from, None, Default::default());
            cx.simulate_mouse_move(left, None, Default::default());
            wait(GRACE - FRAME, cx);
            assert!(card(cx).is_some(), "{from:?} to {left:?}");
            // One that comes nearer to the card is given that time once more.
            wait(GRACE + FRAME * 2, cx);
            assert!(card(cx).is_none(), "{from:?} to {left:?}");
        }
        // Back in time, it stays.
        rest_on(mark, cx);
        cx.simulate_mouse_move(left, None, Default::default());
        wait(GRACE / 2, cx);
        cx.simulate_mouse_move(shown.center(), None, Default::default());
        wait(GRACE * 3, cx);
        assert!(card(cx).is_some(), "back from {left:?}");
    }
}

#[gpui_kit::test]
fn a_card_that_moved_under_the_pointer_before_a_frame_was_drawn_stays(cx: &mut TestAppContext) {
    let (_, cx) = ten(false, cx);
    let marks = marks(cx);
    rest_on(marks[1].center(), cx);
    // Along the marks and on to the card of the last, within one frame.
    let to = point(px(150.), marks[8].center().y + px(20.));
    cx.update(|window, cx| {
        for position in [marks[8].center(), to] {
            let event = MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            };
            window.dispatch_event(PlatformInput::MouseMove(event), cx);
        }
    });
    wait(GRACE * 3, cx);
    assert!(card(cx).is_some_and(|card| card.contains(&to)));
}

#[gpui_kit::test]
fn the_room_around_a_low_card_is_the_conversations(cx: &mut TestAppContext) {
    let (view, cx) = ten(false, cx);
    let scroller = view.read_with(cx, |view, _| view.conversation.scroller.clone());
    scroller.update(cx, |state, cx| state.scroll_to_item(10, cx));
    let mark = marks(cx)[5].center();
    rest_on(mark, cx);
    let shown = card(cx).unwrap();
    let room = point(shown.center().x, shown.top() - px(10.));
    cx.simulate_mouse_move(shown.center(), None, Default::default());
    cx.simulate_mouse_move(room, None, Default::default());
    cx.run_until_parked();
    // While the card still shows.
    assert!(card(cx).is_some());
    cx.simulate_event(ScrollEvent {
        position: room,
        delta: ScrollDelta::Pixels(point(px(0.), px(30.))),
        ..Default::default()
    });
    cx.run_until_parked();
    let top = scroller.read_with(cx, |state, _| state.logical_scroll_top());
    assert_eq!((top.item_ix, top.offset_in_item), (9, px(120.)));
    cx.simulate_click(room, Default::default());
    assert_eq!(view.read_with(cx, |view, _| view.clicked.len()), 1);
}

#[gpui_kit::test]
fn a_card_fits_in_a_low_pane(cx: &mut TestAppContext) {
    let (_, cx) = ten(true, cx);
    cx.simulate_resize(size(px(800.), px(80.)));
    let mark = marks(cx)[0].center();
    rest_on(mark, cx);
    let shown = card(cx).unwrap();
    assert!(
        shown.top() >= px(0.) && shown.bottom() <= px(80.),
        "{shown:?}"
    );
}
