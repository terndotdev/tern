//! Without Node for the only server, which runs on this computer, nothing
//! shows and nothing works but the start screen and the settings that take no
//! server, and what the user was doing is back once there is a Node.

use std::path::PathBuf;

use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Action, Entity, TestAppContext, VisualTestContext, point, px, size};
use tern_backend::{Backend, Event};
use tern_connections::local_server::{DEFAULT_PORT, home_origin};
use tern_connections::servers::{ServerKey, ServerThread};
use tern_connections_view::front;
use tern_conversation::file_save::SaveTarget;
use tern_core::Shell;
use tern_core::panel::PanelTab;
use tern_devices::mini_player::Source;
use tern_devices::server::DeviceEvent;
use tern_protocol::ids::ThreadId;
use tern_protocol::project::ReadFileResult;
use tern_search_view::{ToggleCommandPalette, ToggleFilePicker};
use tern_updater_view::updater::testing::{found, tried_to_download};

use super::is_locked;
use crate::prefs::{self, Appearance, Language};
use crate::state::{DevicesChange, Input, Layer};
use crate::workspace::events::Incoming;
use crate::workspace::test_support::{self, FOLDER, SERVER, cards, device, devices};
use crate::workspace::{Links, Workspace};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// The server on this computer.
fn here() -> ServerKey {
    ServerKey(home_origin(DEFAULT_PORT))
}

/// A window on the thread `a` of the server on this computer, which runs.
fn open_window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = test_support::open_window(cx);
    cx.simulate_resize(size(px(1400.), px(800.)));
    cx.update(|window, cx| {
        cx.set_global(Links(workspace.downgrade()));
        crate::keymap::apply(cx);
        prefs::set_language(Language::English, cx);
        prefs::set_auto_save(false, cx);
        workspace.update(cx, |this, cx| {
            let (backend, shell) = (this.backend().unwrap().clone(), this.shell().clone());
            this.take(Input::ServerDropped(ServerKey(SERVER.into())), cx);
            this.add_server(&here(), backend, shell, cx);
            this.select(Some(ThreadId("a".into())), cx);
            this.stage.chrome.focus_handle.focus(window, cx);
        });
    });
    draw(cx);
    (workspace, cx)
}

/// Starts the server on this computer with the Node at `path`.
fn start_with(path: PathBuf, workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let path = path.to_str().unwrap().to_owned();
    cx.update(|_, cx| prefs::set_node_path(Some(path), cx));
    workspace.update(cx, |_, cx| {
        front::route(here().origin(), cx);
        front::front_settings_changed(cx);
    });
    draw(cx);
}

/// Where there is no Node yet.
fn missing() -> PathBuf {
    let name = if cfg!(windows) {
        "no-node.cmd"
    } else {
        "no-node"
    };
    std::env::current_dir().unwrap().join(name)
}

/// A stand-in for Node that says it is `version`.
fn node(version: &str) -> PathBuf {
    let folder = std::env::current_dir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        let path = folder.join(format!("node-{version}"));
        std::fs::write(&path, format!("#!/bin/sh\necho {version}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
    #[cfg(windows)]
    {
        let path = folder.join(format!("node-{version}.cmd"));
        std::fs::write(&path, format!("@echo {version}\r\n")).unwrap();
        path
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
}

fn locked(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    let shown = cx.debug_bounds("node-lock").is_some();
    workspace.read_with(cx, |this, cx| {
        let locked = this.state.lock_reason().is_some();
        assert_eq!(locked, is_locked(cx));
        assert_eq!(locked && !this.state.is_open(Layer::Settings), shown);
        locked
    })
}

/// Whether a press of its shortcut or menu item does anything.
fn works(action: &dyn Action, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.is_action_available(action, cx))
}

/// Presses the section `name` in the settings' list.
fn section(name: &str, cx: &mut VisualTestContext) {
    let selector: &'static str = format!("settings-section-{name}").leak();
    let at = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_click(at, Default::default());
    draw(cx);
}

/// Whether the settings show the section `name`.
fn shows(name: &str, cx: &mut VisualTestContext) -> bool {
    let selector: &'static str = format!("settings-shown-{name}").leak();
    cx.debug_bounds(selector).is_some()
}

fn open_settings(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.open_settings(window, cx)));
    draw(cx);
}

/// Types `text` in the settings' search, as far as it takes it.
fn search(text: &str, workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let page = workspace.read(cx).stage.pages.settings().unwrap();
        let page = page.clone();
        page.update(cx, |page, cx| page.focus_search(window, cx));
    });
    cx.simulate_input(text);
    draw(cx);
}

