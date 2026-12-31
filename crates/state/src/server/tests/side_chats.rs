//! Side chats: whoever asked for one hears once how that ended, and what is asked of the
//! server for it names that one alone.

use tern_core::command::delete_thread;
use tern_core::panel::{PanelTab, ToolTab};
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_sidebar::awaited::Origin;

use super::super::super::side_chats::START_TIMEOUT;
use super::super::super::{NoSideChat, Reply, SideChatChange, SideChatEnd, TabChange};
use super::beside::{id, listing, select, side_chat as start, window};
use super::*;

const CHANGES: PanelTab = PanelTab::Tool(ToolTab::Changes);

/// How the side chats on their way ended by `out`, each by its name.
fn ends(out: &Out) -> Vec<(String, SideChatEnd)> {
    let effects = out.effects.iter();
    let ends = effects.filter_map(|effect| {
        let Effect::SideChatEnded { fork, end, .. } = effect else {
            return None;
        };
        Some((fork.side.0.clone(), end.clone()))
    });
    ends.collect()
}

fn end(side: &str, end: SideChatEnd) -> Vec<(String, SideChatEnd)> {
    vec![(side.to_owned(), end)]
}

/// The threads that `out` has the server delete unless something was said there.
fn thrown_away(out: &Out) -> Vec<&str> {
    let requests = out.requests.iter();
    let deleted = requests.filter_map(|request| {
        let Request::Dispatch { command, .. } = request else {
            return None;
        };
        let Command::ThreadDelete {
            thread_id,
            only_if_unused: true,
            ..
        } = &**command
        else {
            return None;
        };
        Some(thread_id.as_str())
    });
    deleted.collect()
}

fn side(name: &str) -> PanelTab {
    PanelTab::SideChat(id(name))
}

impl Window {
    /// Has the server on screen fork `parent` into `side`.
    fn fork(&mut self, parent: &str, side: &str) {
        let out = self.take(start(parent, side));
        assert_eq!(out.reply, Some(Reply::SideChat(Ok(()))));
        assert!(
            matches!(&out.requests[..], [Request::Dispatch { command, .. }]
                if matches!(&**command, Command::ThreadFork { source_thread_id, target_thread_id, .. }
                    if *source_thread_id == id(parent) && *target_thread_id == id(side)))
        );
        assert_eq!(self.state.starting_side_chat(), Some(&id(side)));
    }

    fn list_threads(&mut self, server: ServerId, threads: &[&str]) -> Out {
        let threads: Vec<_> = threads.iter().map(|thread| (*thread, "/a")).collect();
        self.shell_out(server, listing(&threads))
    }

    fn shown_tabs(&self) -> &[PanelTab] {
        self.state.panel().tabs().tabs()
    }

    fn wake(&mut self) -> Out {
        let time = self.time();
        self.take(Input::Woke(time))
    }
}

#[test]
fn a_side_chat_opens_beside_its_thread_once_it_is_listed() {
    // On screen, and while another thread is.
    for on_screen in ["a", "b"] {
        let (mut window, home) = window();
        window.take(select(on_screen));
        window.fork("a", "side");
        assert_eq!(ends(&window.list_threads(home, &["a", "b"])), []);
        let out = window.list_threads(home, &["a", "b", "side"]);
        assert_eq!(ends(&out), end("side", SideChatEnd::Listed));
        assert_eq!(thrown_away(&out), [] as [&str; 0]);
        assert_eq!(window.state.side_chat_of(&id("a")), Some(&id("side")));
        assert_eq!(window.shown_tabs().is_empty(), on_screen == "b");
        window.take(select("a"));
        assert_eq!(window.shown_tabs(), [side("side")]);
        assert_eq!(window.state.beside_tab(), Some(side("side")));
        // It stays with its thread, also behind another tab.
        window.tab(TabChange::Open(CHANGES));
        window.take(select("b"));
        assert!(window.shown_tabs().is_empty());
        window.take(select("a"));
        assert_eq!(window.shown_tabs(), [side("side"), CHANGES]);
        assert!(window.state.panel().tabs().is_active(&CHANGES));

        // The time it had ends nothing any more.
        window.now += START_TIMEOUT;
        let out = window.wake();
        assert_eq!((ends(&out), thrown_away(&out)), (vec![], vec![]));
    }
}

