//! What becomes of the files that tabs show as the thread works in another folder, and of
//! edits as the tabs of a file close.

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;
use tern_backend::{Event, RecordedCall};
use tern_connections::servers::ServerKey;
use tern_conversation::file_save::{DEBOUNCE, SaveTarget};
use tern_core::Shell;
use tern_core::panel::PanelTab;
use tern_protocol::ids::ThreadId;
use tern_protocol::project::WRITE_FILE;

use crate::workspace::Workspace;
use crate::workspace::test_support::open_file::{
    Server, draw, open, open_file, open_window, path, target, turn_auto_save_off,
};
use crate::workspace::test_support::{self, FOLDER, SERVER, snapshot};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn select(workspace: &Entity<Workspace>, thread: &str, cx: &mut VisualTestContext) {
    let thread = Some(ThreadId(thread.into()));
    workspace.update(cx, |this, cx| this.select(thread, cx));
    draw(cx);
}

/// The user changes the file at `target` to `text`.
fn edit(
    workspace: &Entity<Workspace>,
    target: &SaveTarget,
    text: &str,
    cx: &mut VisualTestContext,
) {
    cx.update(|_, cx| {
        let save = workspace.update(cx, |this, cx| this.file_saver(cx));
        save(target, text.into(), cx);
    });
    draw(cx);
}

/// The server says that its rows are others now.
fn change_shell(
    workspace: &Entity<Workspace>,
    change: impl FnOnce(&mut Shell),
    cx: &mut VisualTestContext,
) {
    workspace.update(cx, |this, cx| {
        let mut shell = this.shell().clone();
        change(&mut shell);
        this.receive(&ServerKey(SERVER.into()), Event::Shell(snapshot(shell)), cx);
    });
}

/// Which file `write` is for, and its text. Each is in the folder that it was read in.
fn written(write: &RecordedCall) -> (&str, &str) {
    assert_eq!(write.input["cwd"], FOLDER);
    let field = |name: &str| write.input[name].as_str().unwrap();
    (field("relativePath"), field("contents"))
}

