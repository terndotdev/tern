//! Who gets a file that was asked for, which text search runs, and how long the notice of a
//! file that could not open shows.

use tern_core::Unique;
use tern_core::panel::owners::Owner;
use tern_core::panel::{PanelTab, ToolTab};
use tern_protocol::ids::ThreadId;
use tern_protocol::project::SearchContentsInput;

use super::super::super::files::NOTICE_FOR;
use super::super::super::{FileAsked, FileChange, PanelChange, Reply, Slot, TabChange};
use super::*;

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn select(thread: &str) -> Input {
    Input::Select(Some(id(thread)))
}

fn asked(path: &str, line: Option<u32>) -> FileAsked {
    FileAsked {
        cwd: "/project".into(),
        path: path.into(),
        line,
    }
}

/// A window on the thread `a` of a server that lists the project with it.
fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(home, Link::Connected);
    window.shell(home, rows("idle"));
    window.shell(home, json!({ "kind": "synchronized" }));
    window.take(Input::Select(Some(id("a"))));
    (window, home)
}

impl Window {
    fn files(&mut self, change: FileChange) -> Out {
        self.take(Input::Files(change))
    }

    fn ask_for(&mut self, file: FileAsked) {
        let owner = self.state.panel_owner().clone();
        let out = self.files(FileChange::Ask { owner, file });
        assert!(matches!(out.requests[..], [Request::ReadFile { .. }]));
    }

    /// Whose panel `file` opens in as `server` sends it now, if anybody's.
    fn reader(&mut self, server: ServerId, file: FileAsked) -> Option<Owner> {
        let reply = self.files(FileChange::Came { server, file }).reply?;
        let Reply::ReadFor(owner) = reply else {
            panic!("{reply:?} is of something else");
        };
        Some(owner)
    }

    /// Has the Search tab on screen search, and gives the number of that.
    fn search(&mut self, ticket: u64) -> Unique {
        let slot = self.state.panel().slot();
        let input = SearchContentsInput {
            cwd: "/project".into(),
            query: "text".into(),
            limit: 1,
            case_sensitive: false,
            whole_word: false,
            use_regex: false,
        };
        let out = self.files(FileChange::Search {
            slot,
            ticket,
            input,
        });
        let [Request::SearchFiles { number, .. }] = out.requests[..] else {
            panic!("the server searches");
        };
        assert_eq!(self.state.searching_panel(), Some(slot));
        number
    }

    fn found(&mut self, number: Unique) -> Option<(Slot, u64)> {
        let reply = self.files(FileChange::Found(number)).reply;
        reply.map(|reply| {
            let Reply::FoundFor { slot, ticket } = reply else {
                panic!("{reply:?} is of something else");
            };
            (slot, ticket)
        })
    }

    /// Whether `input` stops the search that runs.
    fn stops(&mut self, input: Input) -> bool {
        let out = self.take(input);
        let is_stop = |request: &Request| matches!(request, Request::StopSearch { .. });
        let stops = out.requests.iter().any(is_stop);
        assert_eq!(stops, self.state.searching_panel().is_none());
        stops
    }
}

#[test]
fn a_file_goes_to_who_asked_for_it_at_that_line_first() {
    let (mut window, home) = window();
    window.take(new_thread("project"));
    window.ask_for(asked("one.rs", None));
    window.ask_for(asked("one.rs", Some(3)));
    // The new thread becomes one, and what it asked for is that one's.
    window.take(Input::Panel(PanelChange::Starts {
        project: ProjectId("project".into()),
        thread: id("b"),
    }));
    window.take(Input::Select(Some(id("b"))));
    window.take(Input::Select(Some(id("a"))));
    window.ask_for(asked("one.rs", None));

    let (a, b) = (Owner::Thread(id("a")), Owner::Thread(id("b")));
    let mut reader = |line| window.reader(home, asked("one.rs", line));
    assert_eq!(reader(None), Some(b.clone()));
    assert_eq!(reader(None), Some(a));
    assert_eq!(reader(Some(3)), Some(b));
    assert_eq!(reader(Some(3)), None);
}