fn target() -> SaveTarget {
    SaveTarget::of_read(here().origin(), FOLDER, "one.rs", false, false).unwrap()
}

/// Opens `one.rs` in the panel and changes it, without saving.
fn edit_file(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let path = format!("{FOLDER}/one.rs");
    let result = ReadFileResult {
        relative_path: "one.rs".into(),
        contents: "on disk".into(),
        truncated: false,
        read_only: false,
    };
    cx.update(|_, cx| {
        let save = workspace.update(cx, |this, cx| {
            this.read_for_panel(FOLDER.into(), path.clone(), None, cx);
            let read = Event::FileRead {
                cwd: FOLDER.into(),
                path,
                line: None,
                result: Ok(result),
            };
            this.receive(&here(), read, cx);
            this.file_saver(cx)
        });
        save(&target(), "edited".into(), cx);
    });
    draw(cx);
}

/// What the composer holds, as the user would copy it.
fn composer_text(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|window, cx| {
        let view = workspace.read(cx).stage.conversations.main.clone();
        view.update(cx, |view, cx| view.focus_composer(window, cx));
    });
    draw(cx);
    cx.simulate_keystrokes(crate::keymap::primary_key!("a"));
    cx.simulate_keystrokes(crate::keymap::primary_key!("c"));
    cx.read_from_clipboard()?.text()
}

#[test]
fn the_window_returns_to_the_start_screen_and_what_was_open_comes_back() {
    run("returns_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn returns_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let shortcuts: [&dyn Action; 5] = [
        &ToggleCommandPalette,
        &ToggleFilePicker,
        &crate::NewThread,
        &crate::AddServer,
        &crate::OpenUsage,
    ];
    for action in shortcuts {
        assert!(works(action, cx), "{action:?}");
    }
    edit_file(&workspace, cx);
    cx.update(|window, cx| {
        let view = workspace.read(cx).stage.conversations.main.clone();
        view.update(cx, |view, cx| view.focus_composer(window, cx));
    });
    draw(cx);
    cx.simulate_input("not sent yet");
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_archive(window, cx);
            this.toggle_usage(window, cx);
        });
        window.dispatch_action(Box::new(ToggleCommandPalette), cx);
    });
    draw(cx);
    assert!(!locked(&workspace, cx));

    start_with(missing(), &workspace, cx);
    assert!(locked(&workspace, cx));
    workspace.read_with(cx, |this, _| {
        assert_eq!(this.state.layers().count(), 0);
    });
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    for action in shortcuts {
        assert!(!works(action, cx), "{action:?}");
    }
    // Neither a press in the sidebar nor a notification leads anywhere.
    let row = cx.debug_bounds("sidebar-thread-b").unwrap().center();
    cx.simulate_click(row, Default::default());
    let other = ServerThread::new(here(), ThreadId("b".into()));
    workspace.update(cx, |this, cx| this.open_notified(&other.key(), cx));
    draw(cx);
    assert!(locked(&workspace, cx));
    workspace.read_with(cx, |this, _| {
        assert_eq!(this.state.selected(), Some(&ThreadId("a".into())));
    });

    // The server itself cannot start in a test, which locks nothing.
    start_with(node("v18.14.0"), &workspace, cx);
    assert!(!locked(&workspace, cx));
    for action in shortcuts {
        assert!(works(action, cx), "{action:?}");
    }
    workspace.read_with(cx, |this, _| {
        assert!(this.state.notice().is_some());
        assert_eq!(this.state.selected(), Some(&ThreadId("a".into())));
        let file = PanelTab::File(format!("{FOLDER}/one.rs"));
        assert!(this.panel().tabs().contains(&file));
        let save = this.state.file_saves().standing(&target());
        assert_eq!(save.unconfirmed, Some("edited"));
    });
    assert_eq!(
        composer_text(&workspace, cx).as_deref(),
        Some("not sent yet")
    );
}

