//! With auto save off, an edit waits for the user to save it, what would
//! let it go asks first, and a file that changed on disk is not
//! overwritten without asking.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Context, Entity, TestAppContext, VisualTestContext, px, size};
use tern_backend::{Backend, Event};
use tern_connections::servers::ServerKey;
use tern_conversation::file_save::SaveTarget;
use tern_core::panel::PanelTab;
use tern_protocol::ids::ThreadId;
use tern_protocol::project::{READ_FILE, ReadFileResult};

use crate::prefs;
use crate::state::SaveChange;
use crate::workspace::test_support::{self, FOLDER, SERVER};
use crate::workspace::{Links, Workspace};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn target() -> SaveTarget {
    SaveTarget::of_read(SERVER, FOLDER, "one.rs", false, false).unwrap()
}

fn tab() -> PanelTab {
    PanelTab::File(format!("{FOLDER}/one.rs"))
}

/// A window on the thread `a`, with auto save off and `one.rs` open.
fn open_window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = test_support::open_window(cx);
    cx.simulate_resize(size(px(1400.), px(800.)));
    cx.update(|_, cx| {
        cx.set_global(Links(workspace.downgrade()));
        prefs::set_auto_save(false, cx);
        workspace.update(cx, |this, cx| {
            this.select(Some(ThreadId("a".into())), cx);
            read(this, "on disk", cx);
        });
    });
    draw(cx);
    (workspace, cx)
}

/// Opens `one.rs`, as the server reads it with `contents`.
fn read(this: &mut Workspace, contents: &str, cx: &mut Context<Workspace>) {
    let path = format!("{FOLDER}/one.rs");
    this.read_for_panel(FOLDER.into(), path.clone(), None, cx);
    let read = Event::FileRead {
        cwd: FOLDER.into(),
        path,
        line: None,
        result: Ok(ReadFileResult {
            relative_path: "one.rs".into(),
            contents: contents.into(),
            truncated: false,
            read_only: false,
        }),
    };
    this.receive(&ServerKey(SERVER.into()), read, cx);
}

fn reread(workspace: &Entity<Workspace>, contents: &str, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| read(this, contents, cx));
    draw(cx);
}

/// The user changes the file to `text`.
fn edit(workspace: &Entity<Workspace>, text: &str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        let save = workspace.update(cx, |this, cx| this.file_saver(cx));
        save(&target(), text.into(), cx);
    });
    draw(cx);
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn click(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx.update(|window, _| window.find(id).bounds().center());
    cx.simulate_click(at, Default::default());
    draw(cx);
}

fn close_tab(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| this.close_panel_tab(&tab(), cx));
    draw(cx);
}

/// The edits not saved, and whether a save went to the server. The test
/// server answers none, so each save fails.
fn state(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Option<String>, bool) {
    workspace.read_with(cx, |this, _| {
        let save = this.state.file_saves().standing(&target());
        (save.unconfirmed.map(str::to_owned), save.failure.is_some())
    })
}

fn tab_open(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    workspace.read_with(cx, |this, _| this.panel().tabs().contains(&tab()))
}

#[test]
fn closing_the_tab_of_an_edit_not_saved_asks_first() {
    run("close_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn close_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    // A tab with nothing to save closes without asking.
    close_tab(&workspace, cx);
    assert!(!tab_open(&workspace, cx));
    reread(&workspace, "on disk", cx);

    edit(&workspace, "edited", cx);
    // Nothing is written on its own, and the tab shows the mark.
    assert_eq!(state(&workspace, cx), (Some("edited".into()), false));

    // Cancel leaves both as they were.
    close_tab(&workspace, cx);
    click("dialog-cancel", cx);
    assert!(tab_open(&workspace, cx));
    assert_eq!(state(&workspace, cx), (Some("edited".into()), false));

    // Don't Save lets the edits go with the tab.
    close_tab(&workspace, cx);
    click("unsaved-discard", cx);
    assert!(!tab_open(&workspace, cx));
    assert_eq!(state(&workspace, cx), (None, false));

    // Save tries to write them first. The test server writes nothing, so
    // the tab stays and the question comes back, where Don't Save still
    // lets them go.
    reread(&workspace, "on disk", cx);
    edit(&workspace, "edited again", cx);
    close_tab(&workspace, cx);
    click("unsaved-save", cx);
    assert!(tab_open(&workspace, cx));
    assert!(state(&workspace, cx).1);
    click("unsaved-discard", cx);
    assert!(!tab_open(&workspace, cx));
    assert_eq!(state(&workspace, cx), (None, false));
}

#[test]
fn the_close_tab_shortcut_asks_first_and_cancel_keeps_the_panel() {
    run("close_shortcut_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn close_shortcut_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| crate::keymap::apply(cx));
    edit(&workspace, "edited", cx);
    cx.update(|window, cx| {
        let focus = workspace.read(cx).stage.panels.file_focus.clone();
        window.focus(&focus, cx);
    });
    draw(cx);
    let shown = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| this.panel().tabs().is_shown())
    };

    // Cancel keeps the tab, its edits and the panel.
    cx.simulate_keystrokes(crate::keymap::primary_key!("w"));
    draw(cx);
    click("dialog-cancel", cx);
    assert!(tab_open(&workspace, cx));
    assert!(shown(cx));
    assert_eq!(state(&workspace, cx), (Some("edited".into()), false));

    // Don't Save closes the last tab, which puts the panel away.
    cx.simulate_keystrokes(crate::keymap::primary_key!("w"));
    draw(cx);
    click("unsaved-discard", cx);
    assert!(!tab_open(&workspace, cx));
    assert!(!shown(cx));
}

