//! What the user does to threads, what of it can be undone, and what its answer
//! leads to.

use tern_core::command::rename_thread;
use tern_protocol::command::Command;
use tern_protocol::ids::{CommandId, ThreadId};
use tern_scheduled::testing::workflow_runs;
use tern_sidebar::awaited::Origin;
use tern_sidebar::command::{archive_thread, pin_thread, settle_thread};
use tern_sidebar::undo::{Action, NOTICE_FOR};

use super::super::super::{Ask, Notice};
use super::*;

const SECOND: Duration = Duration::from_secs(1);

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// The rows of [`rows`] with a thread for each of `threads`.
fn listing(threads: &[&str]) -> Value {
    let mut listing = rows("idle");
    let row = listing["snapshot"]["threads"][0].clone();
    let threads = threads.iter().map(|thread| {
        let mut row = row.clone();
        row["id"] = json!(thread);
        row
    });
    listing["snapshot"]["threads"] = threads.collect();
    listing
}

/// A window on the thread `a`, of a server that lists `a` and `b`.
fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    window.shell(server, listing(&["a", "b"]));
    window.take(Input::Select(Some(id("a"))));
    (window, server)
}

/// The commands that `out` has a server do.
fn sent(out: Out) -> Vec<Command> {
    let requests = out.requests.into_iter().map(|request| match request {
        Request::Dispatch { command, .. } => *command,
        Request::MakeNoProject { .. }
        | Request::ChangeProject { .. }
        | Request::CheckProvider { .. }
        | Request::CheckProviders { .. }
        | Request::FollowSetup { .. }
        | Request::FollowConversation { .. }
        | Request::FollowBeside { .. }
        | Request::Limits { .. }
        | Request::Accounts(_)
        | Request::ClaudeSetup { .. }
        | Request::Watch { .. }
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
        | Request::Workflows { .. }
        | Request::CloseTerminal { .. }
        | Request::SearchMessages { .. }
        | Request::LoadAttachment { .. }
        | Request::Git { .. } => panic!("only commands go"),
    });
    requests.collect()
}

/// What the window is to do, in words.
fn effects(out: Out) -> Vec<String> {
    let effects = out.effects.into_iter().map(|effect| match effect {
        Effect::TitleKept => "title kept".into(),
        Effect::ServerGone => "server gone".into(),
        Effect::DeviceListShown => "device list shown".into(),
        Effect::TitleFailed(reason) => reason.unwrap_or_else(|| "title failed".into()),
        Effect::Tell(_)
        | Effect::NoProjectRefused(_)
        | Effect::Moved
        | Effect::ServerCame
        | Effect::PanelCame(_)
        | Effect::PanelTaken { .. }
        | Effect::TreesMoved
        | Effect::BesideMoved
        | Effect::SideChatEnded { .. }
        | Effect::AskForSdk { .. }
        | Effect::LookFor(..)
        | Effect::DrawerClosed
        | Effect::Accounts(_)
        | Effect::HeldBack(_)
        | Effect::WorkflowActFailed { .. }
        | Effect::FormAnswered { .. }
        | Effect::Refocus(_)
        | Effect::Git(_)
        | Effect::Save(_)
        | Effect::Leave(_)
        | Effect::Compose(_)
        | Effect::DraftBack(_)
        | Effect::EditOvertaken(_)
        | Effect::AnswerOn(_)
        | Effect::AnswerCarried(..)
        | Effect::AnswerRefused(_) => panic!("nothing else goes on"),
    });
    effects.collect()
}

impl Window {
    /// Does `command` in the sidebar, and gives the ones that go.
    fn act(&mut self, command: Command) -> Vec<Command> {
        sent(self.take(Input::Send(Box::new(command), Origin::Sidebar)))
    }

    fn settle(&mut self, threads: &[&str]) -> Vec<CommandId> {
        let threads = threads.iter().map(|thread| id(thread)).collect();
        let origin = Origin::Sidebar;
        let settles = sent(self.take(Input::Settle { threads, origin }));
        settles.iter().map(|settle| settle.id().clone()).collect()
    }

    fn answer(&mut self, command: &CommandId, taken: bool) -> Out {
        self.take(command_answered(
            self.state.servers().active().unwrap().id(),
            command.clone(),
            taken.then_some(2),
        ))
    }

