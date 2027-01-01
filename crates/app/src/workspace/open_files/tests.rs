//! Where an HTML file opens when no browser tab shows it as a page.

use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Context, Entity, TestAppContext, VisualTestContext};
use tern_backend::{Backend, Event};
use tern_conversation::file_links::FileLink;
use tern_core::Shell;
use tern_core::panel::PanelTab;
use tern_core::panel::owners::Owner;
use tern_protocol::ids::ThreadId;
use tern_protocol::project::{ReadFileError, ReadFileResult};

use crate::state::{FileAsked, FileChange, Input, Reply, TabChange};
use crate::workspace::test_support::{self, FOLDER, SERVER, open_window, thread};
use crate::workspace::{ServerKey, Workspace};

/// How long the notice that a file could not open shows.
const NOTICE_FOR: Duration = Duration::from_secs(8);

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn page(path: String) -> FileLink {
    FileLink { path, line: None }
}

/// Checks that the server was asked for the source of the file at `path` in
/// `folder`, and nothing else, for the panel of the thread `a`.
fn source_asked(
    workspace: &Entity<Workspace>,
    folder: &str,
    path: &str,
    cx: &mut VisualTestContext,
) {
    let file = FileAsked {
        cwd: folder.into(),
        path: path.into(),
        line: None,
    };
    workspace.update(cx, |this, cx| {
        // What nobody asked for opens where the user is, which is on no thread.
        this.select(None, cx);
        for owner in [Owner::Thread(id("a")), Owner::Nothing] {
            let came = Input::Files(FileChange::Came(file.clone()));
            assert_eq!(this.apply(came, cx).reply, Some(Reply::ReadFor(owner)));
        }
    });
}

#[test]
fn a_page_the_server_does_not_serve_shows_its_source() {
    run("not_served_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn not_served_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let path = format!("{FOLDER}/site/index.html");
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            // The user goes to another thread before the server answers.
            this.select(Some(id("b")), cx);
            let (file, folder) = (page(path.clone()), Some(FOLDER.to_owned()));
            this.served_page(None, file, folder, Owner::Thread(id("a")), window, cx);
            assert_eq!(this.state.selected(), Some(&id("b")));
            assert!(this.state.file_notice().is_none());
        });
    });
    // Its source goes to the panel of the thread that asked.
    source_asked(&workspace, FOLDER, &path, cx);
}

#[test]
fn a_local_file_no_tab_opens_shows_its_source() {
    run("no_tab_opens_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn no_tab_opens_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    // A tab refuses a folder, even one named as a page.
    let folder = std::env::current_dir().unwrap();
    let path = folder.join("site.html");
    std::fs::create_dir(&path).unwrap();
    let (folder, path) = (folder.display().to_string(), path.display().to_string());
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let shell = Shell {
                threads: vec![thread("a")],
                synchronized: true,
                ..Default::default()
            };
            let here = ServerKey("ws://127.0.0.1:1".into());
            this.add_server(&here, Backend::record_requests().0, shell, cx);
            this.activate(&here, cx);
            assert!(this.on_this_mac());
            this.select(Some(id("a")), cx);
            let file = page(path.clone());
            this.open_html_link(file, Some(folder.clone()), false, window, cx);
            assert!(this.state.failure().is_none());
        });
    });
    source_asked(&workspace, &folder, &path, cx);
}

/// The file that the notice is about, if one shows.
fn notice(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |this, _| {
        this.state.file_notice().map(|notice| notice.path.clone())
    })
}

#[test]
fn a_file_that_cannot_open_is_said_for_a_while() {
    run("notice_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn notice_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let refuse = |path: &str, cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| {
            this.read_for_panel(FOLDER.into(), path.into(), None, cx);
            let read = Event::FileRead {
                cwd: FOLDER.into(),
                path: path.into(),
                line: None,
                result: Err(ReadFileError {
                    failure: None,
                    message: "It failed.".into(),
                }),
            };
            this.receive(&ServerKey(SERVER.into()), read, cx);
        });
        draw(cx);
    };
    let pass = |time: Duration, cx: &mut VisualTestContext| {
        cx.executor().advance_clock(time);
        draw(cx);
    };
    refuse("one", cx);
    assert_eq!(notice(&workspace, cx).as_deref(), Some("one"));
    pass(NOTICE_FOR / 2, cx);
    assert_eq!(notice(&workspace, cx).as_deref(), Some("one"));
    // Another takes its place, for as long.
    refuse("two", cx);
    pass(NOTICE_FOR / 2, cx);
    assert_eq!(notice(&workspace, cx).as_deref(), Some("two"));
    // It stays while the user goes elsewhere.
    workspace.update(cx, |this, cx| this.select(Some(id("a")), cx));
    pass(NOTICE_FOR / 4, cx);
    assert_eq!(notice(&workspace, cx).as_deref(), Some("two"));
    pass(NOTICE_FOR / 4, cx);
    assert_eq!(notice(&workspace, cx), None);

    refuse("three", cx);
    let button = cx.update(|window, _| window.find("file-notice-dismiss").bounds());
    cx.simulate_click(button.center(), Default::default());
    draw(cx);
    assert_eq!(notice(&workspace, cx), None);
}

