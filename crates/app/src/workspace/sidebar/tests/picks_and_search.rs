//! What the user picked and searches for in the sidebar, and where the list leads, also as
//! several of a server's events come in one batch.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Entity, EntityInputHandler as _, Modifiers, TestAppContext, VisualTestContext, Window,
};
use jiff::Timestamp;
use serde_json::json;
use tern_backend::{Backend, Event};
use tern_connections::servers::ServerKey;
use tern_protocol::command::Command;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::search::ThreadSearchMatch;
use tern_protocol::shell::{ShellStreamItem, ThreadLocation, ThreadShell};
use tern_sidebar::awaited::Origin;

use super::{draw, open_window, thread};
use crate::state::Input;
use crate::workspace::test_support::{self, SERVER};
use crate::workspace::{Context, Workspace};

const AWAY: &str = "wss://away.invalid";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn picked(this: &Workspace) -> Vec<&str> {
    let picked = this.state.picked().threads().iter();
    picked.map(|thread| thread.0.as_str()).collect()
}

/// The threads that the sidebar lists for their messages.
fn found(this: &mut Workspace) -> Vec<String> {
    let found = this.state.sidebar(Timestamp::now()).found;
    found.iter().map(|row| row.id.0.clone()).collect()
}

/// The window on a server that lists `a`, `b` and `c` in this order, with another server
/// that lists `z`.
struct Scene<'a> {
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
    /// The number of the last change of the rows.
    sequence: u64,
}

fn desk(cx: &mut TestAppContext) -> Scene<'_> {
    let (workspace, cx) = open_window(cx);
    workspace.update(cx, |this, cx| {
        this.change_shell(|shell| shell.threads.push(thread("c")), cx);
        let mut shell = this.shell().clone();
        shell.threads = vec![thread("z")];
        let (backend, _) = Backend::record_requests();
        this.add_server(&ServerKey(AWAY.into()), backend, shell, cx);
        this.select(Some(id("a")), cx);
    });
    draw(cx);
    Scene {
        workspace,
        cx,
        sequence: 0,
    }
}

impl Scene<'_> {
    /// One update of the window, as a batch of a server's events is.
    fn update<R>(
        &mut self,
        update: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        let done = self
            .cx
            .update(|window, cx| workspace.update(cx, |this, cx| update(this, window, cx)));
        draw(self.cx);
        done
    }

    /// Has the server on screen send all of these in one batch.
    fn receive(&mut self, events: impl IntoIterator<Item = Event>) {
        let events: Vec<_> = events.into_iter().collect();
        self.update(|this, _, cx| {
            for event in events {
                this.receive(&ServerKey(SERVER.into()), event, cx);
            }
        });
    }

    fn row(&mut self, thread: ThreadShell) -> Event {
        self.sequence += 1;
        Event::Shell(ShellStreamItem::ThreadUpdated {
            sequence: self.sequence,
            location: ThreadLocation::Active,
            thread: Box::new(thread),
        })
    }

    fn gone(&mut self, thread: &str) -> Event {
        self.sequence += 1;
        Event::Shell(ShellStreamItem::ThreadRemoved {
            sequence: self.sequence,
            location: ThreadLocation::Active,
            thread_id: id(thread),
        })
    }

    fn click(&mut self, thread: &str, modifiers: Modifiers) {
        self.update(|this, window, cx| this.click_thread(id(thread), modifiers, window, cx));
    }

    fn picked(&mut self) -> Vec<String> {
        self.update(|this, _, _| picked(this).into_iter().map(str::to_owned).collect())
    }

    fn open(&mut self) -> Option<String> {
        self.update(|this, _, _| this.state.selected().map(|thread| thread.0.clone()))
    }

    fn search(&mut self, query: &str) {
        let search = self
            .workspace
            .read_with(self.cx, |this, _| this.stage.chrome.sidebar.search.clone());
        self.cx
            .update(|window, cx| search.update(cx, |input, cx| input.focus(window, cx)));
        self.update(|this, window, cx| {
            this.stage
                .chrome
                .sidebar
                .search
                .update(cx, |input, cx| input.set_value("", window, cx))
        });
        self.cx.simulate_input(query);
        draw(self.cx);
    }

    /// Settles the thread on screen, and gives the answer that the server took it.
    fn settle(&mut self, thread: &str) -> Event {
        let (backend, mut sent) = Backend::record_dispatches();
        let (threads, origin) = (vec![id(thread)], Origin::Sidebar);
        self.update(|this, _, cx| {
            this.answer_by(backend);
            this.take(Input::Settle { threads, origin }, cx);
        });
        let mut settles = sent().into_iter();
        let settle = settles.find(|command| matches!(command, Command::ThreadSettle { .. }));
        Event::CommandTaken(settle.expect("it goes").id().clone(), 9)
    }
}

