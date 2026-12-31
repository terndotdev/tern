//! Refreshing an open file shows it as it is on disk now, and loses no edit
//! that is not on disk yet.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Context, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, point, px, size,
};
use serde_json::{Value, json};
use tern_backend::{Backend, Event, RecordedCall};
use tern_connections::servers::ServerKey;
use tern_conversation::file_save::{DEBOUNCE, SaveTarget};
use tern_conversation_view::file_panel::{FilePanel, Origin};
use tern_core::RpcError;
use tern_core::panel::PanelTab;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::project::{READ_FILE, ReadFileResult, WRITE_FILE};

use super::ANSWER_WAIT;
use crate::keymap::{self, primary_key};
use crate::prefs;
use crate::workspace::test_support::{self, FOLDER, SERVER};
use crate::workspace::{ConnectionStatus, Workspace, conversation_text};

const REFRESH: &str = "file-refresh";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// The server's end of a window's calls.
struct Server(Box<dyn FnMut() -> Vec<RecordedCall>>);

impl Server {
    /// The one call the window waits on.
    #[track_caller]
    fn call(&mut self, method: &str, cx: &mut VisualTestContext) -> RecordedCall {
        cx.run_until_parked();
        let mut calls = (self.0)();
        let sent: Vec<_> = calls.iter().map(|call| call.method).collect();
        assert_eq!(sent, [method]);
        calls.remove(0)
    }

    /// Lets go of what the window asked for by itself, such as the folders of
    /// a Files tab's tree.
    fn skip(&mut self, cx: &mut VisualTestContext) {
        draw(cx);
        (self.0)();
    }

    /// Asserts that the window asked for nothing.
    #[track_caller]
    fn idle(&mut self, cx: &mut VisualTestContext) {
        cx.run_until_parked();
        assert_eq!((self.0)().len(), 0);
    }

    /// Answers the read the window waits on with `contents`.
    #[track_caller]
    fn reads(&mut self, contents: &str, cx: &mut VisualTestContext) {
        self.call(READ_FILE, cx).answer(Ok(file(contents, false)));
        draw(cx);
    }

    /// Takes the write the window waits on, and returns what it wrote.
    #[track_caller]
    fn writes(&mut self, cx: &mut VisualTestContext) -> String {
        let write = self.call(WRITE_FILE, cx);
        let written = write.input["contents"].as_str().unwrap().to_owned();
        write.answer(Ok(json!({ "relativePath": "one.rs" })));
        draw(cx);
        written
    }
}

/// A file as the server sends it.
fn file(contents: &str, truncated: bool) -> Value {
    json!({
        "relativePath": "one.rs", "contents": contents,
        "truncated": truncated, "readOnly": false,
    })
}

fn failure(reason: &str) -> RpcError {
    RpcError::Failed(json!({ "failure": reason, "message": "It failed." }))
}