#[test]
fn only_the_node_path_and_the_appearance_open_in_the_settings() {
    run("settings_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn settings_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    // Every section is in the list without scrolling.
    cx.simulate_resize(size(px(1400.), px(1400.)));
    open_settings(&workspace, cx);
    section("Chat", cx);
    assert!(shows("Chat", cx));
    // The other settings make way for the start screen.
    start_with(node("v18.13.0"), &workspace, cx);
    assert!(locked(&workspace, cx));
    workspace.read_with(cx, |this, _| assert!(!this.state.is_open(Layer::Settings)));

    let button = cx.debug_bounds("node-settings").unwrap().center();
    cx.simulate_click(button, Default::default());
    draw(cx);
    assert!(shows("LocalServer", cx));
    for off in ["Chat", "Backup", "Providers", "Labs"] {
        section(off, cx);
        assert!(shows("LocalServer", cx), "{off}");
    }
    section("Appearance", cx);
    assert!(shows("Appearance", cx));
    // Nor does the search lead to another.
    search("path", &workspace, cx);
    assert!(shows("Appearance", cx));
    section("LocalServer", cx);
    assert!(shows("LocalServer", cx));

    // The user sets the path there, and goes on from the same page.
    start_with(node("v18.14.0"), &workspace, cx);
    assert!(!locked(&workspace, cx));
    assert!(shows("LocalServer", cx));
    // It stays as Node goes, too.
    start_with(missing(), &workspace, cx);
    assert!(locked(&workspace, cx));
    assert!(shows("LocalServer", cx));
    start_with(node("v18.14.0"), &workspace, cx);
    section("Chat", cx);
    assert!(shows("Chat", cx));

    // So does the appearance, also when a search led to it, with the theme
    // being made there.
    let editing =
        |cx: &mut VisualTestContext| cx.update(|window, _| window.try_find("save-theme").is_some());
    search("theme", &workspace, cx);
    assert!(shows("Appearance", cx));
    cx.update(|window, cx| window.click("new-theme", cx));
    draw(cx);
    assert!(editing(cx));
    start_with(missing(), &workspace, cx);
    assert!(locked(&workspace, cx));
    assert!(shows("Appearance", cx));
    assert!(editing(cx));
    // The search let go of the section with the Node path.
    section("LocalServer", cx);
    assert!(shows("LocalServer", cx));
}

#[test]
fn tern_says_that_it_has_an_update_and_gets_it_without_node() {
    run("update_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn update_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    start_with(missing(), &workspace, cx);
    assert!(locked(&workspace, cx));
    cx.update(|_, cx| found(0, cx));
    draw(cx);
    // The button is where the callout's arrow points.
    let callout = cx.debug_bounds("sidebar-callout").unwrap();
    let button = callout.bottom_right() + point(px(-16.), px(6. + 16.));
    cx.simulate_click(button, Default::default());
    draw(cx);
    assert!(cx.update(|_, cx| tried_to_download(cx)));
    assert!(locked(&workspace, cx));
}

#[test]
fn how_tern_looks_and_its_language_can_be_changed_without_node() {
    run("appearance_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn appearance_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        prefs::set_appearance(Appearance::Light, cx);
        crate::hear_appearance_and_language(cx);
        crate::unless_locked(cx, |_: &crate::ToggleNotifications, _| {
            panic!("heard without Node")
        });
    });
    start_with(missing(), &workspace, cx);
    assert!(locked(&workspace, cx));

    // From the menus.
    cx.dispatch_action(crate::AppearanceDark);
    cx.dispatch_action(crate::LanguageKorean);
    cx.dispatch_action(crate::ToggleNotifications);
    draw(cx);
    cx.update(|_, cx| {
        assert!(cx.theme().is_dark());
        assert_eq!(prefs::get(cx).appearance, Appearance::Dark);
        assert_eq!(prefs::get(cx).language, Language::Korean);
    });

    // From the settings, which every system has.
    open_settings(&workspace, cx);
    section("Appearance", cx);
    cx.update(|window, cx| window.click("language", cx));
    draw(cx);
    // Past the system's language, to English.
    cx.simulate_keystrokes("down down enter");
    draw(cx);
    let language = cx.update(|_, cx| prefs::get(cx).language);
    assert_eq!(language, Language::English);
    assert!(locked(&workspace, cx));
    assert!(shows("Appearance", cx));
}

#[test]
fn node_installed_meanwhile_or_a_server_elsewhere_lets_the_window_go() {
    run("lets_go_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn lets_go_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let path = missing();
    start_with(path.clone(), &workspace, cx);
    assert!(locked(&workspace, cx));

    let elsewhere = ServerKey(SERVER.into());
    workspace.update(cx, |this, cx| {
        let (backend, _) = Backend::record_requests();
        this.add_server(&elsewhere, backend, Shell::default(), cx);
        this.sync_node_lock(cx);
    });
    draw(cx);
    assert!(!locked(&workspace, cx));
    workspace.update(cx, |this, cx| this.drop_server(&elsewhere, cx));
    draw(cx);
    assert!(locked(&workspace, cx));

    // The user installs it and comes back to tern.
    std::fs::rename(node("v26.13.1"), path).unwrap();
    cx.deactivate_window();
    draw(cx);
    assert!(locked(&workspace, cx));
    cx.update(|window, _| window.activate_window());
    draw(cx);
    assert!(!locked(&workspace, cx));
}

#[test]
fn a_card_stays_where_it_was_dragged_to_as_the_window_locks() {
    run("dragged_card_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn dragged_card_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let phone = Source::Device(device("phone"));
    workspace.update(cx, |this, cx| {
        for said in [devices(&[], &["phone"]), devices(&[("a", "phone")], &[])] {
            let said = Incoming::Device(DeviceEvent::State(said));
            this.take_in(this.id_of(&here()), said, cx);
        }
        this.change_devices(DevicesChange::ToggleWindow(phone.clone()), cx);
    });
    draw(cx);
    draw(cx);
    let (before, by) = (cards::corner(cx), point(px(-60.), px(-40.)));
    let at = cards::drag(by, cx);
    assert_eq!(cards::corner(cx), before + by);

    start_with(missing(), &workspace, cx);
    assert!(locked(&workspace, cx));
    start_with(node("v26.13.1"), &workspace, cx);
    assert!(!locked(&workspace, cx));
    draw(cx);
    cards::go_on(at, cx);
    assert_eq!(cards::corner(cx), before + by);
    // Its window is over the start screen no longer, and does not come back by itself.
    workspace.read_with(cx, |this, _| assert!(!this.state.in_window(&phone)));
}

#[test]
fn application_menu_follows_the_keymap_and_the_start_screen() {
    run("app_menu_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn app_menu_in_scratch(cx: &mut TestAppContext) {
    use crate::keymap;
    use tern_shortcuts_view::keybindings::Overrides;

    let (workspace, cx) = open_window(cx);
    let keys = |keys: &str, cx: &mut VisualTestContext| {
        cx.simulate_keystrokes(keys);
        draw(cx);
    };
    let menu = |cx: &mut VisualTestContext| cx.debug_bounds("app-menu-content").is_some();
    let button = cx.debug_bounds("application-menu");
    if cfg!(target_os = "macos") {
        assert!(button.is_none());
        assert!(
            keymap::commands()
                .iter()
                .all(|command| command.id != "app.menu")
        );
        return;
    }
    let button = button.unwrap().center();
    cx.update(|window, cx| {
        crate::hear_appearance_and_language(cx);
        crate::set_menus(cx);
        workspace
            .read(cx)
            .stage
            .chrome
            .sidebar
            .focus
            .clone()
            .focus(window, cx);
    });
    draw(cx);
    cx.simulate_click(button, Default::default());
    draw(cx);
    assert!(menu(cx));
    keys("down right escape", cx);
    assert!(!menu(cx));
    assert!(cx.update(|window, cx| {
        workspace
            .read(cx)
            .stage
            .chrome
            .sidebar
            .focus
            .is_focused(window)
    }));

    // View > Toggle Sidebar. The right arrow never runs an action.
    keys("f10 down down down right down right", cx);
    assert!(menu(cx));
    assert!(!workspace.read_with(cx, |this, _| this.state.sidebar_hidden()));
    keys("enter", cx);
    assert!(!menu(cx));
    assert!(workspace.read_with(cx, |this, _| this.state.sidebar_hidden()));

    cx.update(|window, cx| {
        let keys = serde_json::json!({"app.menu": "f9", "sidebar.toggle": "ctrl-shift-b"});
        keymap::set(Overrides::read(Some(&keys), keymap::commands()), cx);
        workspace
            .read(cx)
            .stage
            .chrome
            .focus_handle
            .clone()
            .focus(window, cx);
    });
    draw(cx);
    keys("ctrl-shift-b f10", cx);
    assert!(!workspace.read_with(cx, |this, _| this.state.sidebar_hidden()));
    assert!(!menu(cx));
    keys("f9 down down down enter down", cx);
    assert!(menu(cx));

    // Losing Node closes the old menu even with an enabled command selected.
    start_with(missing(), &workspace, cx);
    assert!(locked(&workspace, cx));
    assert!(!menu(cx));
    keys("f9 down down down right", cx);
    assert!(menu(cx));
    // The sidebar toggle just below the separator is now disabled.
    let toggle = cx.debug_bounds("application-menu-row-2").unwrap().center();
    cx.simulate_click(toggle, Default::default());
    draw(cx);
    assert!(menu(cx));
    assert!(!workspace.read_with(cx, |this, _| this.state.sidebar_hidden()));
    // Only Appearance and Language can be entered. Choose Dark.
    keys("right left right down down enter", cx);
    assert!(!menu(cx));
    assert_eq!(
        cx.update(|_, cx| prefs::get(cx).appearance),
        Appearance::Dark
    );
    assert!(locked(&workspace, cx));
}
