//! A trackpad over the message rail and its card.

use std::time::Duration;

use gpui_kit::{
    Context, Entity, Pixels, Point, ScrollDelta, ScrollEvent, ScrollSource, TestAppContext,
    TouchPhase, VisualTestContext, point, px,
};
use serde_json::json;
use tern_ui::scroller::ScrollerState;

use super::super::rail::gesture::{PAUSE, QUESTION};
use super::{
    STOPS, View, asked_for, lit, marks, older, rail_and_rows, reading, receive_with, turns,
    whole_rail,
};

/// The time between two events of a trackpad.
const FRAME: Duration = Duration::from_millis(8);
/// Over the marks of [`rail_and_rows`], and over the card they show.
const RAIL: Point<Pixels> = point(px(76.), px(250.));
const CARD: Point<Pixels> = point(px(200.), px(250.));
const TEXT: Point<Pixels> = point(px(600.), px(250.));

/// One event of a gesture, up when `distance` is positive.
fn event(at: Point<Pixels>, phase: TouchPhase, distance: Pixels, cx: &mut VisualTestContext) {
    slanted(at, phase, point(px(0.), distance), cx);
}

fn slanted(
    position: Point<Pixels>,
    touch_phase: TouchPhase,
    distance: Point<Pixels>,
    cx: &mut VisualTestContext,
) {
    cx.executor().advance_clock(FRAME);
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(distance),
        touch_phase,
        ..Default::default()
    });
    cx.run_until_parked();
}

/// Goes `questions` on without a word on where the gesture starts or ends, as
/// on Wayland. Up when negative.
fn drag(at: Point<Pixels>, questions: isize, cx: &mut VisualTestContext) {
    for _ in 0..questions.abs() * 8 {
        let distance = QUESTION / -8. * questions.signum() as f32;
        event(at, TouchPhase::Moved, distance, cx);
    }
}

fn wait(time: Duration, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(time);
    cx.run_until_parked();
}

fn point_at(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(position, None, Default::default());
    cx.run_until_parked();
}

fn scroll(
    view: &Entity<View>,
    cx: &mut VisualTestContext,
    to: impl FnOnce(&mut ScrollerState, &mut Context<ScrollerState>),
) {
    view.update(cx, |view, cx| {
        view.conversation.scroller.update(cx, to);
        cx.notify();
    });
    cx.run_until_parked();
}

/// The row at the top of the conversation, and how far into it the reader is.
fn top(view: &Entity<View>, cx: &mut VisualTestContext) -> (usize, Pixels) {
    view.read_with(cx, |view, cx| {
        let top = view.conversation.scroller.read(cx).logical_scroll_top();
        (top.item_ix, top.offset_in_item)
    })
}

/// Whether the card shows question `n`.
fn shows(n: usize, cx: &mut VisualTestContext) -> bool {
    // `debug_bounds` takes names that live as long as the program.
    cx.debug_bounds(format!("preview-q{n}").leak()).is_some()
}

/// A view of 40 questions, each alone at the top of the conversation, with
/// the reader at `question` and the pointer at `position`.
fn forty(
    question: usize,
    position: Point<Pixels>,
    cx: &mut TestAppContext,
) -> (Entity<View>, &mut VisualTestContext) {
    let (view, cx) = rail_and_rows(40, cx);
    scroll(&view, cx, |state, cx| {
        state.scroll_to_item(question, cx);
    });
    // The card shows once the pointer was over the marks.
    point_at(RAIL, cx);
    point_at(position, cx);
    (view, cx)
}

#[gpui_kit::test]
fn a_gesture_steps_through_the_questions_and_its_momentum_moves_nothing(cx: &mut TestAppContext) {
    for position in [RAIL, CARD] {
        let (view, cx) = forty(20, position, cx);
        event(position, TouchPhase::Started, px(0.), cx);
        assert_eq!(top(&view, cx), (20, px(0.)));
        for moved in 1..=40 {
            event(position, TouchPhase::Moved, QUESTION / 8., cx);
            // The conversation and the card go together.
            let question = 20 - moved / 8;
            assert_eq!(top(&view, cx), (question, px(0.)), "after {moved}");
            assert!(moved < 8 || shows(question, cx), "after {moved}");
        }
        event(position, TouchPhase::Ended, px(0.), cx);
        for left in [400., 300., 200., 100., 60., 30., 10.] {
            event(position, TouchPhase::Moved, px(left), cx);
        }
        // Not over the text either, wherever the pointer goes meanwhile.
        point_at(TEXT, cx);
        event(TEXT, TouchPhase::Moved, px(200.), cx);
        assert_eq!(top(&view, cx), (15, px(0.)));

        point_at(RAIL, cx);
        point_at(position, cx);
        event(position, TouchPhase::Started, px(0.), cx);
        drag(position, 2, cx);
        assert_eq!(top(&view, cx), (17, px(0.)));
        assert!(shows(17, cx));
    }
}

