//! What the wheel, a drag and the keys do to the image on screen.

use gpui_kit::{Bounds, Modifiers, MouseButton, ScrollDelta, ScrollEvent};
use tern_conversation::image_viewer::{MAX_ZOOM, ZoomView};

use super::*;

/// Three lines up, a notch of the wheel on Windows and Linux.
const NOTCH: ScrollDelta = ScrollDelta::Lines(Point { x: 0., y: 3. });
const NOTCH_BACK: ScrollDelta = ScrollDelta::Lines(Point { x: 0., y: -3. });

/// How the image on screen is zoomed.
fn view_of(view: &Entity<View>, cx: &mut VisualTestContext) -> ZoomView {
    view.read_with(cx, |view, cx| {
        let (viewer, _) = view.viewer.as_ref().unwrap();
        viewer.read(cx).view.unwrap().1
    })
}

/// A window with the viewer open at an image, and where the image shows.
fn opened<'a>(
    folder: &TempDir,
    cx: &'a mut TestAppContext,
) -> (Entity<View>, &'a mut VisualTestContext) {
    let (view, cx) = window(cx);
    open(&view, &[file(folder, "a.png")], cx);
    assert!(!view_of(&view, cx).zoomed());
    (view, cx)
}

fn frame(view: &Entity<View>, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    view.read_with(cx, |view, cx| {
        let (viewer, _) = view.viewer.as_ref().unwrap();
        viewer.read(cx).frame.get()
    })
}

fn scroll(
    position: Point<Pixels>,
    delta: ScrollDelta,
    modifiers: Modifiers,
    cx: &mut VisualTestContext,
) {
    cx.simulate_event(ScrollEvent {
        position,
        delta,
        modifiers,
        ..Default::default()
    });
    cx.run_until_parked();
}

/// The spot of the image `at` is over, as a share of the image each way.
fn spot(view: &Entity<View>, at: Point<Pixels>, cx: &mut VisualTestContext) -> (f32, f32) {
    let (origin, zoom) = (frame(view, cx).origin, view_of(view, cx));
    let (content, scroll) = (zoom.content(), zoom.scroll());
    (
        (f32::from(at.x - origin.x) + scroll.0) / content.width,
        (f32::from(at.y - origin.y) + scroll.1) / content.height,
    )
}

#[gpui_kit::test]
fn the_wheel_zooms_at_the_pointer_with_control_and_without(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = opened(&folder, cx);
    // Larger than the room both ways, so what is under the pointer can stay
    // there. Until then the frame grows from its middle.
    cx.simulate_keystrokes("enter");
    let start = view_of(&view, cx);
    let at = frame(&view, cx).center() - point(px(90.), px(40.));
    let mut zooms = Vec::new();
    for modifiers in [Modifiers::none(), Modifiers::control()] {
        for _ in 0..3 {
            let before = spot(&view, at, cx);
            scroll(at, NOTCH, modifiers, cx);
            let after = spot(&view, at, cx);
            assert!(
                (before.0 - after.0).abs() < 0.005 && (before.1 - after.1).abs() < 0.005,
                "{before:?} went to {after:?}"
            );
        }
        zooms.push(view_of(&view, cx).zoom());
        for _ in 0..3 {
            scroll(at, NOTCH_BACK, modifiers, cx);
        }
        let back = view_of(&view, cx);
        assert!((back.zoom() - start.zoom()).abs() < 1e-3);
        cx.simulate_keystrokes("0 enter");
    }
    assert!(zooms[0] > 3. && zooms[0] < 5., "{zooms:?}");
    assert_eq!(zooms[0], zooms[1]);
}

#[gpui_kit::test]
fn the_wheel_stops_at_both_ends_of_the_zoom(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = opened(&folder, cx);
    let at = frame(&view, cx).center();
    scroll(at, NOTCH_BACK, Modifiers::none(), cx);
    assert!(!view_of(&view, cx).zoomed());
    for _ in 0..20 {
        scroll(at, NOTCH, Modifiers::none(), cx);
    }
    assert_eq!(view_of(&view, cx).zoom(), MAX_ZOOM);
}

#[gpui_kit::test]
fn a_scroll_never_pans(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = opened(&folder, cx);
    let at = frame(&view, cx).center();
    cx.simulate_keystrokes("enter");
    let before = view_of(&view, cx);
    assert!(before.zoomed());
    // Across, as two fingers or the wheel with Shift scroll.
    for across in [90., -90.] {
        let delta = ScrollDelta::Pixels(point(px(across), px(across / 9.)));
        scroll(at, delta, Modifiers::none(), cx);
        assert_eq!(view_of(&view, cx), before);
    }
    // Up and back down leaves the image where it was.
    for up in [50., -50.] {
        let delta = ScrollDelta::Pixels(point(px(0.), px(up)));
        scroll(at, delta, Modifiers::none(), cx);
        assert_ne!(view_of(&view, cx), before, "{up}");
        if up < 0. {
            let after = view_of(&view, cx);
            assert!((after.zoom() - before.zoom()).abs() < 1e-3);
            assert!((after.scroll().1 - before.scroll().1).abs() < 0.5);
        }
    }
}

#[gpui_kit::test]
fn the_wheel_zooms_beside_the_image_too(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = opened(&folder, cx);
    let shown = frame(&view, cx);
    let beside = point(shown.left() - px(8.), shown.center().y);
    scroll(beside, NOTCH, Modifiers::none(), cx);
    let zoomed = view_of(&view, cx);
    assert!(zoomed.zoomed());
    // At the edge nearest to it.
    assert_eq!(zoomed.scroll().0, 0.);
}

#[gpui_kit::test]
fn a_drag_and_the_arrow_keys_pan_a_zoomed_image(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = opened(&folder, cx);
    let at = frame(&view, cx).center();
    for _ in 0..5 {
        scroll(at, NOTCH, Modifiers::none(), cx);
    }
    let (before, none) = (view_of(&view, cx), Modifiers::none());
    let to = at - point(px(30.), px(20.));
    cx.simulate_mouse_down(at, MouseButton::Left, none);
    cx.simulate_mouse_move(to, Some(MouseButton::Left), none);
    cx.simulate_mouse_up(to, MouseButton::Left, none);
    let dragged = view_of(&view, cx);
    assert_eq!(dragged.zoom(), before.zoom());
    assert_eq!(dragged.scroll().0, before.scroll().0 + 30.);
    assert_eq!(dragged.scroll().1, before.scroll().1 + 20.);

    cx.simulate_keystrokes("right down");
    let keyed = view_of(&view, cx);
    assert_eq!(keyed.zoom(), before.zoom());
    assert!(keyed.scroll().0 > dragged.scroll().0);
    assert!(keyed.scroll().1 > dragged.scroll().1);
}

// The image jumped to where the drag had it before the wheel turned, and went
// back to its fit once the button came up.
#[gpui_kit::test]
fn the_wheel_turned_during_a_drag_leaves_the_image_where_it_is(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = opened(&folder, cx);
    let (at, none) = (frame(&view, cx).center(), Modifiers::none());
    for _ in 0..3 {
        scroll(at, NOTCH, none, cx);
    }
    cx.simulate_mouse_down(at, MouseButton::Left, none);
    for _ in 0..2 {
        scroll(at, NOTCH, none, cx);
    }
    let zoomed = view_of(&view, cx);
    cx.simulate_mouse_move(at, Some(MouseButton::Left), none);
    assert_eq!(view_of(&view, cx), zoomed);
    cx.simulate_mouse_up(at, MouseButton::Left, none);
    assert_eq!(view_of(&view, cx), zoomed);
}