fn tabs(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PanelTab> {
    workspace.read_with(cx, |this, _| this.panel().tabs().tabs().to_vec())
}

#[test]
fn files_tabs_are_one_tree_again_once_their_thread_works_elsewhere() {
    run("elsewhere_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn elsewhere_in_scratch(cx: &mut TestAppContext) {
    let (workspace, server, cx) = open_window(cx);
    let mut server: Server = server.of_files();
    let own = format!("{FOLDER}/own.rs");
    let two = path().replace("one", "two");
    for shown in [path(), two] {
        cx.update(|window, cx| workspace.update(cx, |this, cx| this.open_files_tab(window, cx)));
        workspace.update(cx, |this, cx| {
            this.await_file_here(&shown, cx);
            open(this, &shown, "before", cx);
        });
        draw(cx);
    }
    let shown = tabs(&workspace, cx);
    assert!(matches!(
        shown[..],
        [PanelTab::Files(_), PanelTab::Files(_)]
    ));
    workspace.update(cx, |this, cx| {
        open(this, &own, "before", cx);
        this.change_tabs_here(crate::state::TabChange::Activate(shown[1].clone()), cx);
    });
    edit(&workspace, &target(), "waits", cx);
    server.idle(cx);

    change_shell(
        &workspace,
        |shell| shell.threads[0].worktree_path = Some("/worktree".into()),
        cx,
    );
    // At once, to where it was read.
    assert_eq!(written(&server.call(WRITE_FILE, cx)), ("one.rs", "waits"));
    draw(cx);
    // The one in front stays with its tree. A file in a tab of its own stays as it is.
    assert_eq!(
        tabs(&workspace, cx),
        [shown[1].clone(), PanelTab::File(own)]
    );
    assert!(workspace.read_with(cx, |this, _| this.active_file().is_none()));
}

#[test]
fn edits_are_asked_about_as_the_last_tab_of_their_file_closes() {
    run("last_tab_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn last_tab_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = open_file(cx);
    turn_auto_save_off(cx);
    select(&workspace, "b", cx);
    workspace.update(cx, |this, cx| open(this, &path(), "before", cx));
    draw(cx);
    edit(&workspace, &target(), "edited", cx);

    // The other thread still has it open.
    let close = |cx: &mut VisualTestContext| {
        let tab = PanelTab::File(path());
        workspace.update(cx, |this, cx| this.close_panel_tab(&tab, cx));
        draw(cx);
    };
    close(cx);
    assert_eq!(tabs(&workspace, cx), []);
    select(&workspace, "a", cx);
    close(cx);
    assert_eq!(tabs(&workspace, cx), [PanelTab::File(path())]);
    let unsaved = workspace.read_with(cx, |this, _| this.state.file_saves().unsaved());
    assert_eq!(unsaved, [target()]);
}

#[test]
fn what_is_typed_behind_a_write_follows_it_though_the_folder_changed() {
    run("behind_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn behind_in_scratch(cx: &mut TestAppContext) {
    // The thread works elsewhere, or its whole project is in another folder.
    let changes: [fn(&mut Shell); 2] = [
        |shell| shell.threads[0].worktree_path = Some("/worktree".into()),
        |shell| shell.projects[0].workspace_root = "/moved".into(),
    ];
    let (workspace, server, cx) = open_window(cx);
    let mut server: Server = server.of_files();
    let folders = workspace.read_with(cx, |this, _| this.shell().clone());
    for (change, moves) in changes.into_iter().zip([false, true]) {
        cx.update(|window, cx| workspace.update(cx, |this, cx| this.open_files_tab(window, cx)));
        workspace.update(cx, |this, cx| {
            this.await_file_here(&path(), cx);
            open(this, &path(), "before", cx);
        });
        draw(cx);
        edit(&workspace, &target(), "one", cx);
        cx.executor().advance_clock(DEBOUNCE);
        let write = server.call(WRITE_FILE, cx);
        assert_eq!(written(&write), ("one.rs", "one"));
        edit(&workspace, &target(), "two", cx);

        change_shell(&workspace, change, cx);
        server.idle(cx);
        // The file of a project that moved is not there any more, so it stays open.
        let alone = PanelTab::File(path());
        assert_eq!(tabs(&workspace, cx).contains(&alone), moves);
        write.answer(Ok(json!({ "relativePath": "one.rs" })));
        cx.run_until_parked();
        cx.executor().advance_clock(DEBOUNCE);
        assert_eq!(server.writes(cx), "two");
        let unsaved = workspace.read_with(cx, |this, _| this.state.file_saves().unsaved());
        assert_eq!(unsaved, []);

        change_shell(&workspace, |shell| *shell = folders.clone(), cx);
        for tab in tabs(&workspace, cx) {
            workspace.update(cx, |this, cx| this.close_panel_tab(&tab, cx));
        }
        draw(cx);
    }
}

#[test]
fn an_edit_that_waits_as_its_project_moves_is_written_where_it_was_read() {
    run("waits_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn waits_in_scratch(cx: &mut TestAppContext) {
    let (workspace, server, cx) = open_window(cx);
    let mut server: Server = server.of_files();
    let other = path().replace("one", "two");
    for shown in [path(), other] {
        cx.update(|window, cx| workspace.update(cx, |this, cx| this.open_files_tab(window, cx)));
        workspace.update(cx, |this, cx| {
            this.await_file_here(&shown, cx);
            open(this, &shown, "before", cx);
        });
        draw(cx);
    }
    edit(&workspace, &target(), "edited", cx);
    change_shell(
        &workspace,
        |shell| shell.projects[0].workspace_root = "/moved".into(),
        cx,
    );
    server.idle(cx);
    draw(cx);
    // It has a tab of its own, and the file without an edit is gone from its tree.
    let tabs = tabs(&workspace, cx);
    assert!(matches!(&tabs[..], [one, PanelTab::Files(_)] if *one == PanelTab::File(path())));
    cx.executor().advance_clock(DEBOUNCE);
    assert_eq!(written(&server.call(WRITE_FILE, cx)), ("one.rs", "edited"));
}

#[test]
fn a_file_in_two_panels_is_compared_with_the_disk_until_both_closed() {
    run("two_panels_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn two_panels_in_scratch(cx: &mut TestAppContext) {
    let (workspace, server, cx) = open_file(cx);
    let mut server: Server = server.of_files();
    turn_auto_save_off(cx);
    select(&workspace, "b", cx);
    workspace.update(cx, |this, cx| {
        open(this, &path(), "before", cx);
        this.close_panel_tab(&PanelTab::File(path()), cx);
    });
    select(&workspace, "a", cx);
    edit(&workspace, &target(), "edited", cx);
    workspace.update(cx, |this, cx| this.save_active_file(cx));
    // Had it been let go with the first, the save would write without a look.
    server.reads("theirs", cx);
    server.idle(cx);
    let changed = workspace.read_with(cx, |this, _| {
        this.state.file_saves().standing(&target()).changed_on_disk
    });
    assert!(changed);

    // Closed everywhere, it opens as it is then.
    workspace.update(cx, |this, cx| {
        this.change_saves(crate::state::SaveChange::Discard(target()), cx);
        this.close_panel_tab(&PanelTab::File(path()), cx);
        open(this, &path(), "theirs", cx);
    });
    edit(&workspace, &target(), "mine", cx);
    workspace.update(cx, |this, cx| this.save_active_file(cx));
    server.reads("theirs", cx);
    assert_eq!(server.call(WRITE_FILE, cx).input["contents"], "mine");
}
