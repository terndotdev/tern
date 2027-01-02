//! An edge keeps the size it was let go at wherever the pointer is by then,
//! also over what floats above the row that holds the edges, and outside the
//! window.

use tern_devices::mini_player::Source;

use super::*;
use crate::state::DevicesChange;
use crate::workspace::test_support::{device, devices, tell_devices};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// An edge as the user drags it.
struct Edge {
    id: &'static str,
    /// The size its place in the window stands for.
    size_at: fn(Point<Pixels>) -> Pixels,
    /// The size kept for the next launch.
    kept: fn(&prefs::Prefs) -> f32,
}

/// The size of the window that [`open_wide`] opens.
const WINDOW: (f32, f32) = (2400., 900.);

const PANEL: Edge = Edge {
    id: "tool-panel-edge",
    size_at: |at| px(WINDOW.0) - at.x,
    kept: |prefs| kept(prefs, SERVER, "a", Some(TabKind::Files)),
};
const DRAWER: Edge = Edge {
    id: "terminal-drawer-edge",
    size_at: |at| px(WINDOW.1) - at.y,
    kept: |prefs| prefs.panels.terminal.extent(Dock::Bottom),
};
const SIDEBAR: Edge = Edge {
    id: "sidebar-edge",
    size_at: |at| at.x,
    kept: |prefs| f32::from(prefs.sidebar_width),
};
const TREE: Edge = Edge {
    id: "files-pane-edge",
    size_at: |at| px(WINDOW.0) - at.x,
    kept: |prefs| f32::from(prefs.files.pane_width),
};

/// The middle of what is drawn as `id`.
fn middle(id: &'static str, cx: &mut VisualTestContext) -> Point<Pixels> {
    let drawn = cx.debug_bounds(id);
    drawn.unwrap_or_else(|| panic!("{id} shows")).center()
}

/// Goes back to the default size of `edge`, then drags it to `to` and lets go
/// there. It has to keep the size it showed last. A card that `to` is on moves
/// along with the edge until that is at its limit, so the pointer goes after
/// it until it is there.
fn drag_and_let_go(
    edge: &Edge,
    to: impl Fn(&mut VisualTestContext) -> Point<Pixels>,
    cx: &mut VisualTestContext,
) {
    let from = middle(edge.id, cx);
    double_click(cx, from);
    let from = middle(edge.id, cx);
    let before = cx.update(|_, cx| (edge.kept)(&prefs::get(cx)));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    let mut at = to(cx);
    // The first move begins the drag, and the next ones move the edge.
    move_to(cx, at);
    for _ in 0..20 {
        move_to(cx, at);
        draw(cx);
        let now = to(cx);
        if now == at {
            break;
        }
        at = now;
    }
    assert_eq!(to(cx), at, "the pointer caught up with what it goes to");
    let shown = middle(edge.id, cx);
    assert_ne!(shown, from, "{} follows the pointer", edge.id);

    release(cx, at);
    let id = edge.id;
    assert_eq!(middle(id, cx), shown, "{id} let go at {at:?}");
    let kept = cx.update(|_, cx| (edge.kept)(&prefs::get(cx)));
    assert_ne!(kept, before, "{id} let go at {at:?}");
    // The edge lies on the border, a pixel off the size at most.
    let off = f32::from((edge.size_at)(shown)) - kept;
    assert!(off.abs() <= 1., "{id} shows {shown:?} and keeps {kept}");
    // The next launch reads it from the settings file.
    assert_eq!((edge.kept)(&prefs::load()), kept);

    // The drag is over: the pointer alone moves nothing.
    cx.simulate_mouse_move(from, None, Modifiers::default());
    draw(cx);
    assert_eq!(middle(id, cx), shown, "{id} stays where it was let go");
}

/// A Files tab with a file beside its tree and the thread panel's card pinned
/// beside the conversation, over which nothing behind it is hovered.
fn open_edges(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_wide(cx);
    show(&workspace, "a", cx);
    open_file(&workspace, "one.rs", true, cx);
    workspace.update(cx, |this, cx| {
        prefs::set_thread_panel_pinned(true, cx);
        this.take(Input::ThreadPanel { open: true }, cx);
    });
    draw(cx);
    (workspace, cx)
}

/// Lets go of `edge` over the pinned card, on the title bar and `outside` the
/// window.
fn let_go_everywhere(edge: &Edge, outside: Point<Pixels>, cx: &mut VisualTestContext) {
    drag_and_let_go(edge, |cx| middle("pinned-thread-panel", cx), cx);
    let_go_past_the_card(edge, outside, cx);
}

fn let_go_past_the_card(edge: &Edge, outside: Point<Pixels>, cx: &mut VisualTestContext) {
    drag_and_let_go(edge, |_| point(px(700.), px(10.)), cx);
    drag_and_let_go(edge, |_| outside, cx);
}

/// The panel went back to the width it had before the drag when its edge was
/// let go over the pinned card, which is right beside it at its widest.
#[test]
fn the_panel_keeps_its_width_wherever_its_edge_is_let_go() {
    run("panel_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn panel_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_edges(cx);
    drag_and_let_go(&PANEL, |cx| middle("pinned-thread-panel", cx), cx);
    assert_eq!(width(&workspace, cx), px(1200.), "the widest");
    let_go_past_the_card(&PANEL, point(px(-40.), px(300.)), cx);
}

#[test]
fn the_drawer_keeps_its_height_wherever_its_edge_is_let_go() {
    run("drawer_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn drawer_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_edges(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.toggle_terminal(window, cx));
    });
    draw(cx);
    let_go_everywhere(&DRAWER, point(px(700.), px(-40.)), cx);
}

#[test]
fn the_sidebar_keeps_its_width_wherever_its_edge_is_let_go() {
    run("sidebar_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn sidebar_in_scratch(cx: &mut TestAppContext) {
    let (_, cx) = open_edges(cx);
    // The pinned card goes before the sidebar gets to it, for want of room.
    let_go_past_the_card(&SIDEBAR, point(px(WINDOW.0 + 40.), px(300.)), cx);
}

#[test]
fn the_tree_keeps_its_width_wherever_its_edge_is_let_go() {
    run("tree_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn tree_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_edges(cx);
    // The narrowest panel leaves the tree no room to grow.
    widen(&workspace, px(600.), cx);
    let_go_everywhere(&TREE, point(px(-40.), px(300.)), cx);
}

#[test]
fn an_edge_keeps_its_size_let_go_over_a_floating_card() {
    run("floating_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn floating_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_edges(cx);
    tell_devices(&workspace, devices(&[("a", "phone")], &[]), cx);
    let phone = Source::Device(device("phone"));
    workspace.update(cx, |this, cx| {
        this.change_devices(DevicesChange::Float(phone), cx)
    });
    draw(cx);
    for edge in [PANEL, SIDEBAR] {
        drag_and_let_go(&edge, |cx| middle("mini-player", cx), cx);
        let at = middle(edge.id, cx);
        double_click(cx, at);
    }
}
