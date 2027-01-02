//! What opens by itself on the server on screen, what is left, and in which order.

use tern_protocol::command::Command;
use tern_protocol::ids::{MessageId, ProjectId, ThreadId};
use tern_sidebar::no_project::Refusal;

use super::super::super::{Made, Pane};
use super::drafts::text;
use super::*;

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn project(id: &str) -> ProjectId {
    ProjectId(id.into())
}

/// Rows with a thread for each of `threads` in a project of their own, and with the
/// server's No project when it `has_none`.
fn listing(threads: &[&str], has_none: bool) -> Value {
    let mut listing = rows("idle");
    let snapshot = &mut listing["snapshot"];
    let row = snapshot["threads"][0].clone();
    let mut mine = snapshot["projects"][0].clone();
    mine["id"] = json!("mine");
    mine["workspaceRoot"] = json!("/mine");
    let none = snapshot["projects"][0].take();
    let projects = [Some(mine), has_none.then_some(none)];
    snapshot["projects"] = projects.into_iter().flatten().collect();
    let threads = threads.iter().map(|thread| {
        let mut row = row.clone();
        row["id"] = json!(thread);
        row["projectId"] = json!("mine");
        row
    });
    snapshot["threads"] = threads.collect();
    listing
}

/// A window on the thread `a`, of a server that lists `a` and `b` and has no No
/// project yet.
fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    window.config(server, config());
    window.shell(server, listing(&["a", "b"], false));
    window.take(Input::Select(Some(id("a"))));
    (window, server)
}

/// Where the window went by `out` to be as `state` has it, and what it is to say, in words.
fn went(out: Out, state: &State) -> Vec<String> {
    let went = out.effects.into_iter().filter_map(|effect| match effect {
        Effect::Moved => Some(match (state.selected(), state.draft()) {
            (Some(thread), _) => format!("open {}", thread.0),
            (None, Some(project)) => format!("draft {}", project.0),
            (None, None) => "leave".into(),
        }),
        // They go along: the panel, the server, and the alert of a thread that is gone.
        Effect::PanelCame(_) | Effect::ServerCame | Effect::Tell(_) => None,
        Effect::NoProjectRefused(Refusal::TooOld) => Some("too old".into()),
        Effect::NoProjectRefused(Refusal::Failed(reason)) => Some(reason),
        other @ (Effect::PanelTaken { .. }
        | Effect::TreesMoved
        | Effect::BesideMoved
        | Effect::SideChatEnded { .. }
        | Effect::AskForSdk { .. }
        | Effect::LookFor(..)
        | Effect::TitleKept
        | Effect::ServerGone
        | Effect::DeviceListShown
        | Effect::TitleFailed(_)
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
        | Effect::AnswerRefused(_)) => panic!("{other:?}"),
    });
    went.collect()
}

