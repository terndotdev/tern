//! Every way an edit reaches the disk, and every way it is held back.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Context, Entity, Global, IntoElement, Modifiers, Render, TestAppContext,
    VisualTestContext, Window, point, px, size,
};
use serde_json::json;
use tern_backend::{Backend, ConnectionStatus, Event, RecordedCall};
use tern_connections::saved;
use tern_connections::servers::ServerKey;
use tern_connections_view::connect::remove_server;
use tern_conversation::file_save::{DEBOUNCE, SaveTarget};
use tern_core::panel::PanelTab;
use tern_core::{Endpoint, RpcError};
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::project::{READ_FILE, WRITE_FILE};
use tern_ui::number_setting::NumberSetting;

use super::{Workspace, finish_file_saves};
use crate::prefs;
use crate::state::{Leave, QUIT_WAIT};
use crate::workspace::events::Incoming;
use crate::workspace::test_support::open_file::{
    Server, draw, file, open, open_file, path, target, turn_auto_save_off,
};
use crate::workspace::test_support::{self, SERVER};

/// How long the connection of a removed server waits for a write.
const FINISH_WAIT: Duration = Duration::from_secs(10);

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// The user changes the file to `text`.
fn edit(workspace: &Entity<Workspace>, text: &str, cx: &mut VisualTestContext) {
    edit_at(workspace, &target(), text, cx);
}

fn edit_at(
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

/// The user stops typing for as long as auto save waits for.
fn pause(cx: &mut VisualTestContext) {
    pass(DEBOUNCE, cx);
}

/// Lets the timers of the window run for `time`.
fn pass(time: Duration, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(time);
    draw(cx);
}

/// The user turns auto save on or off in the settings.
fn turn_auto_save(on: bool, cx: &mut VisualTestContext) {
    cx.update(|_, cx| prefs::set_auto_save(on, cx));
    draw(cx);
}

fn save(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| this.save_active_file(cx));
}

fn click(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx.update(|window, _| window.find(id).bounds().center());
    cx.simulate_click(at, Default::default());
    draw(cx);
}

fn tab() -> PanelTab {
    PanelTab::File(path())
}

fn close_tab(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| this.close_panel_tab(&tab(), cx));
    draw(cx);
}

fn tab_open(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    workspace.read_with(cx, |this, _| this.panel().tabs().contains(&tab()))
}

/// Opens the file again, which the server reads as `contents`.
fn reopen(workspace: &Entity<Workspace>, contents: &str, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| open(this, &path(), contents, cx));
    draw(cx);
}

/// The edits that are not written yet.
fn waiting(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |this, _| {
        let save = this.state.file_saves().standing(&target());
        save.unconfirmed.map(str::to_owned)
    })
}

/// Whether the last write of the edits failed.
fn failed(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    workspace.read_with(cx, |this, _| {
        this.state
            .file_saves()
            .standing(&target())
            .failure
            .is_some()
    })
}

/// Whether the user has to choose between the edits and the file on disk.
fn changed_on_disk(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    workspace.read_with(cx, |this, _| {
        this.state.file_saves().standing(&target()).changed_on_disk
    })
}

fn text_of(write: &RecordedCall) -> &str {
    write.input["contents"].as_str().unwrap()
}

/// Answers that the file is written.
fn accept(write: RecordedCall, cx: &mut VisualTestContext) {
    write.answer(Ok(json!({ "relativePath": "one.rs" })));
    draw(cx);
}

/// Refuses the write the window waits on.
#[track_caller]
fn refuse(server: &mut Server, cx: &mut VisualTestContext) {
    let why = json!({ "failure": "operation_failed", "message": "It failed." });
    server
        .call(WRITE_FILE, cx)
        .answer(Err(RpcError::Failed(why)));
    draw(cx);
}

/// A window with `one.rs` open.
fn open_window(cx: &mut TestAppContext) -> (Entity<Workspace>, Server, &mut VisualTestContext) {
    let (workspace, server, cx) = open_file(cx);
    (workspace, server.of_files(), cx)
}

