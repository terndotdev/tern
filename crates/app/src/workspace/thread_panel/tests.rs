//! The conversation under and beside the pinned card.

use gpui_kit::base::TextSelection;
use gpui_kit::{
    Bounds, Entity, Modifiers, MouseButton, Pixels, Point, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, point, px, size,
};
use tern_protocol::ids::ThreadId;
use tern_ui::scroller::ScrollerState;

use crate::workspace::Workspace;
use crate::workspace::test_support::{self, answer, open_window};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
}

/// `count` answers of thirty paragraphs, each long enough to wrap.
fn answers(count: usize) -> Vec<String> {
    let paragraph = "A paragraph that wraps in a narrow column. ".repeat(6) + "\n\n";
    vec![paragraph.repeat(30); count]
}

/// A window on a thread that scrolls, and its list.
fn open_thread(
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    Entity<ScrollerState>,
    &mut VisualTestContext,
) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1300.), px(900.)));
    let scroller = workspace.update(cx, |this, cx| {
        this.select(Some(ThreadId("a".into())), cx);
        answer(this, "a", &answers(5), cx);
        this.thread_view.read(cx).scroller().clone()
    });
    for _ in 0..3 {
        draw(cx);
    }
    (workspace, scroller, cx)
}

fn pin(workspace: &Entity<Workspace>, pinned: bool, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| {
        this.set_thread_panel_open(true, cx);
        this.set_thread_panel_pinned(pinned, cx);
        assert_eq!(this.thread_panel_pinned_here(cx), pinned);
    });
    for _ in 0..3 {
        draw(cx);
    }
}

/// Where the scrollbar, the pane and the composer are.
fn places(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> [Bounds<Pixels>; 3] {
    let strip = cx.debug_bounds("scrollbar-strip").unwrap();
    let (pane, composer) = workspace.read_with(cx, |this, cx| {
        let composer = this.thread_view.read(cx).composer_cell();
        (this.thread_panel_area.get(), composer.get())
    });
    [strip, pane, composer]
}

fn wheel(at: Point<Pixels>, distance: f32, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(distance))),
        ..Default::default()
    });
    draw(cx);
}

fn drag(from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext) {
    let none = Modifiers::default();
    cx.simulate_mouse_move(from, None, none);
    cx.simulate_mouse_down(from, MouseButton::Left, none);
    cx.simulate_mouse_move(to, Some(MouseButton::Left), none);
    cx.simulate_mouse_up(to, MouseButton::Left, none);
    draw(cx);
}

#[test]
fn the_pinned_card_leaves_the_scrollbar_at_the_panes_edge() {
    run("the_scrollbar_at_the_edge_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn the_scrollbar_at_the_edge_in_scratch(cx: &mut TestAppContext) {
    let (workspace, scroller, cx) = open_thread(cx);
    let row_width = |cx: &mut VisualTestContext| scroller.read_with(cx, |s, _| s.row_width());
    let top = |cx: &mut VisualTestContext| {
        let top = scroller.read_with(cx, |state, _| state.logical_scroll_top());
        (top.item_ix, top.offset_in_item)
    };
    let [strip, pane, composer] = places(&workspace, cx);
    assert_eq!(strip.right(), pane.right());
    assert_eq!(row_width(cx), pane.size.width - px(48.));

    pin(&workspace, true, cx);
    let [beside_card, _, narrower] = places(&workspace, cx);
    assert_eq!(beside_card, strip);
    // The rows and the composer keep clear of the card and share a column.
    assert_eq!(row_width(cx), pane.size.width - px(312. + 48.));
    assert_eq!(narrower.center().x, composer.center().x - px(156.));

    // The card takes the pointer, on its header and at its right end, which
    // the track goes on under.
    let before = top(cx);
    let header = pane.top_right() + point(px(-200.), px(30.));
    let end = point(strip.left() + px(2.), header.y);
    for at in [header, end] {
        wheel(at, 200., cx);
        drag(at, at + point(px(-40.), px(20.)), cx);
        assert_eq!(top(cx), before, "at {at:?}");
        assert_eq!(cx.update(TextSelection::selected_text), "");
    }
    // The text beside it is selected as ever.
    let text = pane.origin + point(px(200.), px(200.));
    drag(text, text + point(px(200.), px(0.)), cx);
    assert_ne!(cx.update(TextSelection::selected_text), "");
    // The gap scrolls the conversation, by the wheel and by the thumb, which
    // is at the bottom of the track.
    wheel(point(strip.right() - px(6.), header.y), 200., cx);
    assert_ne!(top(cx), before);
    scroller.update(cx, |state, cx| state.scroll_to_end(cx));
    draw(cx);
    let thumb = strip.bottom_right() - point(px(6.), px(20.));
    drag(thumb, thumb - point(px(0.), px(300.)), cx);
    assert!(top(cx).0 < before.0);

    pin(&workspace, false, cx);
    assert_eq!(places(&workspace, cx), [strip, pane, composer]);
    assert_eq!(row_width(cx), pane.size.width - px(48.));
}

#[test]
fn pinning_the_card_keeps_the_readers_place() {
    run("the_readers_place_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn the_readers_place_in_scratch(cx: &mut TestAppContext) {
    let (workspace, scroller, cx) = open_thread(cx);
    // How far into its row the reader is, and which row.
    let place = |cx: &mut VisualTestContext| {
        scroller.read_with(cx, |state, _| {
            let top = state.logical_scroll_top();
            let height = state.item_bounds(top.item_ix).unwrap().size.height;
            (top.item_ix, top.offset_in_item / height)
        })
    };
    // More of the thread comes in the frame that draws the card or takes it.
    let grow = |count, cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| answer(this, "a", &answers(count), cx));
    };
    // At the end, the newest row stays in view.
    for (pinned, count) in [(true, 6), (false, 7)] {
        grow(count, cx);
        pin(&workspace, pinned, cx);
        scroller.read_with(cx, |state, _| {
            assert!(state.is_following_tail());
            assert_eq!(state.item_count(), count);
            let last = state.item_bounds(count - 1).unwrap();
            assert_eq!(last.bottom(), state.viewport().bottom());
        });
    }
    // In the middle of a long answer, the same part of it does.
    scroller.update(cx, |state, cx| {
        state.scroll_to_item(2, cx);
        state.scroll_by(px(700.), cx);
    });
    draw(cx);
    let before = place(cx);
    for (pinned, count) in [(true, 8), (false, 9)] {
        grow(count, cx);
        pin(&workspace, pinned, cx);
        let (row, part) = place(cx);
        assert_eq!(row, before.0);
        assert!((part - before.1).abs() < 0.01, "{part} from {}", before.1);
        assert!(!scroller.read_with(cx, |state, _| state.is_following_tail()));
    }
}
