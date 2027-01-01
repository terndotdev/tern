//! What a click on the panel's tabs and on the buttons of the top bar does.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{ElementId, Entity, TestAppContext, VisualTestContext, point, px, size};
use tern_core::panel::{PanelTab, ToolTab};
use tern_panel_view::placement::{Dock, PanelMode};
use tern_protocol::ids::ThreadId;

use crate::prefs;
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, open_window};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn click(id: impl Into<ElementId>, cx: &mut VisualTestContext) {
    let id = id.into();
    let at = cx.update(|window, _| window.find(id).bounds().center());
    // A tab's cross is only there under the pointer.
    cx.simulate_mouse_move(at, None, Default::default());
    draw(cx);
    cx.simulate_click(at, Default::default());
    draw(cx);
}

/// A window on the thread `a`, wide enough that the top bar holds the panel's tabs, which
/// are the search and the changes.
fn open_thread(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1400.), px(800.)));
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(ThreadId("a".into())), cx);
            this.toggle_project_search(window, cx);
            this.toggle_changes(cx);
        });
    });
    draw(cx);
    assert_eq!(tabs(&workspace, cx), [SEARCH, CHANGES]);
    (workspace, cx)
}

const SEARCH: PanelTab = PanelTab::Tool(ToolTab::Search);
const CHANGES: PanelTab = PanelTab::Tool(ToolTab::Changes);

fn tabs(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PanelTab> {
    workspace.read_with(cx, |this, _| this.panel().tabs().tabs().to_vec())
}

fn active(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<PanelTab> {
    workspace.read_with(cx, |this, _| this.panel().tabs().active().cloned())
}

#[test]
fn a_click_on_a_tab_turns_to_it_and_one_on_its_cross_closes_it() {
    run("tabs_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn tabs_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_thread(cx);
    // With room for the whole strip, so nothing is where it is by scrolling.
    click("size-tool-panel", cx);
    assert_eq!(active(&workspace, cx), Some(CHANGES));
    // Its name comes after its cross, which has the place of its icon.
    let cross = cx.update(|window, _| window.find(("close-panel-tab", 0usize)).bounds());
    let name = point(cross.right() + px(12.), cross.center().y);
    cx.simulate_click(name, Default::default());
    draw(cx);
    assert_eq!(active(&workspace, cx), Some(SEARCH));
    // The one behind closes, and the one in front stays there.
    click(("close-panel-tab", 1usize), cx);
    assert_eq!(tabs(&workspace, cx), [SEARCH]);
    assert_eq!(active(&workspace, cx), Some(SEARCH));

    // The "+" opens its menu, and closes it again.
    let menu = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| this.stage.panels.add_menu_open)
    };
    click("add-panel-tool", cx);
    assert!(menu(&workspace, cx));
    click("add-panel-tool", cx);
    assert!(!menu(&workspace, cx));
}

#[test]
fn the_buttons_of_the_top_bar_show_and_hide_what_they_name() {
    run("buttons_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn buttons_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_thread(cx);
    click("toggle-changes", cx);
    assert_eq!(tabs(&workspace, cx), [SEARCH]);
    click("toggle-changes", cx);
    assert_eq!(active(&workspace, cx), Some(CHANGES));

    let hidden =
        |cx: &mut VisualTestContext| workspace.read_with(cx, |this, _| this.state.sidebar_hidden());
    click("toggle-sidebar", cx);
    assert!(hidden(cx));
    click("toggle-sidebar", cx);
    assert!(!hidden(cx));

    let tools = |cx: &mut VisualTestContext| cx.update(|_, cx| prefs::get(cx).panels.tools);
    click("size-tool-panel", cx);
    assert_eq!(tools(cx).mode, PanelMode::Maximized);
    click("size-tool-panel", cx);
    assert_eq!(tools(cx).mode, PanelMode::Expanded);
    click("dock-tool-panel", cx);
    assert_eq!(tools(cx).dock, Dock::Bottom);
    click("dock-tool-panel", cx);
    assert_eq!(tools(cx).dock, Dock::Right);

    // The panel goes with its tabs and comes back with them.
    let shown = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| this.panel().tabs().is_shown())
    };
    click("toggle-right-panel", cx);
    assert!(!shown(cx));
    click("toggle-right-panel", cx);
    assert!(shown(cx));
    assert_eq!(tabs(&workspace, cx), [SEARCH, CHANGES]);
}