/// What the server says of a search that found `thread`.
fn matched(query: &str, thread: &str) -> Event {
    let found = ThreadSearchMatch {
        thread_id: id(thread),
        project_id: ProjectId("project".into()),
        snippet: format!("the {query} is here"),
        message_id: None,
    };
    Event::SearchResults(query.into(), vec![found])
}

#[test]
fn a_picked_thread_that_goes_is_no_longer_picked_and_another_server_has_none() {
    run("picked_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn picked_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let control = Modifiers::control();
    let pick = match crate::keymap::primary_modifier(control) {
        true => control,
        false => Modifiers::command(),
    };
    let pick_to = Modifiers::shift();
    // The open thread looks picked, so the first pick begins with it.
    desk.click("c", pick);
    assert_eq!(desk.picked(), ["a", "c"]);
    desk.click("c", pick);
    desk.click("b", pick);
    assert_eq!(desk.picked(), ["a", "b"]);
    desk.click("c", pick_to);
    assert_eq!(desk.picked(), ["a", "b", "c"]);

    // One that comes back in the same batch is another by then.
    let batch = [desk.gone("b"), desk.row(thread("b"))];
    desk.receive(batch);
    assert_eq!(desk.picked(), ["a", "c"]);

    desk.update(|this, _, cx| this.switch_to(&ServerKey(AWAY.into()), cx));
    assert_eq!(desk.picked(), [""; 0]);
    desk.update(|this, _, cx| this.switch_to(&ServerKey(SERVER.into()), cx));
    assert_eq!(desk.picked(), [""; 0]);

    // A plain click opens the thread and drops the rest.
    desk.click("a", pick);
    desk.click("b", pick);
    desk.click("c", Modifiers::default());
    assert_eq!((desk.picked(), desk.open()), (vec![], Some("c".into())));
}

#[test]
fn the_search_goes_along_to_another_server_and_a_late_answer_does_not_count() {
    run("searched_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn searched_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let found = |desk: &mut Scene<'_>| desk.update(|this, _, _| found(this));
    desk.search("needle");
    desk.receive([matched("needl", "b")]);
    assert_eq!(found(&mut desk), [""; 0]);
    desk.receive([matched("needle", "b")]);
    assert_eq!(found(&mut desk), ["b"]);
    // What was found stays while the same is searched for, and goes with more words.
    desk.search("needles");
    assert_eq!(found(&mut desk), [""; 0]);
    desk.receive([matched("needle", "b")]);
    assert_eq!(found(&mut desk), [""; 0]);
    desk.receive([matched("needles", "b")]);
    assert_eq!(found(&mut desk), ["b"]);

    desk.update(|this, _, cx| this.switch_to(&ServerKey(AWAY.into()), cx));
    let typed = desk.update(|this, _, cx| {
        this.stage
            .chrome
            .sidebar
            .search
            .read(cx)
            .value()
            .to_string()
    });
    assert_eq!(typed, "needles");
    assert_eq!(found(&mut desk), [""; 0]);
}

#[test]
fn a_syllable_that_is_being_composed_narrows_the_list() {
    run("composed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn composed_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let korean = desk.row(ThreadShell {
        title: "한글".into(),
        ..thread("k")
    });
    desk.receive([korean]);
    desk.search("");
    let shows = |desk: &mut Scene<'_>| {
        let mut shows = |id| desk.cx.debug_bounds(id).is_some();
        (shows("sidebar-thread-a"), shows("sidebar-thread-k"))
    };
    assert_eq!(shows(&mut desk), (true, true));
    for (text, a, k) in [("하", false, false), ("한", false, true)] {
        desk.update(|this, window, cx| {
            this.stage.chrome.sidebar.search.update(cx, |field, cx| {
                field.replace_and_mark_text_in_range(None, text, Some(1..1), window, cx)
            });
        });
        assert_eq!(shows(&mut desk), (a, k), "{text}");
    }
}

