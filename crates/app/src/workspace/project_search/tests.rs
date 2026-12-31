//! One text search runs on the server at a time, for the Search tab that asked last.

use std::time::Duration;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use tern_backend::RecordedFiles::{self, CancelSearch, Search};
use tern_backend::{Backend, Event};
use tern_connections::servers::ServerKey;
use tern_core::panel::{PanelTab, ToolTab};
use tern_core::{RpcError, Unique};
use tern_protocol::ids::ThreadId;

use crate::workspace::Workspace;
use crate::workspace::test_support::{self, SERVER, open_window};

const TAB: PanelTab = PanelTab::Tool(ToolTab::Search);

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// A window, and what its server is asked.
struct Searching<'a> {
    workspace: Entity<Workspace>,
    asked: Box<dyn FnMut() -> Vec<RecordedFiles>>,
    cx: &'a mut VisualTestContext,
}

impl<'a> Searching<'a> {
    fn open(cx: &'a mut TestAppContext) -> Self {
        let (workspace, cx) = open_window(cx);
        let (backend, asked) = Backend::record_files();
        workspace.update(cx, |this, _| this.answer_by(backend));
        let mut window = Self {
            workspace,
            asked: Box::new(asked),
            cx,
        };
        window.go_to("a");
        window
    }

    fn draw(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn go_to(&mut self, thread: &str) {
        let thread = Some(ThreadId(thread.into()));
        self.workspace
            .update(self.cx, |this, cx| this.select(thread, cx));
        self.draw();
    }

    /// Types `query` in the Search tab, which opens for it, and gives the number that the
    /// server gets with it.
    #[track_caller]
    fn search(&mut self, query: &str) -> Unique {
        self.cx.update(|window, cx| {
            self.workspace
                .update(cx, |this, cx| this.toggle_project_search(window, cx))
        });
        self.draw();
        self.cx.simulate_input(query);
        self.sent(query)
    }

    /// The number of the search for `query`, the one thing the server is asked once the
    /// user paused.
    #[track_caller]
    fn sent(&mut self, query: &str) -> Unique {
        let asked = self.asked();
        let [Search(number, text)] = asked.as_slice() else {
            panic!("one search goes: {asked:?}");
        };
        assert_eq!(text, query);
        *number
    }

    /// What the server is asked by the time the user has paused.
    fn asked(&mut self) -> Vec<RecordedFiles> {
        self.cx.run_until_parked();
        self.cx.executor().advance_clock(Duration::from_secs(1));
        self.draw();
        (self.asked)()
    }

    fn answer(&mut self, number: Unique) {
        let found = Event::ContentsFound {
            ticket: number,
            result: Err(RpcError::Interrupted),
        };
        self.workspace.update(self.cx, |this, cx| {
            this.receive(&ServerKey(SERVER.into()), found, cx)
        });
        self.draw();
    }
}

#[test]
fn a_search_goes_on_while_another_thread_shows() {
    run("left_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn left_in_scratch(cx: &mut TestAppContext) {
    let mut window = Searching::open(cx);
    let number = window.search("one");
    window.go_to("b");
    window.go_to("a");
    assert_eq!(window.asked(), [], "it is still out");
    window.go_to("b");
    window.answer(number);
    window.go_to("a");
    assert_eq!(window.asked(), [], "it was answered");
}

#[test]
fn a_search_that_another_replaced_is_asked_for_again_as_its_tab_shows() {
    run("replaced_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn replaced_in_scratch(cx: &mut TestAppContext) {
    let mut window = Searching::open(cx);
    let first = window.search("one");
    window.go_to("b");
    let second = window.search("two");
    assert_ne!(first, second);
    // Too late to count, as the server stopped it.
    window.answer(first);
    window.go_to("a");
    let third = window.sent("one");
    window.answer(third);
    window.go_to("b");
    window.sent("two");
}

#[test]
fn a_search_stops_with_its_tab_its_thread_and_its_server() {
    run("stopped_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn stopped_in_scratch(cx: &mut TestAppContext) {
    let mut window = Searching::open(cx);
    let close = |window: &mut Searching<'_>| {
        window
            .workspace
            .update(window.cx, |this, cx| this.close_panel_tab(&TAB, cx));
        window.asked()
    };
    let number = window.search("answered");
    window.answer(number);
    assert_eq!(close(&mut window), []);
    window.search("closed");
    assert_eq!(close(&mut window), [CancelSearch]);

    // Its thread goes while another shows.
    window.go_to("b");
    window.search("gone");
    window.go_to("a");
    window.workspace.update(window.cx, |this, cx| {
        this.change_shell(
            |shell| shell.threads.retain(|row| row.id.as_str() == "a"),
            cx,
        );
        this.drop_gone_panels(cx);
    });
    assert_eq!(window.asked(), [CancelSearch]);

    window.search("left");
    window.workspace.update(window.cx, |this, cx| {
        this.drop_server(&ServerKey(SERVER.into()), cx)
    });
    assert_eq!(window.asked(), [CancelSearch]);
}