#[test]
fn auto_save_writes_once_the_user_pauses() {
    run("paused_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn paused_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    edit(&workspace, "a", cx);
    // Typing on puts the write off.
    let half = DEBOUNCE / 2;
    pass(half, cx);
    edit(&workspace, "ab", cx);
    pass(half, cx);
    server.idle(cx);
    pass(half, cx);
    assert_eq!(server.writes(cx), "ab");
    assert_eq!(waiting(&workspace, cx), None);
    pause(cx);
    server.idle(cx);
}

#[test]
fn what_is_typed_while_a_write_is_under_way_follows_it() {
    run("typed_meanwhile_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn typed_meanwhile_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    edit(&workspace, "a", cx);
    pause(cx);
    let write = server.call(WRITE_FILE, cx);
    assert_eq!(text_of(&write), "a");
    edit(&workspace, "b", cx);
    pause(cx);
    // One write at a time.
    server.idle(cx);
    accept(write, cx);
    assert_eq!(server.writes(cx), "b");

    // It waits for the pause though a write ends within it.
    edit(&workspace, "c", cx);
    pause(cx);
    let write = server.call(WRITE_FILE, cx);
    edit(&workspace, "d", cx);
    accept(write, cx);
    server.idle(cx);
    pause(cx);
    assert_eq!(server.writes(cx), "d");

    // It goes after a write that failed too.
    edit(&workspace, "e", cx);
    pause(cx);
    let write = server.call(WRITE_FILE, cx);
    edit(&workspace, "f", cx);
    write.answer(Err(RpcError::Interrupted));
    draw(cx);
    pause(cx);
    assert_eq!(server.writes(cx), "f");
    assert_eq!(waiting(&workspace, cx), None);
}

#[test]
fn a_write_that_failed_is_kept_and_tried_again_once_the_user_does_something() {
    run("failed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn failed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    let fail = |text: &str, server: &mut Server, cx: &mut VisualTestContext| {
        edit(&workspace, text, cx);
        pause(cx);
        refuse(server, cx);
        assert!(failed(&workspace, cx));
        pause(cx);
        server.idle(cx);
        assert_eq!(waiting(&workspace, cx).as_deref(), Some(text));
    };
    fail("saved", &mut server, cx);
    save(&workspace, cx);
    assert_eq!(server.writes(cx), "saved");

    fail("typed", &mut server, cx);
    edit(&workspace, "typed on", cx);
    pause(cx);
    assert_eq!(server.writes(cx), "typed on");

    fail("left", &mut server, cx);
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("b".into())), cx));
    assert_eq!(server.writes(cx), "left");
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));

    // Closing the tab tries once more, and one that fails again shows as the file
    // opens again.
    fail("closed", &mut server, cx);
    close_tab(&workspace, cx);
    refuse(&mut server, cx);
    assert!(!tab_open(&workspace, cx));
    reopen(&workspace, "typed on", cx);
    let shown = workspace.read_with(cx, |this, cx| this.active_file().unwrap().text(cx));
    assert_eq!(shown, "closed");
    assert!(failed(&workspace, cx));
    close_tab(&workspace, cx);
    assert_eq!(server.writes(cx), "closed");
    assert_eq!(waiting(&workspace, cx), None);
}

#[test]
fn leaving_a_file_writes_its_edits_at_once() {
    run("left_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn left_in_scratch(cx: &mut TestAppContext) {
    type Leave = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
    let (workspace, mut server, cx) = open_window(cx);
    let ways: [(&str, Leave); 4] = [
        ("saved", |this, _, cx| this.save_active_file(cx)),
        ("tab closed", |this, _, cx| this.close_panel_tab(&tab(), cx)),
        ("other thread", |this, _, cx| {
            this.select(Some(ThreadId("b".into())), cx)
        }),
        ("new thread", |this, _, cx| {
            this.new_thread(ProjectId("project".into()), cx)
        }),
    ];
    for (way, leave) in ways {
        workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
        reopen(&workspace, "before", cx);
        edit(&workspace, way, cx);
        server.idle(cx);
        cx.update(|window, cx| workspace.update(cx, |this, cx| leave(this, window, cx)));
        assert_eq!(server.writes(cx), way);
        assert_eq!(waiting(&workspace, cx), None, "{way}");
    }

    // What was typed behind a write goes after it, though the tab is gone.
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
    reopen(&workspace, "before", cx);
    edit(&workspace, "a", cx);
    pause(cx);
    let write = server.call(WRITE_FILE, cx);
    edit(&workspace, "b", cx);
    close_tab(&workspace, cx);
    assert!(!tab_open(&workspace, cx));
    server.idle(cx);
    accept(write, cx);
    assert_eq!(server.writes(cx), "b");
}

#[test]
fn a_files_tab_writes_the_edits_of_a_file_that_makes_way() {
    run("files_tab_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn files_tab_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    close_tab(&workspace, cx);
    // Has the Files tab on screen show the file at `path`.
    let show = |path: String, cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| {
            this.await_file_here(&path, cx);
            open(this, &path, "before", cx);
        });
        draw(cx);
    };
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.open_files_tab(window, cx)));
    show(path(), cx);

    edit(&workspace, "other file", cx);
    show(path().replace("one", "two"), cx);
    assert_eq!(server.writes(cx), "other file");

    show(path(), cx);
    edit(&workspace, "tab closed", cx);
    workspace.update(cx, |this, cx| {
        let id = this.panel().files_tabs()[0].id();
        this.close_panel_tab(&PanelTab::Files(id), cx);
    });
    assert_eq!(server.writes(cx), "tab closed");

    // The tree goes to the folder the thread works in now.
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.open_files_tab(window, cx)));
    show(path(), cx);
    edit(&workspace, "other folder", cx);
    workspace.update(cx, |this, cx| {
        let elsewhere = |shell: &mut tern_core::Shell| {
            shell.threads[0].worktree_path = Some("/worktree".into());
        };
        this.change_shell(elsewhere, cx);
    });
    assert_eq!(server.writes(cx), "other folder");
}