/// The threads that `out` has the server settle.
fn settles(out: &Out) -> Vec<&ThreadId> {
    let commands = out.requests.iter().map(|request| match request {
        Request::Dispatch { command, .. } => {
            let Command::ThreadSettle { thread_id, .. } = &**command else {
                panic!("{command:?}");
            };
            thread_id
        }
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
    commands.collect()
}

impl Window {
    fn goes_by(&mut self, input: Input) -> Vec<String> {
        let out = self.take(input);
        went(out, &self.state)
    }

    fn list(&mut self, server: ServerId, rows: Value) -> Vec<String> {
        let item = serde_json::from_value(rows).unwrap();
        let time = Timestamp::UNIX_EPOCH;
        self.goes_by(Input::Shell { server, item, time })
    }

    /// Asks for a new thread without a project, and gives where the answer goes.
    fn ask_no_project(&mut self, carries: bool) -> tern_core::Ticket<Made> {
        let out = self.take(Input::StartWithoutProject { carries });
        assert!(out.effects.is_empty());
        let mut requests = out
            .requests
            .into_iter()
            .filter_map(|request| match request {
                Request::MakeNoProject { ticket, .. } => Some(ticket),
                Request::Dispatch { .. }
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
                | Request::Git { .. } => None,
            });
        let ticket = requests.next().unwrap();
        assert!(self.state.awaits_no_project());
        ticket
    }

    fn made(&mut self, ticket: tern_core::Ticket<Made>, made: Made) -> Vec<String> {
        self.goes_by(Input::NoProjectMade(ticket.answer(Ok(made))))
    }
}

#[test]
fn a_thread_that_was_started_opens_once_it_is_listed() {
    let (mut window, server) = window();
    let launched = |thread: &str| Input::Launched {
        server,
        thread: id(thread),
    };
    assert!(window.goes_by(launched("c")).is_empty());
    // Also when the user went elsewhere meanwhile.
    window.take(Input::Select(Some(id("b"))));
    assert!(window.list(server, listing(&["a", "b"], false)).is_empty());
    let rows = listing(&["a", "b", "c"], false);
    assert_eq!(window.list(server, rows.clone()), ["open c"]);
    assert!(window.list(server, rows).is_empty());

    // One that is listed by then opens at once, the one on screen too: a page may
    // cover it.
    assert_eq!(window.goes_by(Input::Starting(id("b"))), ["open b"]);
    window.take(another_page());
    assert!(window.goes_by(Input::Starting(id("b"))).is_empty());
    assert!(!window.state.covers_thread());
}

#[test]
fn a_thread_that_was_started_is_forgotten_as_the_server_is_left() {
    let (mut window, server) = window();
    window.take(Input::Starting(id("c")));
    drop(window.ask_no_project(false));
    window.take(Input::ServerLeft);
    assert!(!window.state.awaits_no_project());
    let rows = listing(&["a", "b", "c"], true);
    assert!(window.list(server, rows).is_empty());
}

#[test]
fn a_new_thread_without_a_project_waits_for_the_answer_and_the_list() {
    for carries in [false, true] {
        let (mut window, server) = window();
        window.take(new_thread("mine"));
        let from = window.state.talk(Pane::Main).place;
        // The list comes first, then the answer, and the other way round.
        let ticket = window.ask_no_project(carries);
        assert!(window.list(server, listing(&["a", "b"], true)).is_empty());
        let made = window.made(ticket, Ok(project("project")));
        assert_eq!(made, ["draft project"]);
        // What was typed for the one whose place it took goes along or not.
        let typed = window.turned(Pane::Main, from, text("Typed"));
        assert_eq!(typed, text(if carries { "Typed" } else { "" }));
        assert!(!window.state.awaits_no_project());

        window.list(server, listing(&["a", "b"], false));
        let ticket = window.ask_no_project(carries);
        assert!(window.made(ticket, Ok(project("project"))).is_empty());
        let listed = window.list(server, listing(&["a", "b"], true));
        assert_eq!(listed, ["draft project"]);

        // One that is listed needs no question.
        let went = window.goes_by(Input::StartWithoutProject { carries });
        assert_eq!(went, ["draft project"]);
        assert!(!window.state.awaits_no_project());
    }
}

#[test]
fn no_new_thread_opens_over_what_the_user_went_to() {
    let goes: [fn() -> Input; 3] = [
        || Input::Select(Some(id("b"))),
        || Input::Select(None),
        || new_thread("mine"),
    ];
    for goes in goes {
        let (mut window, server) = window();
        let ticket = window.ask_no_project(false);
        window.take(goes());
        assert!(window.made(ticket, Ok(project("project"))).is_empty());
        assert!(window.list(server, listing(&["a", "b"], true)).is_empty());
        assert!(!window.state.awaits_no_project());
    }
    // Back where they asked, it is what they still want.
    let (mut window, server) = window();
    let ticket = window.ask_no_project(false);
    window.take(Input::Select(None));
    window.take(Input::Select(Some(id("a"))));
    window.made(ticket, Ok(project("project")));
    let listed = window.list(server, listing(&["a", "b"], true));
    assert_eq!(listed, ["draft project"]);
}

#[test]
fn a_thread_that_was_started_opens_before_a_new_thread_that_waits() {
    let (mut window, server) = window();
    let ticket = window.ask_no_project(false);
    window.made(ticket, Ok(project("project")));
    window.take(Input::Starting(id("c")));
    // Both could open by these rows.
    let rows = listing(&["a", "b", "c"], true);
    assert_eq!(window.list(server, rows), ["open c"]);
    assert!(!window.state.awaits_no_project());
}

#[test]
fn a_server_without_a_no_project_says_why_to_who_asked_last() {
    let (mut window, _) = window();
    window.take(Input::Failed("before".into()));
    let earlier = window.ask_no_project(false);
    assert_eq!(window.state.failure(), None);
    let ticket = window.ask_no_project(false);
    assert!(window.made(earlier, Err(Refusal::TooOld)).is_empty());
    assert!(window.state.awaits_no_project());
    assert_eq!(window.made(ticket, Err(Refusal::TooOld)), ["too old"]);
    assert!(!window.state.awaits_no_project());
}

#[test]
fn a_gone_thread_is_left_and_one_that_opens_goes_before_that() {
    let (mut window, server) = window();
    assert_eq!(window.list(server, listing(&["b"], false)), ["leave"]);
    // What opens takes its place.
    window.take(Input::Starting(id("c")));
    let rows = listing(&["b", "c"], false);
    assert_eq!(window.list(server, rows), ["open c"]);
    let ticket = window.ask_no_project(true);
    window.made(ticket, Ok(project("project")));
    let rows = listing(&["b"], true);
    assert_eq!(window.list(server, rows), ["draft project"]);

    // One that the lists leave out is there all the same, and so is a new thread.
    window.take(Input::SelectUnlisted {
        thread: id("child"),
        title: "Child".into(),
        parent: None,
    });
    assert!(window.list(server, listing(&["b"], false)).is_empty());
    window.take(new_thread("mine"));
    assert!(window.list(server, listing(&[], false)).is_empty());
}

#[test]
fn the_rows_of_a_server_off_screen_open_and_leave_nothing() {
    let (mut window, _) = window();
    let away = window.follow(AWAY, "token");
    window.link(away, Link::Connected);
    window.take(Input::Starting(id("c")));
    assert!(window.list(away, listing(&["c"], false)).is_empty());
}

#[test]
fn a_moved_thread_is_settled_as_the_one_that_carries_its_work_on_starts() {
    let first = || MessageId("first".into());
    let moving = || Input::Moving {
        from: id("b"),
        first: first(),
    };
    let (mut window, server) = window();
    let launched = |thread: &str| Input::Launched {
        server,
        thread: id(thread),
    };
    window.take(moving());
    // Another message that did not go changes nothing.
    window.take(Input::MessageRefused(MessageId("other".into())));
    let started = window.take(launched("c"));
    assert_eq!(settles(&started), [&id("b")]);
    assert!(settles(&window.take(launched("d"))).is_empty());

    for ends in [Input::MessageRefused(first()), Input::ServerLeft] {
        window.take(moving());
        window.take(ends);
        assert!(settles(&window.take(launched("c"))).is_empty());
    }
}