#[test]
fn one_side_chat_starts_at_a_time_and_none_without_a_server() {
    let refused = |out: Out| {
        assert!(out.requests.is_empty() && out.effects.is_empty());
        let Some(Reply::SideChat(Err(why))) = out.reply else {
            panic!("it says why");
        };
        why
    };
    let (mut window, _) = window();
    window.fork("a", "one");
    let why = refused(window.take(start("b", "two")));
    assert_eq!(why, NoSideChat::AnotherStarts);
    assert_eq!(window.state.starting_side_chat(), Some(&id("one")));
    let mut alone = Window::new();
    assert_eq!(
        refused(alone.take(start("a", "one"))),
        NoSideChat::NotConnected
    );
}

#[test]
fn a_side_chat_that_is_not_listed_in_time_is_given_up_and_thrown_away() {
    let (mut window, home) = window();
    window.fork("a", "side");
    let due = window.now + START_TIMEOUT;
    assert_eq!(window.state.wakes().earliest(), due);
    window.now = due - Duration::from_millis(1);
    assert_eq!(ends(&window.wake()), []);
    window.now = due;
    let out = window.wake();
    assert_eq!(ends(&out), end("side", SideChatEnd::TooLate));
    assert_eq!(thrown_away(&out), ["side"]);
    assert_eq!(window.state.starting_side_chat(), None);
    // It may be there all the same until the server deleted it. It opens no more, and no
    // one hears of it again.
    let out = window.list_threads(home, &["a", "b", "side"]);
    assert_eq!((ends(&out), thrown_away(&out)), (vec![], vec![]));
    assert!(window.shown_tabs().is_empty());
    let out = window.wake();
    assert_eq!((ends(&out), thrown_away(&out)), (vec![], vec![]));
    // Another can start by then.
    window.fork("a", "next");
}

#[test]
fn a_list_that_comes_first_in_the_update_its_time_ends_wins() {
    let (mut window, home) = window();
    window.fork("a", "side");
    window.now += START_TIMEOUT;
    let out = window.list_threads(home, &["a", "side"]);
    assert_eq!(ends(&out), end("side", SideChatEnd::Listed));
    let out = window.wake();
    assert_eq!((ends(&out), thrown_away(&out)), (vec![], vec![]));
    assert_eq!(window.shown_tabs(), [side("side")]);
}

#[test]
fn a_refusal_ends_the_side_chat_that_it_names_alone() {
    let (mut window, _) = window();
    window.fork("a", "side");
    let refuse = |side: &str| {
        Input::SideChats(SideChatChange::Refused {
            side: id(side),
            reason: "no room".into(),
        })
    };
    assert_eq!(ends(&window.take(refuse("another"))), []);
    let out = window.take(refuse("side"));
    let refused = SideChatEnd::Refused("no room".into());
    assert_eq!(ends(&out), end("side", refused));
    assert_eq!(thrown_away(&out), [] as [&str; 0], "the server made none");
    assert_eq!(ends(&window.take(refuse("side"))), []);
}

#[test]
fn leaving_the_server_ends_its_side_chats() {
    let (mut window, home) = window();
    window.fork("a", "open");
    window.list_threads(home, &["a", "open"]);
    window.fork("a", "side");
    let out = window.take(Input::ServerLeft);
    assert_eq!(ends(&out), end("side", SideChatEnd::Left));
    assert_eq!(thrown_away(&out), [] as [&str; 0]);
    assert_eq!(window.state.side_chat_of(&id("a")), None);
    let out = window.list_threads(home, &["a", "side"]);
    assert_eq!(ends(&out), []);
    window.now += START_TIMEOUT;
    let out = window.wake();
    assert_eq!((ends(&out), thrown_away(&out)), (vec![], vec![]));
}

#[test]
fn a_side_chat_that_closes_is_thrown_away_unless_it_is_gone() {
    let close = || Input::SideChats(SideChatChange::Close(id("side")));
    for is_gone in [false, true] {
        let (mut window, home) = window();
        window.fork("a", "side");
        window.list_threads(home, &["a", "side"]);
        if is_gone {
            window.list_threads(home, &["a"]);
            assert_eq!(window.shown_tabs(), [side("side")], "its tab says so");
        }
        let out = window.take(close());
        let expected: &[&str] = if is_gone { &[] } else { &["side"] };
        assert_eq!(thrown_away(&out), expected);
        assert!(window.shown_tabs().is_empty());
        assert_eq!(thrown_away(&window.take(close())), [] as [&str; 0]);
    }

    // So is the one that a new one takes the place of.
    let (mut window, home) = window();
    window.fork("a", "one");
    window.list_threads(home, &["a", "one"]);
    window.fork("a", "two");
    let out = window.list_threads(home, &["a", "one", "two"]);
    assert_eq!(thrown_away(&out), ["one"]);
    assert_eq!(window.shown_tabs(), [side("two")]);
}