#[gpui_kit::test]
fn a_flick_moves_a_few_questions_and_none_of_its_events_more_than_one(cx: &mut TestAppContext) {
    let (view, cx) = forty(39, RAIL, cx);
    // Whether word comes of the start, of the fingers that left, and of the
    // end of the momentum after them.
    for (system, starts, left, ends) in [
        ("Windows", true, false, true),
        ("Wayland", false, false, false),
        ("macOS", true, true, false),
        ("a mouse on macOS", false, false, false),
    ] {
        wait(PAUSE, cx);
        scroll(&view, cx, |state, cx| {
            state.scroll_to_item(39, cx);
        });
        let mut at = 39;
        let mut one = |phase, distance, cx: &mut VisualTestContext| {
            event(RAIL, phase, px(distance), cx);
            let now = top(&view, cx).0;
            assert!(at - now <= 1, "{system}: {distance}px moved too far");
            at = now;
        };
        // 400px under the fingers, and 1,200px of momentum.
        if starts {
            one(TouchPhase::Started, 0., cx);
        }
        for distance in [
            10., 20., 30., 40., 45., 45., 45., 40., 35., 30., 25., 20., 15.,
        ] {
            one(TouchPhase::Moved, distance, cx);
        }
        if left {
            one(TouchPhase::Ended, 0., cx);
        }
        for frame in 0..300 {
            one(TouchPhase::Moved, 20. * 0.9835_f32.powi(frame), cx);
        }
        if ends {
            one(TouchPhase::Ended, 0., cx);
        }
        assert!(shows(at, cx), "{system}");
        assert!((2..=6).contains(&(39 - at)), "{system}: {}", 39 - at);
    }
}

#[gpui_kit::test]
fn turning_around_counts_from_there_and_sideways_counts_for_nothing(cx: &mut TestAppContext) {
    let (view, cx) = forty(20, RAIL, cx);
    drag(RAIL, -2, cx);
    assert_eq!(top(&view, cx).0, 18);
    // Most of the way to another question, and back by one.
    event(RAIL, TouchPhase::Moved, QUESTION * 0.9, cx);
    drag(RAIL, 1, cx);
    assert_eq!(top(&view, cx).0, 19);
    assert!(shows(19, cx));

    wait(PAUSE, cx);
    for _ in 0..40 {
        let slant = point(QUESTION / 4., QUESTION / 8.);
        slanted(RAIL, TouchPhase::Moved, slant, cx);
    }
    assert_eq!(top(&view, cx).0, 19);
}

#[gpui_kit::test]
fn a_gesture_that_began_over_the_text_goes_on_there(cx: &mut TestAppContext) {
    let (view, cx) = forty(20, TEXT, cx);
    event(TEXT, TouchPhase::Started, px(0.), cx);
    event(TEXT, TouchPhase::Moved, px(-100.), cx);
    event(TEXT, TouchPhase::Ended, px(0.), cx);
    // The pointer comes to the marks while the momentum goes on.
    point_at(RAIL, cx);
    for _ in 0..4 {
        event(RAIL, TouchPhase::Moved, px(-80.), cx);
    }
    assert_eq!(top(&view, cx), (20, px(420.)));
    // A gesture without phases is another one after a pause.
    wait(PAUSE, cx);
    drag(RAIL, 1, cx);
    assert_eq!(top(&view, cx), (21, px(0.)));
}

#[gpui_kit::test]
fn a_finger_on_a_touchscreen_moves_the_conversation_with_it(cx: &mut TestAppContext) {
    let (view, cx) = forty(20, RAIL, cx);
    cx.simulate_event(ScrollEvent {
        position: RAIL,
        delta: ScrollDelta::Pixels(point(px(0.), px(-150.))),
        source: ScrollSource::Touch,
        ..Default::default()
    });
    cx.run_until_parked();
    assert_eq!(top(&view, cx), (20, px(150.)));
}

