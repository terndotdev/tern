use std::time::Instant;

use gpui_kit::{Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, point, px, size};
use tern_protocol::ids::ThreadId;

use super::{OUTSIDE, Request, UnderWay, frame_drawn, moved};
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, answer, open_window};

#[test]
fn a_request_that_is_not_whole_asks_for_nothing() {
    let scroll = |by, frames| Some(Request::Scroll { by: px(by), frames });
    assert_eq!(Request::read("scroll -120 500"), scroll(-120., Some(500)));
    assert_eq!(Request::read("scroll 240 top"), scroll(240., None));
    for line in [
        "scroll",
        "scroll 120",
        "scroll 0 5",
        "scroll nan 5",
        "scroll 120 0",
        "scroll 120 5 5",
        // A later benchmark's.
        "close b",
    ] {
        assert_eq!(Request::read(line), None, "{line}");
    }
}

#[test]
fn a_scroll_is_read_off_a_row_both_frames_show() {
    let rows = |shown: &[(&'static str, f32)]| -> Vec<_> {
        (shown.iter())
            .map(|(id, end)| ((*id).into(), px(*end)))
            .collect()
    };
    let before = rows(&[("a", -80.), ("b", 40.), ("c", 300.)]);
    assert_eq!(
        moved(&before, &rows(&[("b", -80.), ("c", 180.), ("d", 500.)])),
        px(120.)
    );
    // Up again, where a page brought the rows before.
    assert_eq!(
        moved(&before, &rows(&[("z", -200.), ("a", 40.), ("b", 160.)])),
        px(-120.)
    );
}

#[test]
fn a_benchmark_opens_a_thread_and_goes_back_without_a_click() {
    test_support::run_in_scratch(&format!("{}::asked_in_scratch", module_path!()));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn asked_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let selected = |workspace: &Entity<Workspace>, cx: &VisualTestContext| {
        workspace.read_with(cx, |this, _| this.state.selected().cloned())
    };
    let thread = Some(ThreadId("b".into()));
    ask(&workspace, "open b", cx);
    assert_eq!(selected(&workspace, cx), thread);
    ask(&workspace, "close b", cx);
    assert_eq!(selected(&workspace, cx), thread);
    ask(&workspace, "close", cx);
    assert_eq!(selected(&workspace, cx), None);
}

#[test]
fn a_benchmark_scrolls_as_far_as_the_wheel_turns() {
    test_support::run_in_scratch(&format!("{}::scrolled_in_scratch", module_path!()));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn scrolled_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.update(|_, cx| {
        cx.set_global(UnderWay::default());
    });
    // The real pointer rests where a page would show, and the system says so
    // again while the thread is on its way.
    let rest = point(px(700.), px(400.));
    let pointer = |cx: &mut VisualTestContext| cx.update(|window, _| window.mouse_position());
    cx.simulate_mouse_move(rest, None, Modifiers::default());
    ask(&workspace, "open b", cx);
    assert_eq!(pointer(cx), OUTSIDE);
    cx.simulate_mouse_move(rest, None, Modifiers::default());
    frame(&workspace, cx);
    assert_eq!(pointer(cx), OUTSIDE);
    let texts: Vec<String> = (0..80).map(|at| format!("Answer {at}.")).collect();
    workspace.update(cx, |this, cx| answer(this, "b", &texts, cx));
    frame(&workspace, cx);
    // Filled at once, so nothing is left of what was asked.
    assert!(cx.update(|_, cx| UnderWay::take(cx).is_none()));

    let at = |workspace: &Entity<Workspace>, cx: &VisualTestContext| -> Vec<Pixels> {
        workspace.read_with(cx, |this, cx| {
            let rows = this.stage.conversations.main.read(cx).rows_in_view(cx);
            rows.into_iter().map(|(_, end)| end).collect()
        })
    };
    let bottom = at(&workspace, cx);
    ask(&workspace, "scroll -120 5", cx);
    for _ in 0..5 {
        frame(&workspace, cx);
    }
    let up = at(&workspace, cx);
    // Five frames turned the wheel, and a sixth does not.
    frame(&workspace, cx);
    assert_eq!(at(&workspace, cx), up);
    assert_ne!(up, bottom);
    ask(&workspace, "scroll 60 10", cx);
    for _ in 0..10 {
        frame(&workspace, cx);
    }
    assert_eq!(at(&workspace, cx), bottom);

    ask(&workspace, "scroll -900 top", cx);
    for _ in 0..80 {
        frame(&workspace, cx);
    }
    let view = workspace.read_with(cx, |this, _| this.stage.conversations.main.clone());
    assert!(view.read_with(cx, |view, cx| view.is_at_top(cx)));
    assert!(cx.update(|_, cx| UnderWay::take(cx).is_none()));
}

fn ask(workspace: &Entity<Workspace>, request: &str, cx: &mut VisualTestContext) {
    workspace.update_in(cx, |this, window, cx| {
        this.follow_request(request, window, cx)
    });
    cx.run_until_parked();
}

/// Has the window draw its next frame, as the display asks for one.
fn frame(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    let workspace = workspace.downgrade();
    cx.update(|window, cx| frame_drawn(&workspace, Instant::now(), window, cx));
    cx.run_until_parked();
}
