//! Which thread a server streams to the main conversation, and what else that is given.

use tern_protocol::ids::ThreadId;
use tern_protocol::shell::ThreadShell;

use super::super::super::TabChange;
use super::beside::{listing, select, subagent};
use super::*;

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// A window on a server that lists the thread `a`.
fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    window.shell(server, rows("idle"));
    (window, server)
}

impl Window {
    /// The row of the thread on screen, as its conversation is given it.
    fn row_shown(&self) -> Option<ThreadShell> {
        let [main, _] = self.state.shown().talks;
        main.row
    }

    /// The threads that `input` has servers stream from now on.
    fn streams(&mut self, input: Input) -> Vec<(ServerId, Option<ThreadId>)> {
        let requests = self.take(input).requests.into_iter();
        let streamed = requests.filter_map(|request| match request {
            Request::FollowConversation { server, thread } => Some((server, thread)),
            Request::FollowBeside { .. }
            | Request::Dispatch { .. }
            | Request::MakeNoProject { .. }
            | Request::ChangeProject { .. }
            | Request::CheckProvider { .. }
            | Request::CheckProviders { .. }
            | Request::FollowSetup { .. }
            | Request::Limits { .. }
            | Request::Accounts(_)
            | Request::ClaudeSetup { .. }
            | Request::Watch { .. }
            | Request::CloseTerminal { .. }
            | Request::SearchMessages { .. }
            | Request::LoadAttachment { .. }
            | Request::Git { .. }
            | Request::Stash(_)
            | Request::WriteFile(_)
            | Request::Answer { .. }
            | Request::Send { .. }
            | Request::TellBrowsers { .. }
            | Request::CloseDevice { .. }
            | Request::ReadFile { .. }
            | Request::SearchFiles { .. }
            | Request::StopSearch { .. }
            | Request::ReadArchive { .. }
            | Request::Workflows { .. } => None,
        });
        streamed.collect()
    }
}

#[test]
fn a_thread_is_streamed_from_when_the_window_goes_there_until_it_leaves() {
    let (mut window, home) = window();
    let select = |thread: Option<&str>| Input::Select(thread.map(id));
    assert_eq!(window.streams(select(Some("a"))), [(home, Some(id("a")))]);
    assert_eq!(window.streams(select(Some("a"))), []);
    // Each one it goes to, also where the next input has it go on.
    for thread in ["b", "c", "a"] {
        assert_eq!(
            window.streams(select(Some(thread))),
            [(home, Some(id(thread)))]
        );
    }
    assert_eq!(window.streams(new_thread("project")), [(home, None)]);
    assert_eq!(window.streams(new_thread("project")), []);
    window.take(select(Some("a")));

    // The server that is left streams none, and the next has none to stream yet.
    let away = window.follow(AWAY, "away");
    assert_eq!(window.streams(Input::ServerLeft), [(home, None)]);
    assert_eq!(window.streams(Input::ServerShown(key(AWAY))), []);
    assert_eq!(window.streams(select(Some("a"))), [(away, Some(id("a")))]);
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(HOME)));
    assert_eq!(window.streams(select(Some("a"))), [(home, Some(id("a")))]);
}

#[test]
fn a_connection_that_comes_back_does_not_have_the_thread_streamed_again() {
    let (mut window, server) = window();
    window.take(Input::Select(Some(id("a"))));
    for link in [
        Link::Disconnected("gone".into()),
        Link::Connecting,
        Link::Connected,
    ] {
        assert_eq!(window.streams(Input::Linked { server, link }), []);
    }
    window.shell(server, rows("idle"));
    // One the user goes to meanwhile is asked for, which the backend keeps for later.
    window.link(server, Link::Connecting);
    let gone_to = window.streams(Input::Select(Some(id("b"))));
    assert_eq!(gone_to, [(server, Some(id("b")))]);

    // Paired again, it is another connection, which was asked for nothing.
    let again = window.follow(HOME, "again");
    window.take(Input::Select(None));
    let streamed = window.streams(Input::Select(Some(id("b"))));
    assert_eq!(streamed, [(again, Some(id("b")))]);
}