#[test]
fn a_thread_found_by_a_message_opens_with_find_at_that() {
    run("found_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn found_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let finds = |desk: &mut Scene<'_>| {
        draw(desk.cx);
        desk.cx
            .update(|window, _| !window.find_all("find-next").is_empty())
    };
    desk.search("needle");
    desk.receive([matched("needle", "b")]);
    desk.click("c", Modifiers::default());
    assert_eq!(
        (desk.open().as_deref(), finds(&mut desk)),
        (Some("c"), false)
    );
    desk.click("b", Modifiers::default());
    assert_eq!(
        (desk.open().as_deref(), finds(&mut desk)),
        (Some("b"), true)
    );
}

#[test]
fn what_follows_a_settled_thread_goes_by_the_list_as_the_answer_comes() {
    run("followed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn followed_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    // The next in the batch has `c` come first.
    let taken = desk.settle("a");
    let first = ThreadShell {
        latest_user_authored_message_at: Some("2026-12-02T12:00:00Z".into()),
        ..thread("b")
    };
    let batch = [taken, desk.row(first)];
    desk.receive(batch);
    assert_eq!(desk.open().as_deref(), Some("b"));

    // And so does what comes of the thread that opened.
    let taken = desk.settle("b");
    desk.update(|this, _, cx| {
        this.receive(&ServerKey(SERVER.into()), taken, cx);
        let next = this.state.selected().expect("another opened").0.clone();
        let texts: Vec<String> = (0..3).map(|nth| format!("Answer {nth}")).collect();
        test_support::answer(this, &next, &texts, cx);
    });
    desk.update(|this, _, cx| {
        let view = this.stage.conversations.main.read(cx);
        assert_eq!(view.scroller(cx).read(cx).item_count(), 3);
    });
}

#[test]
fn what_follows_a_settled_thread_goes_by_the_order_that_moved_with_its_project() {
    run("moved_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn moved_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    desk.update(|this, _, cx| {
        let listing = this.state.sidebar_listing(Timestamp::now());
        tern_sidebar_view::prefs::update_sidebar(cx, |sidebar| {
            let moved = sidebar.move_thread(
                SERVER,
                &listing,
                "folder:/project",
                &id("c"),
                &id("b"),
                false,
            );
            assert!(moved);
        });
    });
    let taken = desk.settle("a");
    desk.sequence += 1;
    let project = json!({
        "id": "project", "title": "Project", "workspaceRoot": "/moved",
        "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
    });
    let moved = Event::Shell(ShellStreamItem::ProjectUpdated {
        sequence: desk.sequence,
        project: Box::new(serde_json::from_value(project).unwrap()),
    });
    desk.receive([moved, taken]);
    assert_eq!(desk.open().as_deref(), Some("c"));
}

#[test]
fn what_a_server_off_screen_sends_changes_nothing_of_the_one_on_screen() {
    run("off_screen_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn off_screen_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let (home, away) = (ServerKey(SERVER.into()), ServerKey(AWAY.into()));
    // It has threads of the same ids, as one that was made from a copy does.
    let pick_to = Modifiers::shift();
    desk.click("c", pick_to);
    assert_eq!(desk.picked(), ["a", "b", "c"]);
    let (lists, drops) = (desk.row(thread("b")), desk.gone("b"));
    desk.update(|this, _, cx| {
        this.receive(&away, lists, cx);
        this.receive(&away, drops, cx);
    });
    assert_eq!(desk.picked(), ["a", "b", "c"]);

    // The window goes to it in the batch in which its rows and the answer of the other
    // server come.
    let taken = desk.settle("a");
    let rows = [desk.row(thread("c")), desk.row(thread("y"))];
    desk.update(|this, _, cx| {
        for row in rows {
            this.receive(&away, row, cx);
        }
        this.switch_to(&away, cx);
        this.select(Some(id("z")), cx);
        this.receive(&home, taken, cx);
    });
    assert_eq!((desk.open().as_deref(), desk.picked()), (Some("z"), vec![]));
    let listed: Vec<String> = desk.update(|this, _, _| {
        let listing = this.state.sidebar_listing(Timestamp::now());
        listing.threads().map(|thread| thread.0.clone()).collect()
    });
    assert_eq!(listed, ["c", "y", "z"]);
}
