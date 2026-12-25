//! Exercise the same cards, settings and list cache as the workspace.

use gpui_kit::{MouseButton, TestAppContext, VisualTestContext, point, px};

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
        this.servers
            .active_mut()
            .unwrap()
            .shell
            .threads
            .push(thread("c"));
        this.sidebar_epoch += 1;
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
        workspace.read_with(cx, |this, cx| {
            assert!(this.selected.is_none());
            let listing = this.listing(cx);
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
        assert_eq!(this.selected.as_ref().unwrap().0, "c")
    });
}