/// A window on the thread `a`, whose server answers as the test does.
fn open_window(cx: &mut TestAppContext) -> (Entity<Workspace>, Server, &mut VisualTestContext) {
    let (workspace, cx) = test_support::open_window(cx);
    cx.simulate_resize(size(px(1400.), px(800.)));
    let (backend, calls) = Backend::record_calls();
    cx.update(|_, cx| {
        keymap::apply(cx);
        workspace.update(cx, |this, cx| {
            let server = this.servers.get_mut(&ServerKey(SERVER.into())).unwrap();
            server.backend = backend;
            this.select(Some(ThreadId("a".into())), cx);
        });
    });
    let mut server = Server(Box::new(calls));
    server.skip(cx);
    (workspace, server, cx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Opens the file at `path`, as the server reads it with `contents`.
fn open(this: &mut Workspace, path: &str, contents: &str, cx: &mut Context<Workspace>) {
    this.read_for_panel(FOLDER.into(), path.into(), None);
    let read = Event::FileRead {
        cwd: FOLDER.into(),
        path: path.into(),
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

fn path() -> String {
    format!("{FOLDER}/one.rs")
}

fn target() -> SaveTarget {
    SaveTarget::of_read(SERVER, FOLDER, "one.rs", false, false).unwrap()
}

/// A window with `one.rs` open, whose text is "before".
fn open_file(cx: &mut TestAppContext) -> (Entity<Workspace>, Server, &mut VisualTestContext) {
    let (workspace, server, cx) = open_window(cx);
    workspace.update(cx, |this, cx| open(this, &path(), "before", cx));
    draw(cx);
    (workspace, server, cx)
}

fn click(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx.update(|window, _| window.find(id).bounds().center());
    cx.simulate_click(at, Modifiers::default());
    draw(cx);
}

/// Clicks the file's first line, which gives the file the focus.
fn click_in_file(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let panel = workspace.read_with(cx, |this, _| this.docks.tools_right_and_width());
    let (right, width) = panel.unwrap();
    let header = cx.update(|window, _| window.find(REFRESH).bounds().center().y);
    let at = point(right - width + px(80.), header + px(34.));
    cx.simulate_click(at, Modifiers::default());
    draw(cx);
}

/// Types `text` at the end of the file's first line.
fn type_in_file(workspace: &Entity<Workspace>, text: &str, cx: &mut VisualTestContext) {
    click_in_file(workspace, cx);
    cx.simulate_keystrokes("end");
    cx.simulate_input(text);
    draw(cx);
}

fn text(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    workspace.read_with(cx, |this, cx| this.active_file().unwrap().text(cx))
}

fn refreshing(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    workspace.read_with(cx, |this, _| {
        this.active_file().unwrap().refreshing().is_some()
    })
}

/// The edits not saved, and whether the user has to choose between them and
/// the file on disk.
fn edits(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Option<String>, bool) {
    workspace.read_with(cx, |this, _| {
        let save = this.file_saves.standing(&target());
        (save.unconfirmed.map(str::to_owned), save.changed_on_disk)
    })
}

/// How tall the lines under the header on what went wrong are.
fn notice_height(cx: &mut VisualTestContext) -> Pixels {
    cx.debug_bounds("file-refresh-failure")
        .map_or(px(0.), |line| line.size.height)
}

fn turn_auto_save_off(cx: &mut VisualTestContext) {
    cx.update(|_, cx| prefs::set_auto_save(false, cx));
}

#[test]
fn the_button_and_the_keys_show_the_file_as_it_is_now() {
    run("button_and_keys_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn button_and_keys_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    for in_files_tab in [false, true] {
        if in_files_tab {
            workspace.update(cx, |this, cx| {
                this.close_panel_tab(&PanelTab::File(path()), cx)
            });
            cx.update(|window, cx| {
                workspace.update(cx, |this, cx| this.open_files_tab(window, cx))
            });
            // A click in the tree opens the file beside it.
            let id = workspace.read_with(cx, |this, _| this.panel.files_tabs[0].id);
            let picked = tern_explorer_view::panel::FilesEvent::Open("one.rs".into());
            cx.update(|window, cx| {
                workspace.update(cx, |this, cx| this.files_event(id, &picked, window, cx))
            });
        }
        workspace.update(cx, |this, cx| open(this, &path(), "before", cx));
        server.skip(cx);
        let own_tab = PanelTab::File(path());
        let shown = workspace.read_with(cx, |this, _| this.panel.tabs.is_active(&own_tab));
        assert_ne!(shown, in_files_tab);

        // The old text shows until the new one is there, and the buttons
        // beside the one that turns stay where they are.
        let buttons = |cx: &mut VisualTestContext| {
            cx.update(|window, _| [REFRESH, "file-word-wrap"].map(|id| window.find(id).bounds()))
        };
        let at_rest = buttons(cx);
        click(REFRESH, cx);
        assert!(refreshing(&workspace, cx));
        assert_eq!(text(&workspace, cx), "before");
        assert_eq!(buttons(cx), at_rest);
        let read = server.call(READ_FILE, cx);
        assert_eq!(read.input, json!({ "cwd": FOLDER, "relativePath": path() }));
        read.answer(Ok(file("by the button", false)));
        draw(cx);
        assert!(!refreshing(&workspace, cx));
        assert_eq!(text(&workspace, cx), "by the button");
        assert_eq!(edits(&workspace, cx), (None, false));

        // The keys do nothing without the focus in the file.
        workspace.update_in(cx, |this, window, cx| {
            window.focus(&this.stage.chrome.focus_handle, cx)
        });
        cx.simulate_keystrokes(primary_key!("r"));
        server.idle(cx);
        click_in_file(&workspace, cx);
        cx.simulate_keystrokes(primary_key!("r"));
        server.reads("by the keys", cx);
        assert_eq!(text(&workspace, cx), "by the keys");
        // What a refresh shows is no edit of the user's.
        server.idle(cx);

        // The button leaves the keys in the file.
        let focused = |cx: &mut VisualTestContext| cx.update(|window, cx| window.focused(cx));
        let before = focused(cx);
        assert!(before.is_some());
        click(REFRESH, cx);
        server.reads("by the button again", cx);
        assert_eq!(focused(cx), before);
    }
}

#[test]
fn edits_not_written_yet_are_written_before_the_file_is_read() {
    run("written_first_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn written_first_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_file(cx);
    type_in_file(&workspace, " typed", cx);
    server.idle(cx);
    // At once, without the pause in typing.
    click(REFRESH, cx);
    assert_eq!(server.writes(cx), "before typed");
    server.reads("before typed", cx);
    assert_eq!(text(&workspace, cx), "before typed");
    assert_eq!(edits(&workspace, cx), (None, false));

    // A write already on its way is waited for too, and one the server
    // refuses keeps the edits. The file is not read over them.
    type_in_file(&workspace, " more", cx);
    click(REFRESH, cx);
    server
        .call(WRITE_FILE, cx)
        .answer(Err(failure("operation_failed")));
    draw(cx);
    server.idle(cx);
    assert!(!refreshing(&workspace, cx));
    assert_eq!(text(&workspace, cx), "before typed more");
    assert_eq!(
        edits(&workspace, cx).0.as_deref(),
        Some("before typed more")
    );

    // Refreshing again tries once more.
    click(REFRESH, cx);
    assert_eq!(server.writes(cx), "before typed more");
    server.reads("before typed more", cx);
    assert_eq!(edits(&workspace, cx), (None, false));
}

#[test]
fn what_is_typed_while_the_file_is_read_stays() {
    run("typed_meanwhile_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn typed_meanwhile_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_file(cx);
    click(REFRESH, cx);
    let read = server.call(READ_FILE, cx);
    type_in_file(&workspace, " typed", cx);
    read.answer(Ok(file("changed on disk", false)));
    draw(cx);
    assert!(!refreshing(&workspace, cx));
    assert_eq!(text(&workspace, cx), "before typed");
    assert_eq!(edits(&workspace, cx).0.as_deref(), Some("before typed"));
    // It is saved as any edit is.
    std::thread::sleep(DEBOUNCE);
    cx.executor().advance_clock(DEBOUNCE);
    assert_eq!(server.writes(cx), "before typed");

    // Typed and saved before a slow answer from before it: the file is read
    // again rather than shown as it was.
    click(REFRESH, cx);
    let slow = server.call(READ_FILE, cx);
    type_in_file(&workspace, " more", cx);
    std::thread::sleep(DEBOUNCE);
    cx.executor().advance_clock(DEBOUNCE);
    assert_eq!(server.writes(cx), "before typed more");
    slow.answer(Ok(file("before typed", false)));
    draw(cx);
    assert_eq!(text(&workspace, cx), "before typed more");
    assert!(refreshing(&workspace, cx));
    server.reads("before typed more", cx);
    assert!(!refreshing(&workspace, cx));
    assert_eq!(text(&workspace, cx), "before typed more");
}

#[test]
fn with_auto_save_off_edits_stay_and_the_user_chooses_once_the_file_changed() {
    run("auto_save_off_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn auto_save_off_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_file(cx);
    turn_auto_save_off(cx);
    type_in_file(&workspace, " typed", cx);
    // Nothing is written. A file as tern left it changes nothing.
    click(REFRESH, cx);
    server.reads("before", cx);
    let kept = Some("before typed".to_owned());
    assert_eq!(edits(&workspace, cx), (kept.clone(), false));
    assert_eq!(text(&workspace, cx), "before typed");

    // One that changed asks, with the edits still there.
    click(REFRESH, cx);
    server.reads("changed on disk", cx);
    assert_eq!(edits(&workspace, cx), (kept.clone(), true));
    assert_eq!(text(&workspace, cx), "before typed");

    // Changed back, there is nothing to ask.
    click(REFRESH, cx);
    server.reads("before", cx);
    assert_eq!(edits(&workspace, cx), (kept.clone(), false));

    // Deleted, it says so, and the edits are still there.
    click(REFRESH, cx);
    server
        .call(READ_FILE, cx)
        .answer(Err(failure("operation_failed")));
    draw(cx);
    assert!(notice_height(cx) > px(0.));
    assert_eq!(edits(&workspace, cx), (kept, false));

    // Reload shows what the last refresh read.
    click(REFRESH, cx);
    server.reads("changed again", cx);
    assert_eq!(notice_height(cx), px(0.));
    click("file-reload", cx);
    assert_eq!(text(&workspace, cx), "changed again");
    assert_eq!(edits(&workspace, cx), (None, false));
    server.idle(cx);
}

#[test]
fn overwriting_a_file_says_nothing_until_the_server_answers() {
    run("overwrite_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn overwrite_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_file(cx);
    turn_auto_save_off(cx);
    type_in_file(&workspace, " typed", cx);
    // Whether the line that asks shows, and the one on a save that failed.
    let lines = |cx: &mut VisualTestContext| {
        let asks = cx.update(|window, _| window.try_find("file-overwrite").is_some());
        (asks, cx.debug_bounds("file-save-failure").is_some())
    };
    click(REFRESH, cx);
    server.reads("changed on disk", cx);
    assert_eq!(lines(cx), (true, false));

    // The save reads the file first, to compare it. One that changed once
    // more asks again.
    click("file-overwrite", cx);
    let compared = server.call(READ_FILE, cx);
    assert_eq!(lines(cx), (false, false));
    compared.answer(Ok(file("changed again", false)));
    draw(cx);
    assert_eq!(lines(cx), (true, false));

    // One the server refuses says why.
    click("file-overwrite", cx);
    server.reads("changed again", cx);
    let write = server.call(WRITE_FILE, cx);
    assert_eq!(lines(cx), (false, false));
    write.answer(Err(failure("operation_failed")));
    draw(cx);
    assert_eq!(lines(cx), (false, true));
    workspace.read_with(cx, |this, cx| {
        let why = this.file_saves.standing(&target()).failure;
        assert_eq!(why, Some(conversation_text(cx).save_refused_write));
    });
    assert_eq!(edits(&workspace, cx).0.as_deref(), Some("before typed"));
}

#[test]
fn a_save_on_its_way_is_not_taken_for_a_change_on_disk() {
    run("save_on_its_way_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn save_on_its_way_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_file(cx);
    turn_auto_save_off(cx);
    type_in_file(&workspace, " typed", cx);
    cx.simulate_keystrokes(primary_key!("s"));
    // The save reads the file first, to compare it.
    let compared = server.call(READ_FILE, cx);
    click(REFRESH, cx);
    server.idle(cx);
    compared.answer(Ok(file("before", false)));
    assert_eq!(server.writes(cx), "before typed");
    // Only now that it is written is it read for the refresh.
    server.reads("before typed", cx);
    assert_eq!(text(&workspace, cx), "before typed");
    assert_eq!(edits(&workspace, cx), (None, false));
}

#[test]
fn a_file_that_cannot_be_read_keeps_its_text_and_says_why() {
    run("unread_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn unread_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_file(cx);
    for reason in ["operation_failed", "binary_file", "path_not_file"] {
        click(REFRESH, cx);
        server.call(READ_FILE, cx).answer(Err(failure(reason)));
        draw(cx);
        assert_eq!(text(&workspace, cx), "before", "{reason}");
        assert!(notice_height(cx) > px(0.), "{reason}");
        assert!(!refreshing(&workspace, cx), "{reason}");
    }
    // One that can be read again says nothing more.
    click(REFRESH, cx);
    server.reads("there again", cx);
    assert_eq!(text(&workspace, cx), "there again");
    assert_eq!(notice_height(cx), px(0.));

    // A server that does not answer is given up on, and a late answer
    // changes nothing.
    click(REFRESH, cx);
    let late = server.call(READ_FILE, cx);
    cx.executor().advance_clock(ANSWER_WAIT);
    draw(cx);
    assert!(notice_height(cx) > px(0.));
    late.answer(Ok(file("too late", false)));
    draw(cx);
    assert_eq!(text(&workspace, cx), "there again");
}

#[test]
fn a_server_that_is_away_is_sent_nothing_and_says_so_at_once() {
    run("away_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn away_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_file(cx);
    type_in_file(&workspace, " typed", cx);
    workspace.update(cx, |this, _| {
        let server = this.servers.get_mut(&ServerKey(SERVER.into())).unwrap();
        server.status = ConnectionStatus::Disconnected("gone".into());
    });
    // A call made now would wait and be answered whenever the server is back.
    click(REFRESH, cx);
    server.idle(cx);
    assert!(notice_height(cx) > px(0.));
    assert!(!refreshing(&workspace, cx));
    assert_eq!(text(&workspace, cx), "before typed");
    assert_eq!(edits(&workspace, cx).0.as_deref(), Some("before typed"));
}

#[test]
fn asked_for_again_while_it_is_read_the_file_is_read_once_more() {
    run("again_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn again_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_file(cx);
    click_in_file(&workspace, cx);
    for _ in 0..5 {
        cx.simulate_keystrokes(primary_key!("r"));
    }
    // One read at a time, and one more for all the later presses.
    server.reads("the first read", cx);
    assert!(refreshing(&workspace, cx));
    server.reads("the last read", cx);
    assert!(!refreshing(&workspace, cx));
    assert_eq!(text(&workspace, cx), "the last read");
    server.idle(cx);
}

#[test]
fn every_tab_of_the_file_shows_what_was_read() {
    run("every_tab_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn every_tab_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_file(cx);
    let select = |id: &str, server: &mut Server, cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| this.select(Some(ThreadId(id.into())), cx));
        server.skip(cx);
    };
    // The Changes tab names the file by its path from the folder, so it is
    // open twice in this thread, and once more in another.
    workspace.update(cx, |this, cx| open(this, "one.rs", "before", cx));
    select("b", &mut server, cx);
    workspace.update(cx, |this, cx| open(this, &path(), "before", cx));
    draw(cx);
    click(REFRESH, cx);
    let read = server.call(READ_FILE, cx);
    // The answer comes with another thread on screen.
    select("a", &mut server, cx);
    read.answer(Ok(file("changed", false)));
    draw(cx);
    let shown = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, cx| {
            this.all_open_files()
                .map(|open| (open.text(cx), open.refreshing().is_some()))
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(shown(cx), vec![("changed".to_owned(), false); 3]);

    // An edit in one is still an edit in all.
    type_in_file(&workspace, " typed", cx);
    assert_eq!(shown(cx), vec![("changed typed".to_owned(), false); 3]);
}

#[test]
fn an_answer_for_a_tab_that_closed_or_moved_on_changes_nothing() {
    run("closed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn closed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_file(cx);
    let tab = PanelTab::File(path());
    click(REFRESH, cx);
    let read = server.call(READ_FILE, cx);
    workspace.update(cx, |this, cx| this.close_panel_tab(&tab, cx));
    read.answer(Ok(file("too late", false)));
    draw(cx);
    assert!(workspace.read_with(cx, |this, _| this.panel.tabs.is_empty()));

    // Opened again meanwhile, it keeps what it opened with.
    workspace.update(cx, |this, cx| open(this, &path(), "before", cx));
    draw(cx);
    click(REFRESH, cx);
    let read = server.call(READ_FILE, cx);
    workspace.update(cx, |this, cx| open(this, &path(), "opened again", cx));
    read.answer(Ok(file("from before", false)));
    draw(cx);
    assert_eq!(text(&workspace, cx), "opened again");
    assert!(!refreshing(&workspace, cx));

    // The window went to another server, which closes the panels.
    click(REFRESH, cx);
    let read = server.call(READ_FILE, cx);
    workspace.update(cx, |this, cx| {
        let other = ServerKey("wss://other.invalid".into());
        let server = test_support::fake_server(Backend::unconnected(), Default::default(), cx);
        this.servers.insert(other.clone(), server);
        this.switch_to(&other, cx);
    });
    read.answer(Ok(file("too late", false)));
    draw(cx);
    assert!(workspace.read_with(cx, |this, _| this.panel.tabs.is_empty()));
}

#[test]
fn a_file_grown_too_large_turns_read_only_until_it_is_whole_again() {
    run("cut_short_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn cut_short_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_file(cx);
    let editable = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| {
            this.active_file().unwrap().save_target().is_some()
        })
    };
    let mut refresh = |answer: Value, cx: &mut VisualTestContext| {
        click(REFRESH, cx);
        server.call(READ_FILE, cx).answer(Ok(answer));
        draw(cx);
    };
    refresh(file("cut", true), cx);
    assert_eq!(text(&workspace, cx), "cut");
    assert!(!editable(cx));
    type_in_file(&workspace, " typed", cx);
    assert_eq!(text(&workspace, cx), "cut");

    refresh(file("whole", false), cx);
    assert!(editable(cx));
    type_in_file(&workspace, " typed", cx);
    assert_eq!(edits(&workspace, cx), (Some("whole typed".into()), false));

    // Too large to compare, it does not replace edits not saved.
    turn_auto_save_off(cx);
    refresh(file("cut", true), cx);
    assert_eq!(edits(&workspace, cx), (Some("whole typed".into()), true));
    assert_eq!(text(&workspace, cx), "whole typed");
}

#[test]
fn a_file_read_on_this_computer_is_read_there_again() {
    run("this_computer_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn this_computer_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    let folder = tempfile::tempdir().unwrap();
    let at = folder.path().join("notes.txt");
    std::fs::write(&at, "after").unwrap();
    let path = at.to_string_lossy().into_owned();
    workspace.update(cx, |this, cx| {
        let file = FilePanel::new(path.clone(), None, "before".into(), false)
            .read_from(Origin::ThisComputer);
        this.open_file(path.clone(), file, cx);
    });
    draw(cx);
    click(REFRESH, cx);
    server.idle(cx);
    assert_eq!(text(&workspace, cx), "after");

    std::fs::remove_file(&at).unwrap();
    click(REFRESH, cx);
    assert_eq!(text(&workspace, cx), "after");
    assert!(notice_height(cx) > px(0.));
}

#[test]
fn a_file_a_message_carries_has_nothing_to_refresh() {
    run("attachment_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn attachment_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_window(cx);
    workspace.update(cx, |this, cx| {
        let owner = this.panels.on_screen().clone();
        this.attachment_opened("notes.txt".into(), Ok(b"carried".into()), owner, cx);
    });
    draw(cx);
    assert!(cx.update(|window, _| window.try_find(REFRESH).is_none()));
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.refresh_file(window, cx)));
    server.idle(cx);
    assert!(!refreshing(&workspace, cx));
}

#[test]
fn a_tab_opened_while_the_file_is_read_shares_what_it_reads() {
    run("opened_meanwhile_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn opened_meanwhile_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut server, cx) = open_file(cx);
    let open_here = |server: &mut Server, cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| open(this, &path(), "before", cx));
        server.skip(cx);
    };
    let editable = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, cx| {
            this.all_open_files()
                .map(|open| (open.text(cx), open.save_target().is_some()))
                .collect::<Vec<_>>()
        })
    };
    // Another thread opens the file, which grew too large meanwhile. A tab
    // left editable over the cut text would write it over the whole file.
    click(REFRESH, cx);
    let read = server.call(READ_FILE, cx);
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("b".into())), cx));
    open_here(&mut server, cx);
    read.answer(Ok(file("cut", true)));
    draw(cx);
    // It opened since the file was asked for, so it is read once more.
    server.call(READ_FILE, cx).answer(Ok(file("cut", true)));
    draw(cx);
    assert_eq!(editable(cx), vec![("cut".to_owned(), false); 2]);

    // The other way round, the read-only tab takes the editor of the one
    // that opened meanwhile, with its edits.
    click(REFRESH, cx);
    let read = server.call(READ_FILE, cx);
    workspace.update(cx, |this, cx| {
        this.new_thread(ProjectId("project".into()), cx)
    });
    open_here(&mut server, cx);
    turn_auto_save_off(cx);
    type_in_file(&workspace, " typed", cx);
    read.answer(Ok(file("before", false)));
    draw(cx);
    server.reads("before", cx);
    assert_eq!(editable(cx), vec![("before typed".to_owned(), true); 3]);
    assert_eq!(edits(&workspace, cx), (Some("before typed".into()), false));
    type_in_file(&workspace, " more", cx);
    assert_eq!(
        editable(cx),
        vec![("before typed more".to_owned(), true); 3]
    );
}
