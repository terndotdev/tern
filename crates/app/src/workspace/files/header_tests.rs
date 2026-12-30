//! The buttons over an open file act on the first press, wherever the focus
//! is, and so does a command picked in the palette.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext, px, size};
use serde_json::json;
use tern_backend::Event;
use tern_connections::servers::ServerKey;
use tern_panel_view::docks::Host as _;
use tern_panel_view::placement::{Dock, Surface};
use tern_protocol::ids::ThreadId;
use tern_protocol::project::ReadFileResult;

use crate::prefs;
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, FOLDER, SERVER};

const TOGGLE: &str = "file-preview-toggle";
const WRAP: &str = "file-word-wrap";
const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20"/></svg>"#;

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// A window on the thread `a`, large enough for its panel.
fn open_window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = test_support::open_window(cx);
    cx.simulate_resize(size(px(1400.), px(800.)));
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
    (workspace, cx)
}

/// Opens a file in a tab of its own, or in a Files tab.
fn open(
    workspace: &Entity<Workspace>,
    name: &str,
    contents: &str,
    in_files_tab: bool,
    cx: &mut VisualTestContext,
) {
    let path = format!("{FOLDER}/{name}");
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            if in_files_tab {
                this.open_files_tab(window, cx);
                let tab = this.panel.files_tabs.last_mut().unwrap();
                tab.pending = Some((path.clone(), name.to_owned()));
            }
            this.read_for_panel(FOLDER.into(), path.clone(), None);
            let read = Event::FileRead {
                cwd: FOLDER.into(),
                path,
                line: None,
                result: Ok(ReadFileResult {
                    relative_path: name.into(),
                    contents: contents.into(),
                    truncated: false,
                    read_only: false,
                }),
            };
            this.receive(&ServerKey(SERVER.into()), read, cx);
        });
    });
    draw(cx);
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Leaves nothing focused. The workspace takes the first focus lost after a
/// change of thread, so that one goes too.
fn unfocus(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.update(|window, cx| window.blur(cx));
        draw(cx);
    }
    assert!(cx.update(|window, cx| window.focused(cx).is_none()));
}

fn click(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx.update(|window, _| window.find(id).bounds().center());
    cx.simulate_click(at, Default::default());
    draw(cx);
}

/// Whether the file shows as its code, which alone can wrap.
fn shows_code(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.try_find(WRAP).is_some())
}

/// Switches to the code, when the file opened as it looks.
fn show_code(cx: &mut VisualTestContext) {
    if !shows_code(cx) {
        click(TOGGLE, cx);
    }
    assert!(shows_code(cx));
}

fn focus_in_file(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        let focus = workspace.read(cx).file_focus.clone();
        focus.contains_focused(window, cx)
    })
}

#[test]
fn one_press_switches_the_view_with_nothing_focused() {
    run("unfocused_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn unfocused_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    for (name, contents, in_files_tab) in [
        ("a.md", "# Title", false),
        ("b.svg", SVG, false),
        ("c.md", "# Title", true),
        ("d.svg", SVG, true),
    ] {
        open(&workspace, name, contents, in_files_tab, cx);
        unfocus(cx);
        let mut code = shows_code(cx);
        for _ in 0..3 {
            click(TOGGLE, cx);
            assert_ne!(shows_code(cx), code, "{name}");
            code = !code;
        }
    }
}

#[test]
fn one_press_switches_the_view_with_the_focus_on_the_hidden_editor() {
    run("hidden_editor_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn hidden_editor_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    for (name, contents, in_files_tab) in [
        ("a.md", "# Title", false),
        ("b.svg", SVG, false),
        ("c.md", "# Title", true),
        ("d.svg", SVG, true),
    ] {
        open(&workspace, name, contents, in_files_tab, cx);
        show_code(cx);
        let editor = cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.active_file().unwrap().open_find(window, cx);
            });
            window.focused(cx).unwrap()
        });
        draw(cx);
        assert!(focus_in_file(&workspace, cx), "{name}");

        // The editor goes with the code, and the focus stays in the file.
        click(TOGGLE, cx);
        assert!(!shows_code(cx), "{name}");
        assert!(focus_in_file(&workspace, cx), "{name}");

        // Left on the editor that no longer shows, it costs no press.
        cx.update(|window, cx| window.focus(&editor, cx));
        draw(cx);
        assert!(!focus_in_file(&workspace, cx), "{name}");
        click(TOGGLE, cx);
        assert!(shows_code(cx), "{name}");
    }
}

#[test]
fn the_other_header_buttons_act_with_nothing_focused() {
    run("other_buttons_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn other_buttons_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    workspace.update(cx, |this, _| {
        let server = this.servers.get_mut(&ServerKey(SERVER.into())).unwrap();
        let config = json!({ "providers": [], "availableEditors": ["vscode"] });
        server.config = Some(serde_json::from_value(config).unwrap());
    });
    open(&workspace, "a.rs", "fn main() {}", false, cx);
    unfocus(cx);

    let wraps = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| this.active_file().unwrap().wraps_lines())
    };
    assert!(!wraps(cx));
    click(WRAP, cx);
    assert!(wraps(cx));

    assert!(!cx.did_prompt_for_new_path());
    click("file-save-copy", cx);
    assert!(cx.did_prompt_for_new_path());

    // Opening the file keeps its editor as the preferred one.
    assert_eq!(cx.update(|_, cx| prefs::get(cx).last_editor.clone()), None);
    click("file-open-in", cx);
    let editor = cx.update(|_, cx| prefs::get(cx).last_editor.clone());
    assert_eq!(editor.as_deref(), Some("vscode"));
}

#[test]
fn a_palette_command_runs_with_nothing_focused_before_it() {
    run("palette_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn palette_in_scratch(cx: &mut TestAppContext) {
    use tern_search_view::palette::Host as _;

    let (workspace, cx) = open_window(cx);
    unfocus(cx);
    assert!(!workspace.read_with(cx, |this, _| this.sidebar_hidden));
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.open_palette(window, cx)));
    draw(cx);
    cx.simulate_input("toggle sidebar");
    draw(cx);
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert!(workspace.read_with(cx, |this, _| this.sidebar_hidden));
}

#[test]
fn the_minimap_setting_applies_to_the_files_that_are_open() {
    run("minimap_setting_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn minimap_setting_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let long = "a line of code\n".repeat(500);
    let shows = |cx: &mut VisualTestContext| {
        draw(cx);
        cx.debug_bounds("file-minimap").is_some()
    };
    // A file has one in a tab of its own, in the panel's default width.
    open(&workspace, "a.rs", &long, false, cx);
    assert!(shows(cx));
    cx.update(|_, cx| prefs::set_minimap(false, cx));
    assert!(!shows(cx));

    // Beside the tree of a Files tab it has one once there is room.
    open(&workspace, "b.rs", &long, true, cx);
    assert!(!shows(cx));
    cx.update(|_, cx| prefs::set_minimap(true, cx));
    assert!(!shows(cx));
    workspace.update(cx, |this, cx| {
        this.change_panel_layouts(
            |panels| panels.resize(Surface::Tools, Dock::Right, 800.),
            cx,
        );
    });
    assert!(shows(cx));
}
