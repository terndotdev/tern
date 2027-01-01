//! Exercise the same cards, settings and list cache as the workspace, and the
//! callout of an update over its footer.

use std::time::Duration;

use gpui_kit::component::{Theme, WindowExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Background, Context, Focusable as _, MouseButton, Pixels, Point, TestAppContext,
    VisualTestContext, point, px,
};
use jiff::Timestamp;
use tern_updater_view::updater::testing::{downloaded, downloading, found, tried_to_download};

use crate::state::Layer;
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, open_window, thread};

#[test]
fn sidebar_drag_and_click() {
    test_support::run_in_scratch(concat!(module_path!(), "::reorder_in_scratch"));
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn reorder_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    workspace.update(cx, |this, cx| {
        this.change_shell(|shell| shell.threads.push(thread("c")), cx);
        cx.notify();
    });
    draw(cx);
    let a = cx.debug_bounds("sidebar-thread-a").unwrap();
    let b = cx.debug_bounds("sidebar-thread-b").unwrap();
    let c = cx.debug_bounds("sidebar-thread-c").unwrap();
    assert_eq!(a.bottom(), b.top());
    let between = point(a.center().x, b.top());
    let left = MouseButton::Left;
    let modifiers = Default::default();

    for cancel in [true, false] {
        cx.simulate_mouse_down(c.center(), left, modifiers);
        cx.simulate_mouse_move(c.center() - point(px(0.), px(10.)), Some(left), modifiers);
        cx.simulate_mouse_move(between, Some(left), modifiers);
        draw(cx);
        if cancel {
            cx.simulate_keystrokes("escape");
        }
        cx.simulate_mouse_up(between, left, modifiers);
        draw(cx);
        let row = cx.debug_bounds("sidebar-thread-c").unwrap();
        assert_eq!(row.top(), if cancel { c.top() } else { b.top() });
        workspace.read_with(cx, |this, _| {
            assert!(this.state.selected().is_none());
            let listing = this.state.sidebar_listing(Timestamp::now());
            let order: Vec<_> = listing.threads().map(|id| id.0.as_str()).collect();
            assert_eq!(
                order,
                if cancel {
                    ["a", "b", "c"]
                } else {
                    ["a", "c", "b"]
                }
            );
        });
    }

    cx.simulate_click(b.center(), modifiers);
    draw(cx);
    workspace.read_with(cx, |this, _| {
        assert_eq!(this.state.selected().unwrap().0, "c")
    });
}

#[test]
fn the_updates_callout() {
    test_support::run_in_scratch(concat!(module_path!(), "::callout_in_scratch"));
}

fn click(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx.update(|window, _| window.find(id).bounds().center());
    cx.simulate_click(at, Default::default());
    draw(cx);
}

fn calls_out(cx: &mut VisualTestContext) -> bool {
    draw(cx);
    cx.debug_bounds("sidebar-callout").is_some()
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn callout_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    assert!(!calls_out(cx));
    let search = workspace.read_with(cx, |this, cx| {
        this.stage.chrome.sidebar.search.focus_handle(cx)
    });
    cx.update(|window, cx| search.focus(window, cx));

    // The check at launch finds a release. The callout comes with no pointer
    // on the button, and stays as the pointer moves and clicks elsewhere.
    cx.update(|_, cx| found(0, cx));
    assert!(calls_out(cx));
    cx.simulate_mouse_move(point(px(600.), px(300.)), None, Default::default());
    assert!(calls_out(cx));
    assert!(cx.update(|window, _| search.is_focused(window)));
    let thread = cx.debug_bounds("sidebar-thread-b").unwrap().center();
    cx.simulate_click(thread, Default::default());
    assert!(calls_out(cx));
    workspace.read_with(cx, |this, _| {
        assert_eq!(this.state.selected().unwrap().0, "b")
    });

    // It goes with the button it is over: with the sidebar, on the pages that
    // trade the row for the way back, and in the settings.
    let toggle = |this: &mut Workspace, cx: &mut Context<Workspace>| {
        this.toggle_sidebar(cx);
    };
    workspace.update(cx, toggle);
    assert!(!calls_out(cx));
    workspace.update(cx, toggle);
    assert!(calls_out(cx));
    for page in ["sidebar-archive", "sidebar-settings"] {
        click(page, cx);
        assert!(!calls_out(cx), "{page}");
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| match this.state.is_open(Layer::Settings) {
                true => this.close_settings(window, cx),
                false => this.close_archive(window, cx),
            })
        });
        assert!(calls_out(cx), "{page}");
    }

    // The update is on its way.
    cx.update(|_, cx| downloading(0, cx));
    assert!(!calls_out(cx));

    // Its × puts it away, also as a timed check finds the release again.
    cx.update(|_, cx| found(0, cx));
    assert!(calls_out(cx));
    click("updater-callout-dismiss", cx);
    assert!(!calls_out(cx));
    cx.update(|_, cx| found(0, cx));
    assert!(!calls_out(cx));
}

#[test]
fn the_button_under_the_callout_takes_the_updates_step() {
    test_support::run_in_scratch(concat!(module_path!(), "::callouts_button_in_scratch"));
}

/// What the callout's arrow points at.
fn under_the_callout(cx: &mut VisualTestContext) -> Point<Pixels> {
    assert!(calls_out(cx));
    let card = cx.debug_bounds("sidebar-callout").unwrap();
    card.bottom_right() + point(px(-16.), px(6. + 16.))
}

fn click_under_the_callout(cx: &mut VisualTestContext) {
    let button = under_the_callout(cx);
    cx.simulate_click(button, Default::default());
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn callouts_button_in_scratch(cx: &mut TestAppContext) {
    let (_, cx) = open_window(cx);
    cx.update(|_, cx| found(0, cx));
    click_under_the_callout(cx);
    assert!(cx.update(|_, cx| tried_to_download(cx)));
    assert!(!calls_out(cx));

    // Another release, which only has to be installed. It asks first.
    cx.update(|_, cx| downloaded(1, cx));
    click_under_the_callout(cx);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(!calls_out(cx));
}

#[test]
fn the_buttons_tooltip_waits_for_the_callout_to_go() {
    test_support::run_in_scratch(concat!(module_path!(), "::buttons_tooltip_in_scratch"));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn buttons_tooltip_in_scratch(cx: &mut TestAppContext) {
    let (_, cx) = open_window(cx);
    // A color nothing else here is painted in marks the tooltip.
    let tooltip = cx.update(|_, cx| {
        cx.set_reduce_motion(true);
        let theme = Theme::global_mut(cx);
        theme.tokens.popover = theme.magenta.into();
        Background::from(theme.magenta)
    });
    let shows_tooltip_at = |at, cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(at, None, Default::default());
        cx.executor().advance_clock(Duration::from_secs(1));
        draw(cx);
        cx.update(|window, _| {
            let quads = window.painted_quads();
            quads.iter().any(|quad| quad.background == tooltip)
        })
    };
    cx.update(|_, cx| found(0, cx));
    let button = under_the_callout(cx);
    assert!(!shows_tooltip_at(button, cx));
    click("updater-callout-dismiss", cx);
    assert!(!calls_out(cx));
    assert!(shows_tooltip_at(button, cx));
}

mod list;
mod picks_and_search;
mod reorder;
