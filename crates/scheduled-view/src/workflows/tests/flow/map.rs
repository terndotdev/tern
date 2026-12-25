//! The map of a flow that shows in part.

use super::*;

/// The map's card, what it is drawn on, and the frame around what is in view.
const CARD: &str = "workflow-flow-map";
const PICTURE: &str = "workflow-map-picture";
const SEEN: &str = "workflow-map-seen";

/// How large the flow of [`JOINED`] is with its padding, of four steps in a row
/// and two rows, and how much of that it is on its map.
const FULL: [f32; 2] = [956., 236.];
const ON_MAP: f32 = 0.14;

impl Shown<'_> {
    /// Checks that the map has its frame around what shows of the flow of
    /// [`JOINED`].
    fn check_map(&mut self, after: &str) {
        let first = self.place(JOINED[0]);
        let (shows, picture, seen) = (self.place(FRAME), self.place(PICTURE), self.place(SEEN));
        let scale = first.size.width / px(200.);
        let start = first.origin - point(px(18.) * scale, px(18.) * scale);
        // The flow is in the middle of the picture.
        let on = picture.center() - point(px(FULL[0] / 2.) * ON_MAP, px(FULL[1] / 2.) * ON_MAP);
        let across = |edge: Pixels| {
            let on = on.x + (edge - start.x) / scale * ON_MAP;
            on.max(picture.left()).min(picture.right())
        };
        let down = |edge: Pixels| {
            let on = on.y + (edge - start.y) / scale * ON_MAP;
            on.max(picture.top()).min(picture.bottom())
        };
        for (seen, expected) in [
            (seen.left(), across(shows.left())),
            (seen.right(), across(shows.right())),
            (seen.top(), down(shows.top())),
            (seen.bottom(), down(shows.bottom())),
        ] {
            // The frame is drawn 2px around it, on whole pixels.
            assert!(
                (seen - expected).abs() <= px(3.),
                "{after}: {seen} for {expected}"
            );
        }
    }

    /// Moves the pointer to `to` with the left button down, or not.
    fn move_to(&mut self, to: Point<Pixels>, down: bool) {
        let button = down.then_some(MouseButton::Left);
        self.cx
            .simulate_mouse_move(to, button, Modifiers::default());
        self.draw();
    }
}

#[gpui_kit::test]
fn a_flow_has_a_map_while_only_a_part_of_it_shows(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1600., "run-10", cx);
    shown.resize(1600., 900.);
    assert!(!shown.shows(CARD), "all of it shows");

    shown.resize(1000., 900.);
    assert!(shown.shows(CARD));
    let flow = shown.place("workflow-flow");
    shown.click("workflow-zoom-whole");
    assert!(!shown.shows(CARD), "all of it shows now");
    assert_eq!(shown.place("workflow-flow"), flow);
    shown.click("workflow-zoom-reset");
    assert!(shown.shows(CARD));

    // It takes a part of the frame, and goes where that is too small for it.
    for (width, height, has_map) in [
        (800., 900., true),
        (420., 900., true),
        (200., 900., false),
        (1000., 400., true),
        (1000., 260., false),
    ] {
        shown.resize(width, height);
        assert_eq!(shown.shows(CARD), has_map, "{width} by {height}");
        if has_map {
            let (card, frame) = (shown.place(CARD), shown.place(FRAME));
            let corner = frame.bottom_right() - point(px(12.), px(12.));
            assert_eq!(card.bottom_right(), corner, "{width} by {height}");
            assert_eq!(card.intersect(&frame), card, "{width} by {height}");
            assert!(card.size.width < frame.size.width * 0.6, "{width}");
        }
    }
}

#[gpui_kit::test]
fn the_map_covers_no_step_that_the_user_goes_to(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    // Both rows are over it as the flow opens.
    shown.resize(1000., 900.);
    for step in JOINED {
        let (step, card) = (shown.place(step), shown.place(CARD));
        assert!(step.bottom() <= card.top(), "{step:?} under {card:?}");
    }
    // Where they do not, each step comes in beside or over it.
    shown.resize(1000., 400.);
    shown.arrive_at("first-setup");
    for name in JOINED {
        assert!(shown.in_view(name), "{name}");
        let (step, card) = (shown.place(name), shown.place(CARD));
        assert!(!step.intersects(&card), "{name}: {step:?} under {card:?}");
        shown.press("down");
    }
}

#[gpui_kit::test]
fn the_wheel_moves_the_flow_from_over_its_map_too(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    shown.resize(1000., 900.);
    shown.arrive_at("first-setup");
    let before = shown.place(JOINED[0]);
    let position = shown.place(CARD).center();
    shown.cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(-50.), px(0.))),
        ..Default::default()
    });
    shown.draw();
    assert_eq!(shown.place(JOINED[0]).left(), before.left() - px(50.));
}

#[gpui_kit::test]
fn the_map_tells_what_shows_however_the_flow_moves(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    // Too low for both rows over the map.
    shown.resize(1000., 400.);
    shown.arrive_at("first-setup");
    shown.check_map("as it opens");
    shown.press("down");
    shown.check_map("the keyboard");
    shown.turn_wheel(-70., 0., Modifiers::default());
    shown.check_map("the wheel across");
    shown.turn_wheel(0., -25., Modifiers::default());
    shown.check_map("the wheel down");
    shown.turn_wheel(0., 40., Modifiers::control());
    shown.check_map("the wheel with Control");
    shown.turn_wheel(0., -65., Modifiers::control());
    shown.check_map("smaller again");
    shown.resize(800., 700.);
    shown.check_map("another size of the page");
    shown.click("workflow-zoom-in");
    shown.check_map("the button");
}

#[gpui_kit::test]
fn a_press_on_the_map_moves_the_flow_there(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    shown.resize(1000., 900.);
    for _ in 0..3 {
        shown.click("workflow-zoom-in");
    }
    let page = shown.place("workflow-run-title");
    let map = shown.place(PICTURE);
    let (left, no_keys) = (MouseButton::Left, Modifiers::default());

    // The last step is at the end of the map.
    let end = point(map.right() - px(2.), map.center().y);
    shown.cx.simulate_click(end, no_keys);
    shown.draw();
    assert!(shown.in_view("workflow-step-comparison"));
    shown.check_map("a click");

    // Held, the flow follows the pointer, also past the map.
    let start = point(map.left() + px(2.), map.center().y);
    shown.cx.simulate_mouse_down(start, left, no_keys);
    shown.draw();
    let first = shown.place(JOINED[0]);
    let middle = point(map.center().x, map.bottom() + px(80.));
    shown.move_to(middle, true);
    assert!(shown.place(JOINED[0]).left() < first.left());
    shown.check_map("a drag");
    let shows = shown.place(FRAME);
    let halfway = shown.place(JOINED[0]).left() + px(460. * 2.);
    assert!((halfway - shows.center().x).abs() < px(12.), "{halfway}");

    // Let go of, it stays.
    let moved = shown.places();
    shown.cx.simulate_mouse_up(middle, left, no_keys);
    shown.draw();
    shown.move_to(end, false);
    assert_eq!(shown.places(), moved);
    // Also when the window did not hear of it.
    shown.cx.simulate_mouse_down(map.center(), left, no_keys);
    shown.draw();
    let moved = shown.places();
    shown.move_to(start, false);
    shown.move_to(end, true);
    assert_eq!(shown.places(), moved);

    // Nothing was picked, and the page did not move.
    assert_eq!(shown.picked(), None);
    assert_eq!(shown.place("workflow-run-title"), page);
}
