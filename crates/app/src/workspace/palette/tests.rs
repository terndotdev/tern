//! Where a file goes that the user picks in the file picker.

use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Context, Entity, EntityInputHandler as _, TestAppContext, VisualTestContext};
use tern_backend::{Backend, Event};
use tern_composer_view::intake::Host as _;
use tern_connections::servers::ServerKey;
use tern_conversation::file_save::SaveTarget;
use tern_core::panel::PanelTab;
use tern_core::panel::owners::Owner;
use tern_l10n::Locale;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::project::{EntryKind, ProjectEntry, ReadFileResult, SearchEntriesResult};
use tern_protocol::shell::{ProjectShell, RelationshipToParent};

use crate::prefs;
use crate::state::Layer;
use crate::workspace::test_support::{self, FOLDER, SERVER, open_window, thread};
use crate::workspace::{Links, Workspace};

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

    /// The server and the thread on screen.
    fn at(&mut self) -> (ServerKey, Owner) {
        self.act(|this, _| {
            let server = this.servers().active_key().cloned().unwrap();
            (server, this.state.panel_owner().clone())
        })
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
fn a_picked_file_opens_where_the_picker_was_opened() {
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
    assert_eq!(desk.at(), (here(), of("a")));
}

#[test]
fn a_file_picked_after_the_user_went_elsewhere_goes_back_to_open() {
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
    assert_eq!(desk.at(), (here(), of("a")));
    // Gone again before it came, the user finds it there later.
    desk.select("b");
    desk.read(&here());
    assert_eq!(desk.at(), (here(), of("b")));
    assert_eq!(desk.opened(), [of("a")]);

    // So it is from another server, whose own answer does not count.
    desk.select("b");
    desk.open(&here());
    desk.act(|this, cx| this.switch_to(&away(), cx));
    desk.pick();
    assert_eq!(desk.at(), (here(), of("b")));
    desk.read(&away());
    assert!(!desk.opened().contains(&of("b")));
    desk.read(&here());
    assert!(desk.opened().contains(&of("b")));
}

#[test]
fn the_files_of_another_server_are_not_listed() {
    run("others_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn others_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.select("a");
    desk.open(&away());
    desk.cx.simulate_keystrokes("enter");
    desk.draw();
    assert!(desk.picks(), "there is nothing to pick yet");
    desk.list(&here());
    desk.pick();
}

#[test]
fn a_picker_goes_back_to_a_new_thread_and_what_was_typed_there() {
    run("new_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn new_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let project = || ProjectId("project".into());
    desk.act(|this, cx| this.new_thread(project(), cx));
    let view = desk
        .workspace
        .read_with(desk.cx, |this, _| this.stage.conversations.main.clone());
    let field = view.read_with(desk.cx, |view, _| view.field().clone());
    desk.cx.update(|window, cx| {
        field.update(cx, |field, cx| {
            field.replace_text_in_range(None, "A plan", window, cx);
        });
    });
    desk.draw();
    let places = [
        |this: &mut Workspace, cx: &mut Context<Workspace>| {
            this.select(Some(ThreadId("b".into())), cx)
        },
        |this: &mut Workspace, cx: &mut Context<Workspace>| this.switch_to(&away(), cx),
        // It is there already, where it does not begin again.
        |_: &mut Workspace, _: &mut Context<Workspace>| {},
    ];
    for (nth, go) in places.into_iter().enumerate() {
        desk.open(&here());
        desk.act(go);
        let place = |this: &mut Workspace, _: &mut Context<Workspace>| this.state.place();
        let before = desk.act(place);
        desk.pick();
        assert_eq!(desk.at(), (here(), Owner::Draft(project())));
        let typed = field.read_with(desk.cx, |field, _| field.value().to_string());
        assert_eq!(typed, "A plan");
        assert_eq!(desk.act(place) == before, nth == 2);
        desk.read(&here());
        assert_eq!(desk.opened(), [Owner::Draft(project())]);
    }
}

#[test]
fn a_new_thread_that_started_has_the_file_picked_for_it() {
    run("started_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn started_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let project = ProjectId("project".into());
    desk.act(|this, cx| this.new_thread(project.clone(), cx));
    desk.open(&here());
    let started = ThreadId("b".into());
    desk.act(|this, cx| this.panel_taken(project, started, cx));
    desk.pick();
    assert_eq!(desk.at(), (here(), of("b")));
}

#[test]
fn a_picker_goes_back_to_a_thread_the_lists_leave_out() {
    run("unlisted_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn unlisted_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let agent = || ThreadId("agent".into());
    desk.act(|this, cx| {
        this.change_shell(
            |shell| {
                let mut row = thread("agent");
                row.lineage.parent_thread_id = Some(ThreadId("a".into()));
                row.lineage.relationship_to_parent = Some(RelationshipToParent::Subagent);
                shell.threads.push(row);
            },
            cx,
        );
        this.select_unlisted(agent(), "An agent".into(), Some(ThreadId("a".into())), cx);
    });
    desk.open(&here());
    desk.select("b");
    desk.pick();
    assert_eq!(desk.at(), (here(), of("agent")));
    let title = desk.act(|this, _| this.state.unlisted_title().map(str::to_owned));
    assert_eq!(title.as_deref(), Some("An agent"));
}

#[test]
fn a_page_over_the_thread_stays_as_a_file_opens_under_it() {
    run("page_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn page_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.select("a");
    desk.cx.update(|window, cx| {
        desk.workspace
            .update(cx, |this, cx| this.open_archive(window, cx));
    });
    desk.open(&here());
    desk.pick();
    desk.read(&here());
    assert_eq!(desk.opened(), [of("a")]);
    assert!(desk.act(|this, _| this.state.is_open(Layer::Archive)));
}

#[test]
fn what_is_gone_by_the_time_a_file_is_picked_is_said() {
    run("gone_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn gone_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let says = |desk: &mut Desk, expected: &str| {
        let failure = desk.act(|this, cx| {
            let failure = this.state.failure().map(|failure| failure.reason.clone());
            this.dismiss_error(cx);
            failure
        });
        assert_eq!(failure.as_deref(), Some(expected));
    };
    desk.select("a");
    desk.open(&here());
    desk.act(|this, cx| {
        this.select(Some(ThreadId("b".into())), cx);
        this.change_shell(|shell| shell.threads.retain(|row| row.id.0 != "a"), cx);
    });
    desk.pick();
    let text = tern_conversation_view::text::text(Locale::English);
    says(&mut desk, text.thread_link_not_found);
    assert_eq!(desk.at(), (here(), of("b")));

    desk.act(|this, cx| {
        this.change_shell(
            |shell| {
                let other = ProjectShell {
                    id: ProjectId("other".into()),
                    ..shell.projects[0].clone()
                };
                shell.projects.push(other);
            },
            cx,
        );
        this.new_thread(ProjectId("other".into()), cx);
    });
    desk.open(&here());
    desk.act(|this, cx| {
        this.select(Some(ThreadId("b".into())), cx);
        this.change_shell(|shell| shell.projects.truncate(1), cx);
    });
    desk.pick();
    let text = tern_listings_view::text::text(Locale::English);
    says(&mut desk, text.project_gone);

    // The list says it as soon as its server was removed, with nothing left to pick.
    desk.open(&here());
    desk.act(|this, cx| this.drop_server(&here(), cx));
    desk.cx.simulate_keystrokes("enter");
    desk.draw();
    assert!(desk.picks());
}

#[test]
fn a_file_stays_closed_when_the_user_keeps_the_edits_on_screen() {
    run("kept_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn kept_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.cx.update(|_, cx| {
        cx.set_global(Links(desk.workspace.downgrade()));
        prefs::set_auto_save(false, cx);
    });
    desk.select("a");
    desk.open(&here());
    // The user edits a file of the other server meanwhile.
    desk.act(|this, cx| {
        this.switch_to(&away(), cx);
        this.select(Some(ThreadId("b".into())), cx);
        this.read_for_panel(FOLDER.into(), format!("{FOLDER}/{FILE}"), None, cx);
    });
    desk.read(&away());
    let edited = SaveTarget::of_read(AWAY, FOLDER, FILE, false, false).unwrap();
    desk.cx.update(|_, cx| {
        let save = desk.workspace.update(cx, |this, cx| this.file_saver(cx));
        save(&edited, "edited".into(), cx);
    });
    desk.draw();
    desk.cx.simulate_keystrokes("enter");
    desk.draw();
    let cancel = desk
        .cx
        .update(|window, _| window.find("dialog-cancel").bounds().center());
    desk.cx.simulate_click(cancel, Default::default());
    desk.draw();
    assert!(!desk.picks());
    assert_eq!(desk.at(), (away(), of("b")));
    desk.read(&here());
    assert_eq!(desk.opened(), [of("b")], "its own, and no other");
}