#[test]
fn a_side_chat_goes_with_its_thread_once_the_list_is_whole() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(home, Link::Connected);
    window.list_threads(home, &["a", "side"]);
    window.take(select("a"));
    window.take(start("a", "side"));
    assert_eq!(window.state.side_chat_of(&id("a")), Some(&id("side")));
    // The list may still lack what is there.
    window.list_threads(home, &["side"]);
    assert_eq!(window.state.side_chat_of(&id("a")), Some(&id("side")));
    window.shell(home, json!({ "kind": "synchronized" }));
    assert_eq!(window.state.side_chat_of(&id("a")), None);
}

#[test]
fn a_side_chat_that_the_user_deletes_closes_with_the_answer_or_its_row() {
    // Whichever comes first, and nothing for the other.
    for row_first in [false, true] {
        let (mut window, home) = window();
        window.fork("a", "side");
        window.list_threads(home, &["a", "side"]);
        let delete = || {
            let command = delete_thread(id("side"));
            let id = command.id().clone();
            (Input::Send(Box::new(command), Origin::Conversation), id)
        };
        let answered = |command, taken| Input::CommandAnswered {
            server: home,
            command,
            taken,
        };
        // One that the server refused stays.
        let (refused, command) = delete();
        window.take(refused);
        window.take(answered(command, None));
        assert_eq!(window.shown_tabs(), [side("side")]);

        let (deletes, command) = delete();
        assert_eq!(window.take(deletes).requests.len(), 1);
        // Confirmed twice, it goes once.
        assert!(window.take(delete().0).requests.is_empty());
        assert_eq!(window.shown_tabs(), [side("side")]);
        if row_first {
            window.list_threads(home, &["a"]);
        } else {
            window.take(answered(command, Some(9)));
        }
        assert!(window.shown_tabs().is_empty(), "{row_first}");
        assert_eq!(window.state.side_chat_of(&id("a")), None::<&ThreadId>);
    }
}

#[test]
fn one_that_is_gone_as_the_user_confirms_its_deletion_closes_and_takes_no_other_along() {
    let (mut window, home) = window();
    window.fork("a", "one");
    window.list_threads(home, &["a", "one"]);
    window.list_threads(home, &["a"]);
    window.fork("a", "two");
    window.list_threads(home, &["a", "two"]);
    let delete = |side: &str| {
        let command = Box::new(delete_thread(id(side)));
        Input::Send(command, Origin::Conversation)
    };
    // The question was about the one before.
    window.take(delete("one"));
    assert_eq!(window.shown_tabs(), [side("two")]);
    window.list_threads(home, &["a"]);
    assert_eq!(
        window.shown_tabs(),
        [side("two")],
        "its tab says that it is gone"
    );
    window.take(delete("two"));
    assert!(window.shown_tabs().is_empty());
}

#[test]
fn a_side_chat_whose_thread_a_whole_list_lacks_does_not_open() {
    let (mut window, home) = window();
    window.fork("a", "side");
    assert_eq!(ends(&window.list_threads(home, &["b"])), []);
    let out = window.list_threads(home, &["b", "side"]);
    assert_eq!(ends(&out), end("side", SideChatEnd::ParentGone));
    assert_eq!(thrown_away(&out), ["side"]);
    assert_eq!(window.state.starting_side_chat(), None);
    assert_eq!(window.state.side_chat_of(&id("a")), None);

    // Listed before its thread goes, it was open.
    window.fork("b", "next");
    let out = window.list_threads(home, &["b", "next"]);
    assert_eq!(ends(&out), end("next", SideChatEnd::Listed));
    let out = window.list_threads(home, &["next"]);
    assert_eq!((ends(&out), thrown_away(&out)), (vec![], vec![]));

    // A list that is not whole may still name the thread.
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.fork("a", "side");
    let out = window.list_threads(home, &["side"]);
    assert_eq!(ends(&out), end("side", SideChatEnd::Listed));
}
