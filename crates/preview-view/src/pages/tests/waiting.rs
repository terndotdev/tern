//! What a row shows until its page does.

use std::time::Duration;

use gpui_kit::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px};

use super::super::Load;
use super::settling::reach;
use super::{PAGE, View, asked, keep, pixels, window};

/// A window with the page `one`, still to be fetched.
fn fetching(cx: &mut TestAppContext) -> (Entity<View>, &mut VisualTestContext) {
    let (view, cx) = window(&["one"], cx);
    load(&view, Load::Loading, cx);
    (view, cx)
}

fn load(view: &Entity<View>, load: Load, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.pages.loads.insert("one".into(), load);
        cx.notify();
    });
    cx.run_until_parked();
}

fn wait(millis: u64, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(millis));
    cx.run_until_parked();
}

fn row(view: &Entity<View>, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    let bounds = view.read_with(cx, |view, cx| view.pages.scroller.read(cx).item_bounds(0));
    bounds.expect("the row is laid out")
}

/// Whether the row shows the outline, and the spinner in it.
fn shows(cx: &mut VisualTestContext) -> (bool, bool) {
    let mut shows = |mark| cx.debug_bounds(mark).is_some();
    (shows("page-outline"), shows("page-loading"))
}

#[gpui_kit::test]
fn a_page_says_it_is_on_its_way_only_once_it_takes_a_while(cx: &mut TestAppContext) {
    let (view, cx) = fetching(cx);
    let place = row(&view, cx);
    wait(199, cx);
    assert_eq!(shows(cx), (false, false));
    wait(1, cx);
    assert_eq!(shows(cx), (true, true));
    let outline = cx.debug_bounds("page-outline").unwrap();
    assert_eq!(outline.size, PAGE);
    // Fetched, it still waits for its picture.
    load(&view, Load::Ready("".into()), cx);
    assert_eq!(shows(cx), (true, true));
    keep(&view, "one", pixels(2, 2), cx);
    assert_eq!(shows(cx), (false, false));
    assert_eq!(row(&view, cx), place);
}

#[gpui_kit::test]
fn a_page_that_is_ready_shows_no_sign_of_loading(cx: &mut TestAppContext) {
    let (view, cx) = window(&["one"], cx);
    keep(&view, "one", pixels(2, 2), cx);
    wait(1_000, cx);
    assert_eq!(shows(cx), (false, false));
    // Nor while its picture stands in for it until its web view comes.
    reach(&view, true, cx);
    wait(1_000, cx);
    assert_eq!(shows(cx), (false, false));
}

#[gpui_kit::test]
fn a_page_that_gets_a_web_view_goes_on_waiting_as_it_was(cx: &mut TestAppContext) {
    let (view, cx) = fetching(cx);
    let place = row(&view, cx);
    wait(150, cx);
    let page = reach(&view, false, cx);
    wait(50, cx);
    assert_eq!(shows(cx), (true, true));
    assert_eq!(row(&view, cx), place);
    // A press on it goes through to the frame, which keeps it for the page.
    cx.simulate_click(place.center(), Modifiers::none());
    page.measure(300., cx);
    assert_eq!(shows(cx), (false, false));
    page.say(["ready".into()], cx);
    let calls = page.calls.take();
    assert!(calls.iter().any(|call| call.starts_with("Press")));
    assert_eq!(row(&view, cx), place);
}

#[gpui_kit::test]
fn a_page_that_did_not_load_keeps_its_outline_as_it_is_tried_again(cx: &mut TestAppContext) {
    let (view, cx) = fetching(cx);
    let place = row(&view, cx);
    load(&view, Load::Failed, cx);
    assert_eq!(shows(cx), (true, false));
    assert_eq!(row(&view, cx), place);
    asked(cx);
    // The button is under the words, which are in the middle with it.
    cx.simulate_click(
        place.center() + gpui_kit::point(px(0.), px(12.)),
        Modifiers::none(),
    );
    assert_eq!(asked(cx), ["one"]);
    assert_eq!(shows(cx), (true, true));
    assert_eq!(row(&view, cx), place);
}

#[gpui_kit::test]
fn a_page_taller_than_the_pane_has_its_spinner_in_view(cx: &mut TestAppContext) {
    let (view, cx) = fetching(cx);
    view.update(cx, |view, cx| {
        view.pages.page_resized(&"one".into(), 3_000., cx)
    });
    wait(200, cx);
    let viewport = view.read_with(cx, |view, cx| view.pages.scroller.read(cx).viewport());
    let spinner = cx.debug_bounds("page-loading").unwrap();
    assert!(viewport.contains(&spinner.origin) && viewport.contains(&spinner.bottom_right()));
}