    /// Asks for a title for the thread `a`, and gives the command that goes.
    fn ask_title(&mut self) -> Option<CommandId> {
        let out = self.take(Input::RegenerateTitle {
            thread: id("a"),
            origin: Origin::Conversation,
        });
        sent(out).first().map(|command| command.id().clone())
    }
}

#[test]
fn the_same_action_goes_once_until_it_is_answered() {
    let (mut window, _) = window();
    let [pin] = &window.act(pin_thread(id("b"), None))[..] else {
        panic!("it goes once");
    };
    assert!(window.act(pin_thread(id("b"), None)).is_empty());
    window.answer(pin.id(), false);
    assert_eq!(window.act(pin_thread(id("b"), None)).len(), 1);
    // Nothing goes without a server, nor does it wait then.
    window.take(Input::ServerLeft);
    window.take(Input::ServerDropped(key(HOME)));
    assert!(window.act(pin_thread(id("b"), None)).is_empty());
    assert!(window.settle(&["b"]).is_empty());
}

// The user typed the title: it goes to its thread wherever they are by then.
#[test]
fn a_title_that_was_typed_is_kept_after_the_window_left_the_thread() {
    let (mut window, _) = window();
    window.take(Input::Select(Some(id("b"))));
    let rename = rename_thread(id("a"), "a", "Mine").unwrap();
    let went = window.act(rename);
    let [Command::ThreadRename { thread_id, .. }] = &went[..] else {
        panic!("{went:?}");
    };
    assert_eq!(thread_id, &id("a"));
}

#[test]
fn the_next_thread_opens_with_the_answer_that_settled_the_one_on_screen() {
    let (mut window, _) = window();
    window.take(Input::Failed("before".into()));
    let settles = window.settle(&["a", "b"]);
    assert_eq!(window.state.failure(), None);
    let [open, other] = &settles[..] else {
        panic!("both go");
    };
    assert!(effects(window.answer(other, true)).is_empty());
    let out = window.answer(open, true);
    assert_eq!(out.refused, None);
    // Nothing that was not settled along with it is left, so a new one in its project opens.
    let mut went = out.effects.iter();
    assert!(went.any(|effect| matches!(effect, Effect::Moved)));
    assert_eq!(window.state.draft(), Some(&ProjectId("project".into())));
    // The same answer again finds nothing that waits.
    assert!(effects(window.answer(open, true)).is_empty());
}

#[test]
fn a_refusal_says_where_the_user_acted_and_opens_nothing() {
    let (mut window, _) = window();
    let settle = window.settle(&["a", "b"]).swap_remove(0);
    let pin = Input::Send(Box::new(pin_thread(id("a"), None)), Origin::Conversation);
    let pin = sent(window.take(pin)).swap_remove(0).id().clone();
    for (command, origin) in [(settle, Origin::Sidebar), (pin, Origin::Conversation)] {
        let out = window.answer(&command, false);
        assert_eq!(out.refused, Some(origin));
        assert!(effects(out).is_empty());
    }
}

#[test]
fn an_answer_opens_nothing_once_the_user_or_the_window_went_elsewhere() {
    for taken in [true, false] {
        for (elsewhere, waits) in [
            (another_page(), true),
            (Input::Select(Some(id("b"))), true),
            (Input::ServerLeft, false),
        ] {
            let (mut window, _) = window();
            let settle = window.settle(&["a"]).swap_remove(0);
            window.take(elsewhere);
            let out = window.answer(&settle, taken);
            // It still shows where the user settled it.
            let origin = (waits && !taken).then_some(Origin::Sidebar);
            assert_eq!(out.refused, origin);
            assert!(effects(out).is_empty());
        }
    }
}

#[test]
fn actions_can_be_undone_for_a_while_after_the_latest_of_them() {
    let (mut window, _) = window();
    window.settle(&["a"]);
    window.now += NOTICE_FOR - SECOND;
    window.settle(&["b"]);
    assert_eq!(window.state.undo_notice(), Some((Action::Settled, 2)));
    let ends = window.now + NOTICE_FOR;
    assert_eq!(window.state.wakes().earliest(), ends);
    window.now = ends - SECOND;
    window.take(Input::Woke(Timestamp::UNIX_EPOCH));
    assert_eq!(window.state.undo_notice(), Some((Action::Settled, 2)));
    window.now = ends;
    window.take(Input::Woke(Timestamp::UNIX_EPOCH));
    assert_eq!(window.state.undo_notice(), None);
    assert!(window.state.wakes().earliest() > window.now);
}