#[test]
fn a_file_is_for_nobody_once_the_window_left_its_server() {
    let (mut window, home) = window();
    let away = window.follow(AWAY, "token");
    let go_to = |window: &mut Window, server: &str| {
        window.take(Input::ServerLeft);
        window.take(Input::ServerShown(key(server)));
        window.take(select("b"));
    };
    let file = || asked("one.rs", None);
    let b = Some(Owner::Thread(id("b")));
    window.ask_for(file());
    window.ask_for(file());
    go_to(&mut window, AWAY);
    window.ask_for(file());
    // It comes while another server is on screen, whose own answer is still to come.
    assert_eq!(window.reader(home, file()), None);
    assert_eq!(window.reader(away, file()), b);
    // What is asked for after that waits for its own answer.
    window.ask_for(file());
    go_to(&mut window, HOME);
    window.ask_for(file());
    assert_eq!(window.reader(away, file()), None);
    assert_eq!(window.reader(home, file()), None);
    assert_eq!(window.reader(home, file()), b);

    // Nor does one of a server that is followed anew.
    window.ask_for(file());
    window.take(Input::ServerLeft);
    let again = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.take(select("b"));
    window.ask_for(file());
    assert_eq!(window.reader(home, file()), None);
    assert_eq!(window.reader(again, file()), b);
}

#[test]
fn the_notice_of_a_file_goes_as_the_window_wakes_for_it() {
    let (mut window, _) = window();
    let refuse = |path: &str| {
        Input::Files(FileChange::Refused {
            path: path.into(),
            reason: "It failed.".into(),
        })
    };
    let shown = |window: &Window| window.state.file_notice().map(|notice| notice.path.clone());
    let half = NOTICE_FOR / 2;
    window.take(refuse("one"));
    window.now += half;
    window.take(refuse("two"));
    window.now += half;
    window.take(Input::Woke(Timestamp::UNIX_EPOCH));
    assert_eq!(
        shown(&window).as_deref(),
        Some("two"),
        "it has its own time"
    );
    assert_eq!(window.state.wakes().earliest(), window.now + half);
    window.now += half;
    window.take(Input::Select(None));
    assert_eq!(shown(&window).as_deref(), Some("two"));
    window.take(Input::Woke(Timestamp::UNIX_EPOCH));
    assert_eq!(shown(&window), None);

    window.take(refuse("three"));
    window.files(FileChange::NoticeGone);
    assert_eq!(shown(&window), None);
}

#[test]
fn only_the_search_asked_for_last_has_an_answer() {
    let (mut window, _) = window();
    let slot = window.state.panel().slot();
    let first = window.search(1);
    let second = window.search(2);
    assert_eq!(window.found(first), None);
    window.take(Input::Select(None));
    assert_eq!(window.found(second), Some((slot, 2)));
    assert_eq!(window.found(second), None);
    assert_eq!(window.state.searching_panel(), None);
}

#[test]
fn a_search_ends_with_its_tab_its_panel_and_its_server() {
    let search = PanelTab::Tool(ToolTab::Search);
    let (mut window, home) = window();
    window.take(new_thread("project"));
    let other = window.state.panel().slot();
    window.take(Input::Select(Some(id("a"))));
    let slot = window.state.panel().slot();
    let in_panel = |change| Input::Panel(PanelChange::In(slot, change));
    window.take(in_panel(TabChange::Open(search.clone())));
    window.search(1);
    assert!(!window.stops(Input::Files(FileChange::StopSearch(other))));
    assert!(window.stops(in_panel(TabChange::Close(search.clone()))));

    window.take(in_panel(TabChange::Open(search)));
    window.search(2);
    let rows_of = |window: &mut Window, threads: Value| {
        let mut rows = rows("idle");
        if threads.is_array() {
            rows["snapshot"]["threads"] = threads;
        }
        let (item, time) = (serde_json::from_value(rows).unwrap(), window.time());
        window.stops(Input::Shell {
            server: home,
            item,
            time,
        })
    };
    assert!(!rows_of(&mut window, Value::Null));
    // The thread that is gone is left, and its panel goes along.
    assert!(rows_of(&mut window, json!([])));

    window.search(3);
    assert!(window.stops(Input::ServerLeft));
}
