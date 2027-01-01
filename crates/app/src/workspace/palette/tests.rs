//! Where a file goes that the user picks in the file picker.

use gpui_kit::component::WindowExt as _;
use gpui_kit::{Context, Entity, TestAppContext, VisualTestContext};
use tern_backend::{Backend, Event};
use tern_connections::servers::ServerKey;
use tern_core::panel::PanelTab;
use tern_core::panel::owners::Owner;
use tern_protocol::ids::ThreadId;
use tern_protocol::project::{EntryKind, ProjectEntry, ReadFileResult, SearchEntriesResult};

use crate::workspace::Workspace;
use crate::workspace::test_support::{self, FOLDER, SERVER, open_window};

const AWAY: &str = "wss://away.invalid";
const FILE: &str = "one.rs";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn here() -> ServerKey {
    ServerKey(SERVER.into())
}

fn away() -> ServerKey {
    ServerKey(AWAY.into())
}

fn of(thread: &str) -> Owner {
    Owner::Thread(ThreadId(thread.into()))
}

/// A window on a server with another beside it, which lists the same.
struct Desk<'a> {
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
}

impl<'a> Desk<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let (workspace, cx) = open_window(cx);
        let mut desk = Self { workspace, cx };
        desk.act(|this, cx| {
            let (backend, _) = Backend::record_requests();
            let shell = this.shell().clone();
            this.add_server(&away(), backend, shell, cx);
        });
        desk
    }

    fn act<R>(&mut self, act: impl FnOnce(&mut Workspace, &mut Context<Workspace>) -> R) -> R {
        let done = self.workspace.update(self.cx, act);
        self.draw();
        done
    }

    fn draw(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn select(&mut self, thread: &str) {
        self.act(|this, cx| this.select(Some(ThreadId(thread.into())), cx));
    }

    fn picks(&mut self) -> bool {
        self.cx.update(|window, cx| window.has_active_dialog(cx))
    }

    /// Opens the picker, which `server` answers with a file.
    fn open(&mut self, server: &ServerKey) {
        self.cx.update(|window, cx| {
            self.workspace
                .update(cx, |this, cx| this.open_file_picker(window, cx));
        });
        self.draw();
        assert!(self.picks());
        self.list(server);
    }

    fn list(&mut self, server: &ServerKey) {
        let entries = vec![ProjectEntry {
            path: FILE.into(),
            kind: EntryKind::File,
            ignored: false,
        }];
        let found = Event::Entries {
            cwd: FOLDER.into(),
            query: String::new(),
            result: Ok(SearchEntriesResult {
                entries,
                truncated: false,
            }),
        };
        self.act(|this, cx| this.receive(server, found, cx));
    }

    fn pick(&mut self) {
        self.cx.simulate_keystrokes("enter");
        self.draw();
        assert!(!self.picks());
    }

    /// The server sends what it read of the picked file.
    fn read(&mut self, server: &ServerKey) {
        let read = Event::FileRead {
            cwd: FOLDER.into(),
            path: format!("{FOLDER}/{FILE}"),
            line: None,
            result: Ok(ReadFileResult {
                relative_path: FILE.into(),
                contents: "text".into(),
                truncated: false,
                read_only: false,
            }),
        };
        self.act(|this, cx| this.receive(server, read, cx));
    }

    /// Whose panels have the file.
    fn opened(&self) -> Vec<Owner> {
        let file = PanelTab::File(format!("{FOLDER}/{FILE}"));
        self.workspace.read_with(self.cx, |this, _| {
            let panels = this.state.panels();
            let with = panels.filter(|(_, panel)| panel.tabs().tabs().contains(&file));
            with.map(|(owner, _)| owner.clone()).collect()
        })
    }
}

#[test]
fn a_picked_file_opens_in_the_panel_on_screen() {
    run("picked_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn picked_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.select("a");
    desk.open(&here());
    desk.pick();
    desk.read(&here());
    assert_eq!(desk.opened(), [of("a")]);
}

#[test]
fn a_file_picked_after_the_user_went_elsewhere_opens_there() {
    run("elsewhere_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn elsewhere_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.select("a");
    desk.open(&here());
    desk.select("b");
    desk.pick();
    desk.read(&here());
    assert_eq!(desk.opened(), [of("b")]);
}