#[test]
fn each_server_gets_the_edits_of_its_own_files() {
    run("servers_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn servers_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    let key = ServerKey("wss://other.invalid".into());
    let (backend, calls) = Backend::record_calls();
    let mut other = Server::new(calls).of_files();
    workspace.update(cx, |this, cx| {
        this.add_server(&key, backend, Default::default(), cx);
    });
    let there = SaveTarget {
        server: key.0.clone(),
        ..target()
    };

    // The window leaves the server with an edit that waits for the pause.
    edit(&workspace, "here", cx);
    workspace.update(cx, |this, cx| {
        this.switch_server(key.clone(), |_, _| {}, cx);
    });
    let write = server.call(WRITE_FILE, cx);
    assert_eq!(text_of(&write), "here");

    // A file of the same path there is another file.
    edit_at(&workspace, &there, "there", cx);
    pause(cx);
    assert_eq!(other.writes(cx), "there");
    server.idle(cx);
    assert_eq!(waiting(&workspace, cx).as_deref(), Some("here"));
    accept(write, cx);
    assert_eq!(waiting(&workspace, cx), None);

    // Removing a server sends what waits for the pause first.
    edit_at(&workspace, &there, "last", cx);
    workspace.update(cx, |this, cx| this.drop_server(&key, cx));
    // It went before the connection ended with that, not once a task ran after it.
    let sent = other.sent();
    let sent: Vec<_> = sent.iter().map(text_of).collect();
    assert_eq!(sent, ["last"]);
}

#[test]
fn an_edit_that_an_old_connection_did_not_write_goes_through_the_new_one() {
    run("paired_again_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn paired_again_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    edit(&workspace, "a", cx);
    pause(cx);
    let write = server.call(WRITE_FILE, cx);
    edit(&workspace, "b", cx);

    let (backend, calls) = Backend::record_calls();
    let mut again = Server::new(calls).of_files();
    workspace.update(cx, |this, cx| {
        let started = Ok((backend, tokio::sync::mpsc::unbounded_channel()));
        this.finish_start(ServerKey(SERVER.into()), "again".into(), started, cx);
    });
    assert_eq!(waiting(&workspace, cx).as_deref(), Some("b"));
    // The connection it went through is gone before the server answered. What was typed
    // after it goes on at once, as leaving the server asked for it.
    drop(write);
    assert_eq!(again.writes(cx), "b");
    assert_eq!(waiting(&workspace, cx), None);
    server.idle(cx);

    // With nothing typed since, it waits until the user does something.
    edit(&workspace, "c", cx);
    pause(cx);
    drop(again.call(WRITE_FILE, cx));
    draw(cx);
    assert!(failed(&workspace, cx));
    pause(cx);
    again.idle(cx);
    assert!(!closes(&workspace, cx));
    assert_eq!(again.writes(cx), "c");
}

#[test]
fn turning_auto_save_off_holds_edits_back_and_turning_it_on_writes_them() {
    run("turned_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn turned_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    // One that waits for the pause is held back, and so is what follows it, also as
    // the thread leaves the screen.
    edit(&workspace, "a", cx);
    turn_auto_save(false, cx);
    pause(cx);
    edit(&workspace, "b", cx);
    pause(cx);
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("b".into())), cx));
    draw(cx);
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
    server.idle(cx);
    assert_eq!(waiting(&workspace, cx).as_deref(), Some("b"));
    // They are past the pause, so they go at once.
    turn_auto_save(true, cx);
    assert_eq!(server.writes(cx), "b");

    // Within the pause, they still wait for it.
    turn_auto_save(false, cx);
    edit(&workspace, "c", cx);
    turn_auto_save(true, cx);
    server.idle(cx);
    pause(cx);
    assert_eq!(server.writes(cx), "c");

    // A write under way goes on, and what was typed behind it is held back.
    edit(&workspace, "d", cx);
    pause(cx);
    let write = server.call(WRITE_FILE, cx);
    edit(&workspace, "e", cx);
    turn_auto_save(false, cx);
    accept(write, cx);
    pause(cx);
    server.idle(cx);
    assert_eq!(waiting(&workspace, cx).as_deref(), Some("e"));
    turn_auto_save(true, cx);
    assert_eq!(server.writes(cx), "e");

    // One that failed is not tried again by that.
    edit(&workspace, "f", cx);
    pause(cx);
    refuse(&mut server, cx);
    turn_auto_save(false, cx);
    turn_auto_save(true, cx);
    pause(cx);
    server.idle(cx);
    assert!(failed(&workspace, cx));
}

