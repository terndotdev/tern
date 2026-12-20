//! The shortcut that closes the panel's tab, Cmd-W (Ctrl-W on Linux), with
//! focus in the panel: one tab per press, the panel put away with the last
//! one, and nothing outside the panel.

use gpui_kit::{
    AppContext as _, Entity, KeyDownEvent, Keystroke, Subscription, TestAppContext,
    VisualTestContext,
};
use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::mini_player::Source;
use tern_devices_view::device_panel::{DevicePanel, PanelDevice};
use tern_protocol::device::DevicePlatform;
use tern_protocol::ids::ThreadId;

use crate::keymap::{self, primary_key};
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, FOLDER, open_window};

const CLOSE: &str = primary_key!("w");

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn file(name: &str) -> PanelTab {
    PanelTab::File(format!("{FOLDER}/{name}"))
}

/// A window on the thread `a` with tern's shortcuts bound.
fn open_thread(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        keymap::apply(cx);
        workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
    });
    draw(cx);
    (workspace, cx)
}

/// Opens `name` in the panel, as the server reads it.
fn open_file(workspace: &Entity<Workspace>, name: &str, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| {
        let path = format!("{FOLDER}/{name}");
        this.read_for_panel(FOLDER.into(), path.clone(), None);
        let read = tern_backend::Event::FileRead {
            cwd: FOLDER.into(),
            path,
            line: None,
            result: Ok(tern_protocol::project::ReadFileResult {
                relative_path: name.into(),
                contents: "text".into(),
                truncated: false,
                read_only: false,
            }),
        };
        let server = tern_connections::servers::ServerKey(test_support::SERVER.into());
        this.receive(&server, read, cx);
    });
    draw(cx);
}

fn focus(
    workspace: &Entity<Workspace>,
    pick: fn(&Workspace) -> &gpui_kit::FocusHandle,
    cx: &mut VisualTestContext,
) {
    cx.update(|window, cx| {
        let handle = pick(workspace.read(cx)).clone();
        window.focus(&handle, cx);
    });
    draw(cx);
}

fn focused(
    workspace: &Entity<Workspace>,
    pick: fn(&Workspace) -> &gpui_kit::FocusHandle,
    cx: &mut VisualTestContext,
) -> bool {
    cx.update(|window, cx| pick(workspace.read(cx)).is_focused(window))
}

fn press(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(CLOSE);
    draw(cx);
}

/// The key, held down, repeats.
fn repeat(cx: &mut VisualTestContext) {
    cx.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse(CLOSE).unwrap(),
        is_held: true,
        prefer_character_input: false,
    });
    draw(cx);
}

fn tabs(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PanelTab> {
    workspace.read_with(cx, |this, _| this.panel.tabs.tabs().to_vec())
}

fn shown(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    workspace.read_with(cx, |this, _| this.panel.tabs.is_shown())
}

#[test]
fn each_press_closes_the_tab_that_shows() {
    run("each_press_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn each_press_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_thread(cx);
    workspace.update(cx, |this, cx| this.open_changes(None, cx));
    open_file(&workspace, "one.rs", cx);
    open_file(&workspace, "two.rs", cx);
    let changes = PanelTab::Tool(ToolTab::Changes);
    assert_eq!(
        tabs(&workspace, cx),
        [changes.clone(), file("one.rs"), file("two.rs")]
    );

    // With focus in the file, the file's tab closes, and the panel keeps
    // focus for the next press.
    focus(&workspace, |this| &this.file_focus, cx);
    press(cx);
    assert_eq!(tabs(&workspace, cx), [changes.clone(), file("one.rs")]);
    assert!(focused(&workspace, |this| &this.panel_focus, cx));

    // A held key closes no more.
    for _ in 0..3 {
        repeat(cx);
    }
    assert_eq!(tabs(&workspace, cx), [changes.clone(), file("one.rs")]);

    press(cx);
    assert_eq!(tabs(&workspace, cx), [changes]);
    assert!(shown(&workspace, cx));

    // The last one puts the panel away, and the keys go to the
    // conversation.
    press(cx);
    assert!(tabs(&workspace, cx).is_empty());
    assert!(!shown(&workspace, cx));
    assert!(!focused(&workspace, |this| &this.panel_focus, cx));
}

#[test]
fn the_key_does_nothing_outside_the_panel() {
    run("outside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn outside_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_thread(cx);
    open_file(&workspace, "one.rs", cx);
    focus(&workspace, |this| &this.focus_handle, cx);
    press(cx);
    assert_eq!(tabs(&workspace, cx), [file("one.rs")]);
    assert!(shown(&workspace, cx));

    // The empty panel's launcher has no tab to close.
    workspace.update(cx, |this, cx| this.close_panel_tab(&file("one.rs"), cx));
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.toggle_right_panel(window, cx)));
    draw(cx);
    assert!(shown(&workspace, cx));
    press(cx);
    assert!(shown(&workspace, cx));
}

#[test]
fn a_device_the_agent_opened_floats() {
    run("device_floats_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn device_floats_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_thread(cx);
    open_file(&workspace, "one.rs", cx);
    // The agent opens an emulator, as a simulator's panel reads its frame
    // from Xcode, which a test does without.
    workspace.update(cx, |this, cx| {
        let shown = PanelDevice {
            name: "Phone".into(),
            id: "phone".into(),
            platform: DevicePlatform::Android,
            host_id: String::new(),
            host_kind: None,
            host_diagnostics: None,
        };
        let panel = cx.new(|cx| DevicePanel::new(shown, None, cx));
        this.device = Some((
            "phone".into(),
            panel,
            std::array::from_fn(|_| Subscription::new(|| {})),
        ));
        this.show_device_tab(cx);
    });
    draw(cx);
    let device = PanelTab::Tool(ToolTab::Device);
    assert_eq!(tabs(&workspace, cx), [file("one.rs"), device]);

    focus(&workspace, |this| &this.panel_focus, cx);
    press(cx);
    assert_eq!(tabs(&workspace, cx), [file("one.rs")]);
    let floats = workspace.read_with(cx, |this, _| {
        this.floating
            .players
            .floats_anywhere(&Source::Device("phone".into()))
    });
    assert!(floats);
}