#[test]
fn the_conversation_is_given_what_its_server_can_once_that_said_so() {
    let (mut window, server) = window();
    window.take(Input::Select(Some(id("a"))));
    // Whether its composer offers a side chat, and a new thread to start without a project.
    let offers = |window: &Window| {
        let [main, _] = window.state.shown().talks;
        let server = window.state.servers().active();
        let or_none = server.is_some_and(Server::offers_no_project);
        (main.composer.side_chats, or_none)
    };
    assert_eq!(window.row_shown().map(|row| row.id), Some(id("a")));
    assert_eq!(offers(&window), (false, false));

    let environment = |side_chats: bool| json!({ "environmentId": "home", "capabilities": { "sideChats": side_chats } });
    for side_chats in [true, false] {
        let mut config = config();
        config["environment"] = environment(side_chats);
        window.config(server, config);
        assert_eq!(offers(&window), (side_chats, true));
    }
    // An older server does not say, which means no.
    window.config(server, json!({ "providers": [] }));
    assert_eq!(offers(&window), (false, false));

    // The row is the one of now, and a new thread has none.
    window.shell(server, rows("running"));
    let row = window.row_shown().unwrap();
    assert!(row.status.is_live());
    window.take(new_thread("project"));
    assert_eq!(window.row_shown(), None);
}

/// Whether the state gives the same row of each thread as one that goes through the list.
#[track_caller]
fn finds_the_rows(window: &Window, after: &str) {
    let server = window.state.servers().active();
    for thread in ["a", "b", "c", "new"].map(id) {
        let mut rows = server.iter().flat_map(|server| &server.shell().threads);
        let row = rows.find(|row| row.id == thread);
        assert_eq!(window.state.row(&thread), row, "{thread:?} after {after}");
    }
}

#[test]
fn a_thread_is_found_as_the_list_has_it_after_every_change() {
    let mut window = Window::new();
    finds_the_rows(&window, "no server");
    let home = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    finds_the_rows(&window, "a server that is not reached");
    window.link(home, Link::Connected);
    finds_the_rows(&window, "a connection");

    let row =
        |thread: &str, folder: &str| listing(&[(thread, folder)])["snapshot"]["threads"][0].clone();
    let updated = |sequence: u64, location: &str, thread: Value| {
        json!({
            "kind": "thread.updated", "sequence": sequence, "location": location,
            "thread": thread,
        })
    };
    let removed = |sequence: u64, thread: &str| {
        json!({
            "kind": "thread.removed", "sequence": sequence, "location": "active",
            "threadId": thread,
        })
    };
    let first = 1_000;
    for (after, item) in [
        (
            "a snapshot",
            listing(&[("a", "/1"), ("b", "/1"), ("c", "/1")]),
        ),
        ("a change", updated(first, "active", row("b", "/2"))),
        (
            "one that came late",
            updated(1, "active", row("b", "/late")),
        ),
        (
            "a new thread",
            updated(first + 1, "active", row("new", "/1")),
        ),
        ("one that is removed", removed(first + 2, "a")),
        (
            "one that is archived",
            updated(first + 3, "archive", row("b", "/2")),
        ),
        (
            "one that is back",
            updated(first + 4, "active", row("a", "/3")),
        ),
        (
            "a snapshot with one twice",
            listing(&[("a", "/1"), ("b", "/1"), ("a", "/2"), ("c", "/1")]),
        ),
        (
            "a change of that",
            updated(first + 5, "active", row("a", "/4")),
        ),
        ("its end", removed(first + 6, "a")),
        (
            "a snapshot in another order",
            listing(&[("c", "/1"), ("a", "/1")]),
        ),
        ("an empty one", listing(&[])),
    ] {
        window.shell(home, item);
        finds_the_rows(&window, after);
    }

    window.shell(home, listing(&[("a", "/home")]));
    let away = window.follow(AWAY, "token");
    window.shell(away, listing(&[("b", "/away"), ("a", "/away")]));
    window.take(Input::ServerShown(key(AWAY)));
    finds_the_rows(&window, "another server");
}

#[test]
fn nothing_goes_through_the_threads_for_what_shows_of_two_of_them() {
    for count in [10, 1_000] {
        let threads: Vec<String> = (0..count).map(|nth| format!("t{nth}")).collect();
        let listed: Vec<(&str, &str)> = threads.iter().map(|id| (id.as_str(), "/w")).collect();
        let (mut window, server) = super::beside::window();
        let mut rows = listing(&listed);
        for row in rows["snapshot"]["threads"].as_array_mut().unwrap() {
            // It works in the folder of its project.
            row["worktreePath"] = Value::Null;
        }
        window.shell(server, rows);
        window.take(select(threads.last().unwrap()));
        window.tab(TabChange::Open(subagent(&threads[count - 2])));
        let taken = |window: &Window| window.server(HOME).rows.taken_whole();
        let before = taken(&window);
        let shown = window.state.shown();
        assert_eq!(taken(&window), before, "of {count}");
        assert!(shown.talks.iter().all(|talk| talk.row.is_some()));
        assert!(shown.beside.folder.is_some());
    }
}
