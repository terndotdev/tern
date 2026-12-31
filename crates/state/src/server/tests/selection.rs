//! Where the window is on the server on screen, and what goes with that.

use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_thread_panel::agents::Fold;

use super::super::super::Ask;
use super::*;

const SECOND: Duration = Duration::from_secs(1);

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// The rows of [`rows`], whose thread the server says was last changed at
/// `updated` and seen before that.
fn changed(status: &str, updated: &str) -> Value {
    let mut rows = rows(status);
    let thread = &mut rows["snapshot"]["threads"][0];
    thread["updatedAt"] = json!(updated);
    thread["lastVisitedAt"] = json!("2026-12-01T11:00:00Z");
    rows
}

/// A window on a server that lists the thread `a`.
fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    window.shell(server, changed("running", "2026-12-01T12:00:00Z"));
    (window, server)
}

impl Window {
    /// Whether the window went elsewhere by `input`. The panel there comes before the rest
    /// follows.
    fn moves(&mut self, input: Input) -> bool {
        match self.take(input).effects[..] {
            [] => false,
            [Effect::PanelCame(_), Effect::Moved] => true,
            ref others => panic!("{others:?}"),
        }
    }

    /// What the server hears as the user sees the thread on screen: whether they
    /// opened it just now, and by which query.
    fn sees(&mut self, query: Option<&str>) -> Option<(bool, Option<String>)> {
        let query = query.map(str::to_owned);
        let mut requests = self.take(Input::Seen { query }).requests;
        match requests.pop()? {
            Request::Dispatch { command, .. } => {
                let Command::ThreadVisit {
                    opened,
                    search_query,
                    ..
                } = *command
                else {
                    panic!("only a visit goes");
                };
                Some((opened, search_query))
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
            | Request::Git { .. } => panic!("a visit is a command"),
        }
    }
}

#[test]
fn only_what_is_not_on_screen_yet_moves_the_window() {
    let (mut window, _) = window();
    assert!(!window.moves(Input::Select(None)));
    assert!(window.moves(Input::Select(Some(id("a")))));
    assert!(!window.moves(Input::Select(Some(id("a")))));
    assert!(window.moves(Input::Select(None)));
    assert_eq!(window.state.selected(), None);

    // A new thread is left for the thread, and for nothing.
    for to in [Some(id("a")), None] {
        window.take(new_thread("project"));
        assert_eq!(window.state.draft().unwrap().0, "project");
        assert_eq!(window.state.selected(), None);
        assert!(window.moves(Input::Select(to.clone())));
        assert_eq!(window.state.selected(), to.as_ref());
        assert_eq!(window.state.draft(), None);
    }
}

#[test]
fn a_thread_that_the_server_does_not_list_can_be_on_screen() {
    let (mut window, server) = window();
    let open = |title: &str| Input::SelectUnlisted {
        thread: id("child"),
        title: title.into(),
        parent: None,
    };
    assert!(window.moves(open("One")));
    assert!(window.state.selected_thread().is_none());
    // Its title may be another one by the time it is opened again.
    assert!(!window.moves(open("Two")));
    assert_eq!(window.state.unlisted_title(), Some("Two"));
    window.shell(server, rows("running"));
    assert_eq!(window.state.selected(), Some(&id("child")));

    window.take(Input::Select(Some(id("a"))));
    assert_eq!(window.state.unlisted_title(), None);
    assert_eq!(window.state.selected_thread().unwrap().id, id("a"));
}

#[test]
fn nothing_of_a_server_is_on_screen_once_it_is_left() {
    for input in [Input::Select(Some(id("a"))), new_thread("project")] {
        let (mut window, _) = window();
        window.take(input);
        window.take(Input::ServerLeft);
        assert_eq!(window.state.selected(), None);
        assert_eq!(window.state.draft(), None);
    }
}

#[test]
fn the_server_hears_once_that_the_user_opened_the_thread() {
    let (mut window, _) = window();
    assert_eq!(window.sees(Some("words")), None);
    window.take(Input::Select(Some(id("a"))));
    assert_eq!(
        window.sees(Some("words")),
        Some((true, Some("words".into())))
    );
    assert_eq!(window.sees(Some("words")), None);
    // Opened again, it is another visit.
    window.take(Input::Select(None));
    window.take(Input::Select(Some(id("a"))));
    assert_eq!(window.sees(None), Some((true, None)));
}

/// A window whose user saw the thread `a`, and that waits to tell of its next
/// change, in 6 seconds.
fn waiting() -> (Window, ServerId) {
    let (mut window, server) = window();
    window.take(Input::Select(Some(id("a"))));
    window.sees(None).unwrap();
    window.now += 4 * SECOND;
    window.shell(server, changed("running", "2026-12-01T12:00:01Z"));
    assert_eq!(window.sees(None), None);
    (window, server)
}

impl Window {
    /// Goes on by `seconds` as a window does that sleeps until the state wants to
    /// look again, and gives after how many of them a visit was due.
    fn visits_due(&mut self, seconds: u32) -> Vec<u32> {
        let mut due = Vec::new();
        for second in 1..=seconds {
            self.now += SECOND;
            if self.state.wakes().earliest() > self.now {
                continue;
            }
            for effect in self.take(Input::Woke(Timestamp::UNIX_EPOCH)).effects {
                match effect {
                    Effect::VisitDue => due.push(second),
                    other @ (Effect::Open(_)
                    | Effect::OpenDraft { .. }
                    | Effect::LeaveGone
                    | Effect::NoProjectRefused(_)
                    | Effect::TitleKept
                    | Effect::TitleFailed(_)
                    | Effect::Moved
                    | Effect::PanelCame(_)
                    | Effect::PanelTaken { .. }
                    | Effect::TreesMoved
                    | Effect::BesideMoved
                    | Effect::SideChatEnded { .. }
                    | Effect::AskForSdk { .. }
                    | Effect::LookFor(..)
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
                    | Effect::AnswerRefused(_)) => {
                        panic!("{other:?}")
                    }
                }
            }
        }
        due
    }
}

#[test]
fn a_visit_that_was_held_back_is_due_once() {
    let (mut window, _) = waiting();
    assert!(window.visits_due(5).is_empty());
    assert_eq!(window.visits_due(1), [1]);
    assert_eq!(window.sees(None), Some((false, None)));
    assert!(window.visits_due(20).is_empty());
}

#[test]
fn a_visit_that_was_held_back_ends_as_it_is_sent_or_the_thread_left() {
    let (mut window, server) = waiting();
    // The end of the run is seen at once.
    let mut ended = changed("completed", "2026-12-01T12:00:02Z");
    ended["snapshot"]["threads"][0]["latestRunCompletedAt"] = json!("2026-12-01T12:00:02Z");
    window.shell(server, ended);
    assert_eq!(window.sees(None), Some((false, None)));
    assert!(window.visits_due(20).is_empty());

    for left in [Input::Select(None), Input::ServerLeft] {
        let (mut window, _) = waiting();
        window.take(left);
        assert!(window.visits_due(20).is_empty());
    }
}

#[test]
fn how_much_shows_of_the_subagents_lasts_as_long_as_the_thread_is_on_screen() {
    let (mut window, _) = window();
    let shows = |window: &Window| window.state.agents_fold().map(|fold| fold.is_open(false));
    assert_eq!(shows(&window), None);
    window.take(Input::Select(Some(id("a"))));
    let place = window.state.place();
    let open = || Ask::FoldAgents(Fold::Toggle { working: false });
    window.take(Input::At(place, open()));
    assert_eq!(shows(&window), Some(true));
    // The thread that is on screen anyway stays as it is.
    window.take(Input::Select(Some(id("a"))));
    assert_eq!(shows(&window), Some(true));
    window.take(Input::Select(None));
    window.take(Input::Select(Some(id("a"))));
    assert_eq!(shows(&window), Some(false));
    // What was asked of it as it was on screen before changes nothing.
    window.take(Input::At(place, open()));
    assert_eq!(shows(&window), Some(false));
}