#[gpui_kit::test]
fn a_card_that_gets_lower_under_the_pointer_keeps_the_gesture(cx: &mut TestAppContext) {
    let (view, cx) = whole_rail(8, 0, cx);
    // Only the answer of question 5 has three lines.
    let long = "A line that fills the card. ".repeat(6);
    let mut rows = turns(0..8);
    rows[11]["item"]["text"] = json!(long);
    receive_with(&view, rows, None, None, cx);
    scroll(&view, cx, |state, cx| {
        state.scroll_to_item(10, cx);
    });
    let mark = marks(cx)[5].center();
    point_at(mark, cx);
    let card = cx.debug_bounds("preview-q5").unwrap();
    let edge = point(px(200.), card.bottom() - px(4.));
    point_at(edge, cx);
    drag(edge, -1, cx);
    let card = cx.debug_bounds("preview-q4").unwrap();
    assert!(!card.contains(&edge));
    drag(edge, -2, cx);
    assert!(shows(2, cx));
    assert_eq!(reading(&view, cx), ("q2".into(), px(0.)));
}

#[gpui_kit::test]
fn the_pages_up_to_a_question_load_once_the_gesture_to_it_has_paused(cx: &mut TestAppContext) {
    let (view, cx) = whole_rail(30, 25, cx);
    scroll(&view, cx, |state, cx| {
        state.scroll_to_item(4, cx);
    });
    let (place, at_first) = (reading(&view, cx), lit(cx));
    assert_eq!(place, ("q27".into(), px(0.)));
    let mark = marks(cx)[27].center();
    point_at(mark, cx);
    // Two of them are loaded. Over the others only the card goes on.
    drag(mark, -12, cx);
    assert!(shows(15, cx));
    assert_eq!(reading(&view, cx), ("q25".into(), px(0.)));
    let first_loaded = lit(cx);
    assert!(first_loaded.0 < at_first.0);
    // The fingers hardly move, but the gesture still goes on.
    for _ in 0..8 {
        wait(PAUSE / 2, cx);
        event(mark, TouchPhase::Moved, px(-1.), cx);
    }
    assert!(shows(15, cx));
    assert!(asked_for(&view, cx).is_empty());
    wait(PAUSE, cx);
    assert_eq!(asked_for(&view, cx), ["c1"]);

    // It goes on from there while the page is on its way, which then brings
    // no other until it pauses again.
    drag(mark, -5, cx);
    older(&view, "c1", Ok((turns(20..25), Some("c2"))), cx);
    assert_eq!(asked_for(&view, cx), ["c1"]);
    assert_eq!(
        (reading(&view, cx).0, lit(cx)),
        ("q25".into(), first_loaded)
    );
    drag(mark, 2, cx);
    wait(PAUSE, cx);
    assert_eq!(asked_for(&view, cx), ["c1", "c2"]);
    older(&view, "c2", Ok((turns(10..20), Some("c3"))), cx);
    assert_eq!(reading(&view, cx), ("q12".into(), px(0.)));
    assert!(shows(12, cx));
    assert_eq!(asked_for(&view, cx), ["c1", "c2"]);
}

#[gpui_kit::test]
fn a_gesture_back_to_a_loaded_question_asks_for_no_page(cx: &mut TestAppContext) {
    let (view, cx) = whole_rail(30, 25, cx);
    let mark = marks(cx)[27].center();
    point_at(mark, cx);
    scroll(&view, cx, |state, cx| {
        state.scroll_to_item(0, cx);
    });
    drag(mark, -3, cx);
    assert!(shows(22, cx));
    drag(mark, 4, cx);
    wait(PAUSE, cx);
    assert!(asked_for(&view, cx).is_empty());
    assert!(shows(26, cx));
    assert_eq!(reading(&view, cx), ("q26".into(), px(0.)));
}

#[gpui_kit::test]
fn a_page_that_brings_the_question_a_gesture_is_at_goes_there(cx: &mut TestAppContext) {
    let (view, cx) = whole_rail(30, 25, cx);
    let mark = marks(cx)[27].center();
    point_at(mark, cx);
    scroll(&view, cx, |state, cx| {
        state.scroll_to_item(0, cx);
    });
    view.update(cx, super::super::load_older);
    drag(mark, -3, cx);
    older(&view, "c1", Ok((turns(15..25), Some("c2"))), cx);
    assert_eq!(reading(&view, cx), ("q22".into(), px(0.)));
    wait(PAUSE, cx);
    assert_eq!(asked_for(&view, cx), ["c1"]);
}

#[gpui_kit::test]
fn what_stops_the_way_to_a_question_stops_that_of_a_gesture(cx: &mut TestAppContext) {
    for (name, stop, _) in STOPS {
        let (view, cx) = whole_rail(30, 25, cx);
        let mark = marks(cx)[27].center();
        point_at(mark, cx);
        drag(mark, -8, cx);
        assert!(shows(20, cx), "{name}");
        view.update(cx, |view, cx| {
            stop(view, cx);
            cx.notify();
        });
        wait(PAUSE, cx);
        assert!(asked_for(&view, cx).is_empty(), "{name}");
    }
}