#[test]
fn with_auto_save_off_a_save_reads_the_file_before_it_writes() {
    run("compared_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn compared_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    turn_auto_save_off(cx);
    edit(&workspace, "a", cx);
    save(&workspace, cx);
    server.reads("before", cx);
    assert_eq!(server.writes(cx), "a");

    // A read without an answer fails the save, which the user asks for again.
    edit(&workspace, "b", cx);
    save(&workspace, cx);
    server
        .call(READ_FILE, cx)
        .answer(Err(RpcError::Interrupted));
    server.idle(cx);
    assert!(failed(&workspace, cx));
    save(&workspace, cx);
    server.reads("a", cx);
    assert_eq!(server.writes(cx), "b");

    // One that changed on disk waits for the user, also with auto save on again.
    edit(&workspace, "c", cx);
    save(&workspace, cx);
    server.reads("theirs", cx);
    assert!(changed_on_disk(&workspace, cx));
    turn_auto_save(true, cx);
    pause(cx);
    server.idle(cx);
    turn_auto_save(false, cx);
    workspace.update(cx, |this, cx| this.overwrite_file(cx));
    // It is read once more, should it change again.
    server.reads("theirs", cx);
    assert_eq!(server.writes(cx), "c");

    // Nothing to compare with, so the user's choice writes it.
    edit(&workspace, "d", cx);
    save(&workspace, cx);
    server.call(READ_FILE, cx).answer(Ok(file("cut", true)));
    draw(cx);
    assert!(changed_on_disk(&workspace, cx));
    workspace.update(cx, |this, cx| this.overwrite_file(cx));
    assert_eq!(server.writes(cx), "d");

    // A change that was seen as the file opened again, with no save stopped by it, is
    // written over as auto save comes on.
    edit(&workspace, "e", cx);
    pause(cx);
    reopen(&workspace, "theirs", cx);
    assert!(changed_on_disk(&workspace, cx));
    turn_auto_save(true, cx);
    assert_eq!(server.writes(cx), "e");
    assert!(!changed_on_disk(&workspace, cx));
}

#[test]
fn a_tab_closes_once_the_save_it_asked_about_is_written() {
    run("asked_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn asked_in_scratch(cx: &mut TestAppContext) {
    const LOOK: Duration = Duration::from_millis(50);
    let (workspace, mut server, cx) = open_window(cx);
    turn_auto_save_off(cx);
    edit(&workspace, "a", cx);
    close_tab(&workspace, cx);
    server.idle(cx);
    click("unsaved-save", cx);
    server.reads("before", cx);
    pass(LOOK, cx);
    assert!(tab_open(&workspace, cx));
    // The server refuses, so it asks again.
    refuse(&mut server, cx);
    pass(LOOK, cx);
    assert!(tab_open(&workspace, cx));
    click("unsaved-save", cx);
    server.reads("before", cx);
    assert_eq!(server.writes(cx), "a");
    pass(LOOK, cx);
    assert!(!tab_open(&workspace, cx));

    reopen(&workspace, "a", cx);
    edit(&workspace, "b", cx);
    close_tab(&workspace, cx);
    click("unsaved-discard", cx);
    assert!(!tab_open(&workspace, cx));
    assert_eq!(waiting(&workspace, cx), None);
    server.idle(cx);
}

/// How often tern would have ended.
#[derive(Default)]
struct Left(usize);

impl Global for Left {}

/// Has tern end to open again, which a test hears of.
fn leave(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        if !cx.has_global::<Left>() {
            cx.set_global(Left::default());
            cx.on_app_restart(|cx| cx.global_mut::<Left>().0 += 1)
                .detach();
        }
        workspace.update(cx, |this, cx| this.leave(Leave::Restart, cx));
    });
}

/// Whether the window closes at once.
fn closes(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    workspace.update(cx, |this, cx| this.may_close(cx))
}

/// How often tern ended in the `time` after it was asked for or last looked at.
fn times_left(time: Duration, cx: &mut VisualTestContext) -> usize {
    pass(time, cx);
    cx.update(|_, cx| std::mem::take(cx.default_global::<Left>()).0)
}

/// Whether it did.
fn left(time: Duration, cx: &mut VisualTestContext) -> bool {
    let times = times_left(time, cx);
    assert!(times < 2);
    times == 1
}

