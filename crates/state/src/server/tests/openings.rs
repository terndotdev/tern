//! What opens by itself on the server on screen, what is left, and in which order.

use tern_protocol::command::Command;
use tern_protocol::ids::{MessageId, ProjectId, ThreadId};
use tern_sidebar::no_project::Refusal;

use super::super::super::Made;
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

/// What the window is to do, in words.
fn opens(out: Out) -> Vec<String> {
    let effects = out.effects.into_iter().map(|effect| match effect {
        Effect::Open(thread) => format!("open {}", thread.0),
        Effect::OpenDraft { project, carries } => format!("draft {} {carries}", project.0),
        Effect::LeaveGone => "leave".into(),
        Effect::NoProjectRefused(Refusal::TooOld) => "too old".into(),
        Effect::NoProjectRefused(Refusal::Failed(reason)) => reason,
        other @ (Effect::Moved
        | Effect::PanelCame(_)
        | Effect::PanelTaken { .. }
        | Effect::TreesMoved
        | Effect::BesideMoved
        | Effect::SideChatEnded { .. }
        | Effect::AskForSdk { .. }
        | Effect::LookFor(..)
        | Effect::TitleKept
        | Effect::TitleFailed(_)
        | Effect::VisitDue
        | Effect::OpenAfter(_)
        | Effect::DrawerClosed
        | Effect::Accounts(_)
        | Effect::HeldBack(_)
        | Effect::Refocus(_)
        | Effect::Git(_)
        | Effect::Save(_)
        | Effect::Compose(_)
        | Effect::ComposeOver(..)
        | Effect::DraftBack(_)
        | Effect::EditOvertaken(_)
        | Effect::AnswerOn(_)
        | Effect::AnswerCarried(..)
        | Effect::AnswerRefused(_)) => panic!("{other:?}"),
    });
    effects.collect()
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
        | Request::CloseTerminal { .. }
        | Request::LoadAttachment { .. }
        | Request::Git { .. } => panic!("only commands go"),
    });
    commands.collect()
}

impl Window {
    fn list(&mut self, server: ServerId, rows: Value) -> Vec<String> {
        let item = serde_json::from_value(rows).unwrap();
        let time = Timestamp::UNIX_EPOCH;
        opens(self.take(Input::Shell { server, item, time }))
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
                | Request::CloseTerminal { .. }
                | Request::LoadAttachment { .. }
                | Request::Git { .. } => None,
            });
        let ticket = requests.next().unwrap();
        assert!(self.state.awaits_no_project());
        ticket
    }

    fn made(&mut self, ticket: tern_core::Ticket<Made>, made: Made) -> Vec<String> {
        opens(self.take(Input::NoProjectMade(ticket.answer(Ok(made)))))
    }
}

#[test]
fn a_thread_that_was_started_opens_once_it_is_listed() {
    let (mut window, server) = window();
    let launched = |thread: &str| Input::Launched {
        server,
        thread: id(thread),
    };
    assert!(opens(window.take(launched("c"))).is_empty());
    // Also when the user went elsewhere meanwhile.
    window.take(Input::Select(Some(id("b"))));
    assert!(window.list(server, listing(&["a", "b"], false)).is_empty());
    let rows = listing(&["a", "b", "c"], false);
    assert_eq!(window.list(server, rows.clone()), ["open c"]);
    assert!(window.list(server, rows).is_empty());

    // One that is listed by then opens at once, the one on screen too: a page may
    // cover it.
    for thread in ["a", "b"] {
        let started = opens(window.take(Input::Starting(id(thread))));
        assert_eq!(started, [format!("open {thread}")]);
    }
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
        // The list comes first, then the answer, and the other way round.
        let ticket = window.ask_no_project(carries);
        assert!(window.list(server, listing(&["a", "b"], true)).is_empty());
        let made = window.made(ticket, Ok(project("project")));
        assert_eq!(made, [format!("draft project {carries}")]);
        assert!(!window.state.awaits_no_project());

        window.list(server, listing(&["a", "b"], false));
        let ticket = window.ask_no_project(carries);
        assert!(window.made(ticket, Ok(project("project"))).is_empty());
        let listed = window.list(server, listing(&["a", "b"], true));
        assert_eq!(listed, [format!("draft project {carries}")]);

        // One that is listed needs no question.
        let out = window.take(Input::StartWithoutProject { carries });
        assert!(out.requests.is_empty());
        assert_eq!(opens(out), [format!("draft project {carries}")]);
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
    assert_eq!(listed, ["draft project false"]);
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
    assert_eq!(window.list(server, rows), ["draft project true"]);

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