#[test]
fn the_save_shortcut_and_turning_auto_save_on_write_the_edits() {
    run("save_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn save_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    edit(&workspace, "edited", cx);
    assert_eq!(state(&workspace, cx), (Some("edited".into()), false));
    workspace.update(cx, |this, cx| this.save_active_file(cx));
    draw(cx);
    assert!(state(&workspace, cx).1);
    workspace.update(cx, |this, cx| {
        this.change_saves(SaveChange::Discard(target()), cx)
    });

    // Past the pause in typing, turning auto save on writes at once.
    edit(&workspace, "waiting", cx);
    cx.executor()
        .advance_clock(tern_conversation::file_save::DEBOUNCE);
    assert_eq!(state(&workspace, cx), (Some("waiting".into()), false));
    cx.update(|_, cx| prefs::set_auto_save(true, cx));
    draw(cx);
    assert!(state(&workspace, cx).1);
}

#[test]
fn switching_threads_keeps_the_edits_and_leaving_asks_first() {
    run("leave_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn leave_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    edit(&workspace, "edited", cx);
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("b".into())), cx));
    draw(cx);
    assert_eq!(state(&workspace, cx), (Some("edited".into()), false));
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
    draw(cx);
    assert!(tab_open(&workspace, cx));

    // Quitting asks, and Cancel stays.
    assert!(!cx.update(|_, cx| crate::workspace::close_when_saved(cx)));
    draw(cx);
    click("dialog-cancel", cx);
    assert_eq!(state(&workspace, cx), (Some("edited".into()), false));

    // So does switching servers, which closes the panels.
    let other = ServerKey("wss://other.invalid".into());
    workspace.update(cx, |this, cx| {
        this.add_server(&other, Backend::unconnected(), Default::default(), cx);
        this.switch_server(other.clone(), |_, _| {}, cx);
    });
    draw(cx);
    assert!(workspace.read_with(cx, |this, _| {
        this.servers().is_active(&ServerKey(SERVER.into()))
    }));
    click("unsaved-discard", cx);
    assert!(workspace.read_with(cx, |this, _| this.servers().is_active(&other)));
    assert_eq!(state(&workspace, cx), (None, false));
    assert!(!tab_open(&workspace, cx));
}

#[test]
fn pairing_again_asks_and_keeps_the_edits_on_the_new_connection() {
    run("pair_again_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn pair_again_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    edit(&workspace, "edited", cx);
    // Pairing again with the server on screen asks before its panels close.
    workspace.update(cx, |this, cx| {
        let endpoint = tern_core::Endpoint {
            origin: SERVER.into(),
            bearer_token: "again".into(),
        };
        this.connect(endpoint, cx);
    });
    draw(cx);
    click("dialog-cancel", cx);
    assert!(tab_open(&workspace, cx));
    assert_eq!(state(&workspace, cx), (Some("edited".into()), false));

    // The new connection carries the edits still waiting.
    let (backend, mut calls) = Backend::record_calls();
    workspace.update(cx, |this, cx| {
        let started = Ok((backend, tokio::sync::mpsc::unbounded_channel()));
        this.finish_start(ServerKey(SERVER.into()), "again".into(), started, cx);
    });
    assert_eq!(state(&workspace, cx), (Some("edited".into()), false));
    calls();
    workspace.update(cx, |this, cx| {
        this.change_saves(SaveChange::Save(target()), cx)
    });
    // The save looks at the file first.
    let asked: Vec<_> = calls().iter().map(|call| call.method).collect();
    assert_eq!(asked, [READ_FILE]);
}

#[test]
fn a_file_changed_on_disk_is_not_overwritten_without_asking() {
    run("disk_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn disk_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let changed = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| {
            this.state.file_saves().standing(&target()).changed_on_disk
        })
    };
    edit(&workspace, "edited", cx);
    // Opened again after it changed on disk: the edits still show, and the
    // user chooses.
    reread(&workspace, "changed on disk", cx);
    assert!(changed(&workspace, cx));
    assert_eq!(state(&workspace, cx), (Some("edited".into()), false));

    // Reload shows the file on disk and lets the edits go.
    click("file-reload", cx);
    assert!(!changed(&workspace, cx));
    assert_eq!(state(&workspace, cx), (None, false));
    let text = cx.update(|_, cx| workspace.read(cx).active_file().unwrap().text(cx));
    assert_eq!(text, "changed on disk");
    // Showing it again is no edit.
    edit(&workspace, "changed on disk", cx);
    assert_eq!(state(&workspace, cx), (None, false));

    // Overwrite keeps the edits and writes them.
    edit(&workspace, "mine", cx);
    reread(&workspace, "changed twice", cx);
    assert!(changed(&workspace, cx));
    click("file-overwrite", cx);
    assert!(!changed(&workspace, cx));
    assert_eq!(state(&workspace, cx), (Some("mine".into()), true));
}