#[test]
fn tern_ends_once_the_last_edits_are_written() {
    run("quit_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn quit_in_scratch(cx: &mut TestAppContext) {
    const LOOK: Duration = Duration::from_millis(50);
    let (workspace, mut server, cx) = open_window(cx);
    assert!(closes(&workspace, cx));

    edit(&workspace, "a", cx);
    leave(&workspace, cx);
    // At once, without the pause.
    let write = server.call(WRITE_FILE, cx);
    assert_eq!(text_of(&write), "a");
    assert!(!left(LOOK, cx));
    accept(write, cx);
    assert!(left(LOOK, cx));

    // What is typed behind a write that is under way is waited for too.
    edit(&workspace, "b", cx);
    pause(cx);
    let write = server.call(WRITE_FILE, cx);
    edit(&workspace, "c", cx);
    leave(&workspace, cx);
    accept(write, cx);
    assert!(!left(LOOK, cx));
    assert_eq!(server.writes(cx), "c");
    assert!(left(LOOK, cx));

    // One that failed is tried once more, and does not hold tern back after that.
    edit(&workspace, "d", cx);
    pause(cx);
    refuse(&mut server, cx);
    leave(&workspace, cx);
    assert!(!left(LOOK, cx));
    refuse(&mut server, cx);
    assert!(left(LOOK, cx));

    // Nor does a server that never answers.
    edit(&workspace, "e", cx);
    leave(&workspace, cx);
    let _unanswered = server.call(WRITE_FILE, cx);
    assert!(!left(LOOK, cx));
    assert!(!left(QUIT_WAIT / 2, cx));
    assert!(left(QUIT_WAIT / 2, cx));
}

#[test]
fn tern_ends_as_often_as_it_is_asked_to() {
    run("twice_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn twice_in_scratch(cx: &mut TestAppContext) {
    const LOOK: Duration = Duration::from_millis(50);
    let (workspace, mut server, cx) = open_window(cx);
    edit(&workspace, "a", cx);
    leave(&workspace, cx);
    let write = server.call(WRITE_FILE, cx);
    // The one before does not stand for the next, which can end tern for another reason.
    leave(&workspace, cx);
    assert!(!closes(&workspace, cx));
    assert!(!left(LOOK, cx));
    accept(write, cx);
    assert_eq!(times_left(LOOK, cx), 2);
    assert!(closes(&workspace, cx));
}

/// A row of the settings whose server takes a while.
struct Number;

impl Number {
    const SAVES_IN: Duration = Duration::from_millis(500);
}

impl Render for Number {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        NumberSetting {
            id: "number".into(),
            label: "Number",
            help: "",
            value: Some(7),
            range: 1..=90,
            default: 7,
            step: 1,
            unit: None,
            can_be_off: false,
            save: Rc::new(|_, cx| {
                let saved = cx.background_executor().timer(Self::SAVES_IN);
                cx.spawn(async move |_| {
                    saved.await;
                    Ok(())
                })
            }),
        }
    }
}

#[test]
fn tern_ends_once_a_number_stepped_to_in_the_settings_is_saved() {
    run("number_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn number_in_scratch(cx: &mut TestAppContext) {
    const LOOK: Duration = Duration::from_millis(50);
    let (workspace, mut server, _) = open_window(cx);
    let (_, cx) = cx.add_window_view(|window, cx| {
        let number = cx.new(|_| Number);
        Root::new(number, window, cx)
    });
    cx.simulate_resize(size(px(600.), px(400.)));
    draw(cx);
    cx.simulate_click(point(px(580.), px(32.)), Modifiers::none());
    draw(cx);
    cx.simulate_keystrokes("up");
    assert!(!closes(&workspace, cx));
    leave(&workspace, cx);
    assert!(!left(LOOK, cx));
    assert!(left(Number::SAVES_IN, cx));

    // With a file on its way too, tern waits for both.
    edit(&workspace, "a", cx);
    cx.simulate_keystrokes("up");
    leave(&workspace, cx);
    let write = server.call(WRITE_FILE, cx);
    assert!(!left(Number::SAVES_IN, cx));
    accept(write, cx);
    assert!(left(LOOK, cx));
}

#[test]
fn with_auto_save_off_tern_ends_once_the_user_answered() {
    run("quit_asks_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn quit_asks_in_scratch(cx: &mut TestAppContext) {
    const LOOK: Duration = Duration::from_millis(50);
    let (workspace, mut server, cx) = open_window(cx);
    turn_auto_save_off(cx);
    edit(&workspace, "a", cx);
    leave(&workspace, cx);
    draw(cx);
    server.idle(cx);
    click("unsaved-save", cx);
    server.reads("before", cx);
    refuse(&mut server, cx);
    // It asks again rather than letting the edit go.
    assert!(!left(LOOK, cx));
    click("unsaved-save", cx);
    server.reads("before", cx);
    assert_eq!(server.writes(cx), "a");
    pass(LOOK, cx);
    assert!(left(LOOK, cx));

    edit(&workspace, "b", cx);
    leave(&workspace, cx);
    draw(cx);
    click("unsaved-discard", cx);
    assert!(left(LOOK, cx));
    server.idle(cx);
}

#[test]
fn an_end_that_nobody_was_asked_about_writes_every_edit() {
    run("ended_in_scratch");
    run("ended_with_auto_save_off_in_scratch");
    run("ended_after_a_failure_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn ended_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    edit(&workspace, "a", cx);
    cx.update(|_, cx| finish_file_saves(Some(workspace.clone()), cx));
    assert_eq!(text_of(&server.call(WRITE_FILE, cx)), "a");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn ended_with_auto_save_off_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    turn_auto_save_off(cx);
    edit(&workspace, "a", cx);
    pause(cx);
    cx.update(|_, cx| finish_file_saves(Some(workspace.clone()), cx));
    // There is no time to compare it with the file first.
    assert_eq!(text_of(&server.call(WRITE_FILE, cx)), "a");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn ended_after_a_failure_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    edit(&workspace, "a", cx);
    pause(cx);
    refuse(&mut server, cx);
    cx.update(|_, cx| finish_file_saves(Some(workspace.clone()), cx));
    assert_eq!(text_of(&server.call(WRITE_FILE, cx)), "a");
}

/// The user removes the server at `key`, and nothing of it is left to see.
fn remove(workspace: &Entity<Workspace>, key: &str, cx: &mut VisualTestContext) {
    let key = ServerKey(key.into());
    workspace.update(cx, |this, cx| {
        this.drop_server(&key, cx);
        assert!(!this.servers().contains(&key));
    });
    draw(cx);
}

/// What the window says went wrong, on the form that adds a server while there is none.
fn said(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |this, _| {
        if this.servers().is_empty() {
            return this.state.connect_form().error().map(str::to_owned);
        }
        Some(this.state.notice()?.says.to_string())
    })
}

/// The files that the user is told a server went without, by their paths.
fn told(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    workspace.read_with(cx, |this, _| {
        let left = this.state.left_unsaved().into_iter();
        let files = left.flat_map(|left| left.files());
        files.map(|file| file.relative_path.clone()).collect()
    })
}

/// Asserts that the edits are written, and that the user is told of nothing.
#[track_caller]
fn assert_written(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    assert_eq!(waiting(workspace, cx), None);
    assert_eq!(said(workspace, cx), None);
    assert!(told(workspace, cx).is_empty());
}

#[test]
fn a_file_is_written_to_its_end_though_its_server_is_removed() {
    run("removed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn removed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    edit(&workspace, "a", cx);
    pause(cx);
    let write = server.call(WRITE_FILE, cx);
    edit(&workspace, "b", cx);
    let id = workspace.read_with(cx, |this, _| this.id_of(&ServerKey(SERVER.into())));
    let is_connected = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| this.runs.writes_by(id).is_some())
    };
    remove(&workspace, SERVER, cx);
    assert!(is_connected(cx));
    // For anything but its files the server is gone.
    assert!(workspace.read_with(cx, |this, _| this.runs.backend(id).is_none()));

    accept(write, cx);
    assert_eq!(server.writes(cx), "b");
    assert!(!is_connected(cx));
    assert_written(&workspace, cx);
}

#[test]
fn a_removed_server_that_does_not_answer_goes_after_a_while_with_a_word() {
    run("unanswered_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn unanswered_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    edit(&workspace, "a", cx);
    remove(&workspace, SERVER, cx);
    let unanswered = server.call(WRITE_FILE, cx);
    pass(FINISH_WAIT - Duration::from_millis(1), cx);
    assert!(told(&workspace, cx).is_empty());
    pass(Duration::from_millis(1), cx);
    assert_eq!(told(&workspace, cx), ["one.rs"]);
    // An answer that comes after all is to nobody.
    accept(unanswered, cx);
    assert_eq!(waiting(&workspace, cx).as_deref(), Some("a"));

    // As it says, the edits stay for when the server is there again. With auto save on they
    // go to it as the window comes to it.
    let (backend, calls) = Backend::record_calls();
    let mut again = Server::new(calls).of_files();
    workspace.update(cx, |this, cx| {
        let key = ServerKey(SERVER.into());
        this.add_server(&key, backend, Default::default(), cx);
        this.switch_to(&key, cx);
        open(this, &path(), "before", cx);
    });
    draw(cx);
    let shows = workspace.read_with(cx, |this, cx| this.active_file().unwrap().text(cx));
    assert_eq!(shows, "a");
    assert_eq!(again.writes(cx), "a");
    assert_eq!(waiting(&workspace, cx), None);
}

#[test]
fn a_removed_server_that_is_back_shows_the_edits_to_save_with_auto_save_off() {
    run("back_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn back_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    turn_auto_save(false, cx);
    edit(&workspace, "a", cx);
    save(&workspace, cx);
    server.reads("before", cx);
    let unanswered = server.call(WRITE_FILE, cx);
    remove(&workspace, SERVER, cx);
    pass(FINISH_WAIT, cx);
    assert_eq!(told(&workspace, cx), ["one.rs"]);
    drop(unanswered);

    let (backend, calls) = Backend::record_calls();
    let mut again = Server::new(calls).of_files();
    workspace.update(cx, |this, cx| {
        let key = ServerKey(SERVER.into());
        this.add_server(&key, backend, Default::default(), cx);
        this.switch_to(&key, cx);
        open(this, &path(), "before", cx);
    });
    pause(cx);
    let shows = workspace.read_with(cx, |this, cx| this.active_file().unwrap().text(cx));
    assert_eq!(shows, "a");
    again.idle(cx);
    save(&workspace, cx);
    again.reads("before", cx);
    assert_eq!(again.writes(cx), "a");
    assert_eq!(waiting(&workspace, cx), None);
}

#[test]
fn nothing_a_removed_server_says_comes_in_while_a_file_is_still_written_there() {
    run("unheard_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn unheard_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = test_support::open_window(cx);
    let (backend, calls) = Backend::record_calls();
    let mut server = Server::new(calls).of_files();
    let (to, events) = tokio::sync::mpsc::unbounded_channel();
    let key = ServerKey(SERVER.into());
    let id = workspace.update(cx, |this, cx| {
        let started = Ok((backend, (to.clone(), events)));
        this.finish_start(key.clone(), "token".into(), started, cx);
        this.switch_to(&key, cx);
        this.id_of(&key)
    });
    draw(cx);
    // Heard, it would have the window say so.
    let rejected = || Incoming::Backend(Box::new(Event::Status(ConnectionStatus::Unauthorized)));
    edit(&workspace, "a", cx);
    assert!(to.send(rejected()).is_ok(), "the window follows the server");
    workspace.update(cx, |this, cx| this.drop_server(&key, cx));
    draw(cx);
    let write = server.call(WRITE_FILE, cx);
    assert!(to.is_closed());
    // Also when it was taken from the channel before.
    workspace.update(cx, |this, cx| {
        this.take_in(id, rejected(), cx);
        assert!(this.runs.writes_by(id).is_some());
    });
    assert_eq!(said(&workspace, cx), None);
    accept(write, cx);
    assert_written(&workspace, cx);
}

/// Has tern fail to remove a session from what it saved.
fn break_saved_servers() {
    let kept = tern_core::dirs::config().unwrap().join("server.json");
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    std::fs::write(kept, "not what tern writes").unwrap();
}

#[test]
fn a_rejected_session_is_said_with_what_came_of_it_and_the_files_apart() {
    run("rejected_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn rejected_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    break_saved_servers();
    turn_auto_save(false, cx);
    edit(&workspace, "a", cx);
    let other = follow_other(&workspace, cx);
    edit_at(&workspace, &other, "b", cx);

    let t = tern_connections_view::text::text(tern_l10n::Locale::English);
    let other_rejected = (t.server_session_rejected)("other.invalid");
    // First the one off screen, as a notice, then the last one, on the form.
    for (origin, rejected, files) in [
        (OTHER, other_rejected.as_str(), &["two.rs"][..]),
        (SERVER, t.session_rejected, &["two.rs", "one.rs"]),
    ] {
        workspace.update(cx, |this, cx| {
            let rejected = Event::Status(ConnectionStatus::Unauthorized);
            this.receive(&ServerKey(origin.into()), rejected, cx);
        });
        assert_eq!(said(&workspace, cx).as_deref(), Some(rejected));
        assert_eq!(told(&workspace, cx), files);
        // That its session could not be removed comes later, and belongs to the first.
        draw(cx);
        let says = said(&workspace, cx).unwrap();
        assert!(says.starts_with(rejected), "{says}");
        assert!(says.contains("The saved server file is invalid"), "{says}");
        assert_eq!(told(&workspace, cx), files);
    }
    server.idle(cx);
    assert_eq!(waiting(&workspace, cx).as_deref(), Some("a"));
}

const OTHER: &str = "wss://other.invalid";

/// Has the window follow another server off screen, and gives a file there.
fn follow_other(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> SaveTarget {
    workspace.update(cx, |this, cx| {
        let (backend, _) = Backend::record_requests();
        this.add_server(&ServerKey(OTHER.into()), backend, Default::default(), cx);
    });
    SaveTarget::of_read(OTHER, "/project", "two.rs", false, false).unwrap()
}

#[test]
fn files_a_server_went_without_are_listed_as_the_user_asks() {
    run("listed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn listed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _server, cx) = open_window(cx);
    turn_auto_save(false, cx);
    let edit_many = |origin: &str, count: usize, cx: &mut VisualTestContext| {
        for file in 0..count {
            let path = format!("src/{file}/mod.rs");
            let target = SaveTarget::of_read(origin, "/project", &path, false, false);
            edit_at(&workspace, &target.unwrap(), "a", cx);
        }
    };
    let list = |cx: &mut VisualTestContext| cx.debug_bounds("left-unsaved-files");

    // One file is folded away as many are.
    follow_other(&workspace, cx);
    edit_many(OTHER, 1, cx);
    remove(&workspace, OTHER, cx);
    assert_eq!((told(&workspace, cx).len(), list(cx)), (1, None));
    click("left-unsaved", cx);
    assert!(list(cx).is_some());
    click("dismiss-notice", cx);
    assert!(told(&workspace, cx).is_empty());

    follow_other(&workspace, cx);
    edit_many(OTHER, 20, cx);
    remove(&workspace, OTHER, cx);
    assert_eq!((told(&workspace, cx).len(), list(cx)), (20, None));
    click("left-unsaved", cx);
    // It scrolls and does not take the sidebar.
    assert_eq!(list(cx).unwrap().size.height, px(150.));
    // The same with the keys alone, once Tab went to the button.
    let has_focus = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.find("left-unsaved").focused() == Some(true))
    };
    for _ in 0..100 {
        if has_focus(cx) {
            break;
        }
        cx.simulate_keystrokes("tab");
        draw(cx);
    }
    assert!(has_focus(cx));
    for (key, is_open) in [("space", false), ("enter", true)] {
        // The button answers as the key is let go.
        cx.update(|window, cx| window.press(key, cx));
        draw(cx);
        assert_eq!(list(cx).is_some(), is_open, "{key}");
    }

    // News of another server comes folded, on the form as well.
    edit_many(SERVER, 1, cx);
    remove(&workspace, SERVER, cx);
    assert_eq!((told(&workspace, cx).len(), list(cx)), (21, None));
    click("left-unsaved", cx);
    assert!(list(cx).is_some());
}

#[test]
fn the_session_of_a_removed_server_is_forgotten_before_its_last_file_is_written() {
    run("forgotten_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn forgotten_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    let endpoint = Endpoint {
        origin: SERVER.into(),
        bearer_token: "fake".into(),
    };
    saved::add(&endpoint).unwrap();
    assert_eq!(saved::load().endpoints, [endpoint]);
    edit(&workspace, "a", cx);
    let key = ServerKey(SERVER.into());
    workspace.update(cx, |this, cx| remove_server(this, &key, cx));
    draw(cx);
    assert!(workspace.read_with(cx, |this, _| !this.servers().contains(&key)));
    assert_eq!(saved::load(), saved::Saved::default());
    assert_eq!(server.writes(cx), "a");
    assert_written(&workspace, cx);
}

#[test]
fn a_server_paired_again_and_the_connection_it_had_before_stay_apart() {
    run("apart_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn apart_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    let key = ServerKey(SERVER.into());
    edit(&workspace, "a", cx);
    remove(&workspace, SERVER, cx);
    let write = server.call(WRITE_FILE, cx);

    let (backend, calls) = Backend::record_calls();
    let mut again = Server::new(calls).of_files();
    workspace.update(cx, |this, cx| {
        this.add_server(&key, backend.clone(), Default::default(), cx);
        this.switch_to(&key, cx);
        open(this, &path(), "before", cx);
    });
    draw(cx);
    edit(&workspace, "b", cx);
    pause(cx);
    // One write at a time goes to a file, whichever connection it takes.
    again.idle(cx);
    accept(write, cx);
    assert_eq!(again.writes(cx), "b");
    server.idle(cx);
    let is_same = workspace.read_with(cx, |this, _| this.backend().unwrap().same_backend(&backend));
    assert!(is_same);
    assert_written(&workspace, cx);
}

#[test]
fn what_was_typed_goes_over_the_connection_that_a_server_paired_again_had() {
    run("typed_before_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn typed_before_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    edit(&workspace, "a", cx);
    let (backend, calls) = Backend::record_calls();
    let mut again = Server::new(calls).of_files();
    workspace.update(cx, |this, cx| {
        let key = ServerKey(SERVER.into());
        let started = Ok((backend, tokio::sync::mpsc::unbounded_channel()));
        this.finish_start(key, "again".into(), started, cx);
        // Its files went with the connection that they were read over.
        assert!(this.active_file().is_none());
        assert_eq!(this.state.selected(), None);
    });
    assert_eq!(server.writes(cx), "a");
    again.idle(cx);
    assert_written(&workspace, cx);
}

#[test]
fn tern_that_ends_waits_as_before_for_a_file_of_a_removed_server() {
    run("removed_then_quit_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn removed_then_quit_in_scratch(cx: &mut TestAppContext) {
    const LOOK: Duration = Duration::from_millis(50);
    let (workspace, mut server, cx) = open_window(cx);
    edit(&workspace, "a", cx);
    remove(&workspace, SERVER, cx);
    let write = server.call(WRITE_FILE, cx);
    leave(&workspace, cx);
    assert!(!left(LOOK, cx));
    accept(write, cx);
    assert!(left(LOOK, cx));
}