#[test]
fn a_file_opens_for_who_asked_and_for_nobody_once_they_are_gone() {
    run("readers_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn readers_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let path = format!("{FOLDER}/one.rs");
    let ask = |thread: &str, this: &mut Workspace, cx: &mut Context<Workspace>| {
        this.select(Some(id(thread)), cx);
        this.read_for_panel(FOLDER.into(), path.clone(), None, cx);
    };
    let answer = |this: &mut Workspace, cx: &mut Context<Workspace>| {
        let read = Event::FileRead {
            cwd: FOLDER.into(),
            path: path.clone(),
            line: None,
            result: Ok(ReadFileResult {
                relative_path: "one.rs".into(),
                contents: "text".into(),
                truncated: false,
                read_only: false,
            }),
        };
        this.receive(&ServerKey(SERVER.into()), read, cx);
    };
    let tabs = |thread: &str, this: &Workspace| {
        let panel = this.state.panel_of(&Owner::Thread(id(thread)));
        panel.map_or(0, |panel| panel.tabs().tabs().len())
    };
    workspace.update(cx, |this, cx| {
        // Both want the same file, and each gets it.
        ask("a", this, cx);
        ask("b", this, cx);
        answer(this, cx);
        assert_eq!((tabs("a", this), tabs("b", this)), (1, 0));
        answer(this, cx);
        assert_eq!((tabs("a", this), tabs("b", this)), (1, 1));
    });
    workspace.update(cx, |this, cx| {
        this.change_tabs_here(TabChange::Close(PanelTab::File(path.clone())), cx);
        ask("a", this, cx);
        this.select(Some(id("b")), cx);
        this.change_shell(
            |shell| shell.threads.retain(|row| row.id.as_str() == "b"),
            cx,
        );
        answer(this, cx);
        assert_eq!(tabs("b", this), 0);
        assert!(this.state.file_notice().is_none());
    });
}

/// The window goes to another server and comes back, here within one update.
fn over_and_back(this: &mut Workspace, cx: &mut Context<Workspace>) {
    let (here, other) = (
        ServerKey(SERVER.into()),
        ServerKey("wss://other.invalid".into()),
    );
    if !this.servers().contains(&other) {
        this.add_server(&other, Backend::unconnected(), Shell::default(), cx);
    }
    this.switch_to(&other, cx);
    this.switch_to(&here, cx);
    this.select(Some(id("b")), cx);
}

#[test]
fn a_file_that_was_asked_for_before_a_look_at_another_server_opens_where_the_user_is() {
    run("back_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn back_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let path = format!("{FOLDER}/one.rs");
    let tab = PanelTab::File(path.clone());
    let ask = |this: &mut Workspace, cx: &mut Context<Workspace>| {
        this.read_for_panel(FOLDER.into(), path.clone(), None, cx);
    };
    let answer = |text: Option<&str>, this: &mut Workspace, cx: &mut Context<Workspace>| {
        let result = text.map(|text| ReadFileResult {
            relative_path: "one.rs".into(),
            contents: text.into(),
            truncated: false,
            read_only: false,
        });
        let read = Event::FileRead {
            cwd: FOLDER.into(),
            path: path.clone(),
            line: None,
            result: result.ok_or_else(|| ReadFileError {
                failure: None,
                message: "It failed.".into(),
            }),
        };
        this.receive(&ServerKey(SERVER.into()), read, cx);
    };
    let shown =
        |this: &Workspace, cx: &Context<Workspace>| this.active_file().map(|file| file.text(cx));
    workspace.update(cx, |this, cx| {
        this.select(Some(id("a")), cx);
        ask(this, cx);
        over_and_back(this, cx);
        answer(Some("text"), this, cx);
        assert_eq!(shown(this, cx).as_deref(), Some("text"));
        this.change_tabs_here(TabChange::Close(tab.clone()), cx);

        // One that could not be read is said there.
        ask(this, cx);
        over_and_back(this, cx);
        answer(None, this, cx);
        assert!(this.state.file_notice().is_some());
        this.take(Input::Files(FileChange::NoticeGone), cx);

        // Asked for again, it opens with the answer to the first one.
        ask(this, cx);
        over_and_back(this, cx);
        ask(this, cx);
        answer(Some("first"), this, cx);
        assert_eq!(shown(this, cx).as_deref(), Some("first"));
        answer(Some("second"), this, cx);
        assert_eq!(shown(this, cx).as_deref(), Some("second"));
    });
}