// The window draws nothing for some inputs. One that ended the time by itself left
// the footer naming actions that a click no longer undid, for up to half a minute.
#[test]
fn only_a_wake_ends_the_time_to_undo() {
    let (mut window, server) = window();
    window.settle(&["a"]);
    let ends = window.now + NOTICE_FOR;
    window.now = ends + SECOND / 2;
    let runs = Box::new(workflow_runs(window.time()));
    let quiet = [
        Input::UpdateEnded(window.time()),
        Input::Workflows(WorkflowsChange::Came {
            server,
            event: WorkflowEvent::Runs(runs),
        }),
    ];
    for input in quiet {
        window.take(input);
        assert_eq!(window.state.undo_notice(), Some((Action::Settled, 1)));
        assert_eq!(window.state.wakes().earliest(), ends);
    }
    window.take(Input::Woke(Timestamp::UNIX_EPOCH));
    assert_eq!(window.state.undo_notice(), None);
    assert!(window.state.wakes().earliest() > window.now);
}

#[test]
fn a_refused_action_gives_back_only_what_is_left_of_the_one_it_ended() {
    for (waited, back) in [(SECOND, true), (NOTICE_FOR, false)] {
        let (mut window, _) = window();
        window.settle(&["b"]);
        // It has the notice alone, for a time of its own.
        window.now += NOTICE_FOR - SECOND * 2;
        let archive = window.act(archive_thread(id("b"))).swap_remove(0);
        assert_eq!(window.state.undo_notice(), Some((Action::Archived, 1)));
        window.now += waited;
        window.answer(archive.id(), false);
        let settled = back.then_some((Action::Settled, 1));
        assert_eq!(window.state.undo_notice(), settled);
        window.now += SECOND;
        window.take(Input::Woke(Timestamp::UNIX_EPOCH));
        assert_eq!(window.state.undo_notice(), None);
    }
}

#[test]
fn undoing_brings_back_the_thread_that_was_on_screen() {
    let (mut window, server) = window();
    window.act(archive_thread(id("a")));
    window.shell(server, listing(&["b"]));
    window.take(Input::Select(None));
    window.take(Input::Failed("before".into()));
    let out = window.take(Input::Undo(Timestamp::UNIX_EPOCH));
    assert_eq!(window.state.failure(), None);
    assert!(out.effects.is_empty());
    let went = sent(out);
    assert!(matches!(&went[..], [Command::ThreadUnarchive { .. }]));
    // It waits for its answer as the action did.
    let origin = window.state.awaited().origin_of(went[0].id());
    assert_eq!(origin, Some(Origin::Sidebar));
    assert_eq!(window.state.undo_notice(), None);
    let listed = serde_json::from_value(listing(&["a", "b"])).unwrap();
    window.take(Input::Shell {
        server,
        item: listed,
        time: Timestamp::UNIX_EPOCH,
    });
    assert_eq!(window.state.selected(), Some(&id("a")));

    // There is nothing left, and no failure is put away for that.
    window.take(Input::Failed("after".into()));
    assert!(sent(window.take(Input::Undo(Timestamp::UNIX_EPOCH))).is_empty());
    assert!(window.state.failure().is_some());
}

#[test]
fn a_title_is_asked_for_once_until_the_rows_say_how_that_went() {
    for (status, said) in [
        ("renamed", vec![]),
        ("unchanged", vec!["title kept"]),
        ("failed", vec!["No model"]),
    ] {
        let (mut window, server) = window();
        let asked = window.ask_title().unwrap();
        assert!(window.state.asks_title(&id("a")));
        assert_eq!(window.ask_title(), None);
        assert!(effects(window.answer(&asked, true)).is_empty());
        let mut ended = listing(&["a", "b"]);
        ended["snapshot"]["snapshotSequence"] = json!(3);
        ended["snapshot"]["threads"][0]["lastTitleRegeneration"] = json!({
            "requestId": asked.0, "status": status, "message": "No model",
            "completedAt": "2026-12-01T12:00:00Z",
        });
        let item = serde_json::from_value(ended).unwrap();
        let time = Timestamp::UNIX_EPOCH;
        let out = window.take(Input::Shell { server, item, time });
        assert_eq!(effects(out), said);
        assert!(!window.state.asks_title(&id("a")));
    }
}

#[test]
fn a_title_can_be_asked_for_again_once_it_was_refused_or_the_server_left() {
    let (mut window, _) = window();
    let asked = window.ask_title().unwrap();
    window.answer(&asked, false);
    assert!(window.ask_title().is_some());
    window.take(Input::ServerLeft);
    assert!(!window.state.asks_title(&id("a")));
}

#[test]
fn settling_again_while_that_waits_goes_with_the_first() {
    let (mut window, _) = window();
    let first = window.settle(&["a"]).swap_remove(0);
    assert!(window.settle(&["a"]).is_empty());
    assert!(window.act(settle_thread(id("a"))).is_empty());
    window.answer(&first, true);
    assert_eq!(window.state.selected(), Some(&id("b")));
}

#[test]
fn what_is_asked_of_the_thread_on_screen_goes_by_how_it_is() {
    let (mut window, server) = window();
    let mut row = listing(&["a", "b"]);
    for (pinned, settled) in [(false, false), (true, true)] {
        let thread = &mut row["snapshot"]["threads"][0];
        thread["pinnedAt"] = json!(pinned.then_some("2026-12-01T12:00:00Z"));
        thread["settledOverride"] = json!(settled.then_some("settled"));
        window.shell(server, row.clone());
        let [pin, settle, title] =
            [Ask::TogglePin, Ask::ToggleSettle, Ask::RegenerateTitle].map(|ask| {
                let place = window.state.place();
                sent(window.take(Input::At(place, ask))).pop()
            });
        let pin = pin.unwrap();
        assert_eq!(matches!(pin, Command::ThreadUnpin { .. }), pinned);
        assert_eq!(matches!(pin, Command::ThreadPin { .. }), !pinned);
        let settle = settle.unwrap();
        assert_eq!(matches!(settle, Command::ThreadUnsettle { .. }), settled);
        assert_eq!(matches!(settle, Command::ThreadSettle { .. }), !settled);
        // The first one is still on its way as it is asked for again.
        assert_eq!(title.is_some(), !pinned);
        let origin = window.state.awaited().origin_of(settle.id());
        assert_eq!(origin, Some(Origin::Conversation));
        window.answer(pin.id(), true);
        window.answer(settle.id(), false);
    }
}

#[test]
fn what_was_asked_of_a_place_the_window_has_left_is_dropped() {
    let leaves: [fn(&mut Window); 4] = [
        |window| drop(window.take(Input::Select(Some(id("b"))))),
        // Back on the thread, it is another stay.
        |window| {
            window.take(Input::Select(None));
            window.take(Input::Select(Some(id("a"))));
        },
        |window| drop(window.take(new_thread("project"))),
        |window| {
            window.take(Input::ServerLeft);
            window.take(Input::Select(Some(id("a"))));
        },
    ];
    for leave in leaves {
        let (mut window, _) = window();
        let drawn = window.state.place();
        // Selecting the same thread, or a change of its rows, goes nowhere.
        window.take(Input::Select(Some(id("a"))));
        assert!(window.state.place() == drawn);
        leave(&mut window);
        for ask in [Ask::ToggleSettle, Ask::TogglePin, Ask::RegenerateTitle] {
            assert!(sent(window.take(Input::At(drawn, ask))).is_empty());
        }
    }
}

#[test]
fn a_notice_goes_as_another_title_is_asked_for_but_not_with_the_server() {
    let (mut window, _) = window();
    let notice = Notice {
        says: "Switched to a@example.invalid".into(),
        email: Some("a@example.invalid".into()),
    };
    window.take(Input::Notice(Some(notice.clone())));
    assert!(window.ask_title().is_some());
    assert_eq!(window.state.notice(), None);
    window.take(Input::Notice(Some(notice.clone())));
    // The title is on its way already.
    assert!(window.ask_title().is_none());
    window.take(Input::ServerLeft);
    window.take(Input::ServerDropped(key(HOME)));
    assert_eq!(window.state.notice(), Some(&notice));
    window.take(Input::Notice(None));
    assert_eq!(window.state.notice(), None);
}
