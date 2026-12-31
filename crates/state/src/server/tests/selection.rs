//! Where the window is on the server on screen, and what goes with that.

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
    let found = || Input::SelectFound {
        thread: id("a"),
        query: Some("words".into()),
    };
    let visited = visit(&window.take(found()));
    assert_eq!(visited, Some((true, Some("words".into()))));
    // It is open already.
    assert_eq!(visit(&window.take(found())), None);
    assert_eq!(visit(&window.take(Input::UpdateEnded)), None);
    // Opened again, it is another visit.
    window.take(Input::Select(None));
    let visited = visit(&window.take(Input::Select(Some(id("a")))));
    assert_eq!(visited, Some((true, None)));
}

/// A window whose user saw the thread `a`, and that waits to tell of its next
/// change, in 6 seconds.
fn waiting() -> (Window, ServerId) {
    let (mut window, server) = window();
    visit(&window.take(Input::Select(Some(id("a"))))).unwrap();
    window.now += 4 * SECOND;
    let out = window.shell_out(server, changed("running", "2026-12-01T12:00:01Z"));
    assert_eq!(visit(&out), None);
    (window, server)
}

impl Window {
    /// Goes on by `seconds` as a window does that sleeps until the state wants to
    /// look again, and gives after how many of them the server heard of a visit.
    fn visits_after(&mut self, seconds: u32) -> Vec<u32> {
        let mut heard = Vec::new();
        for second in 1..=seconds {
            self.now += SECOND;
            if self.state.wakes().earliest() > self.now {
                continue;
            }
            let out = self.take(Input::Woke(Timestamp::UNIX_EPOCH));
            assert!(out.effects.is_empty());
            if let Some(visit) = visit(&out) {
                assert_eq!(visit, (false, None));
                heard.push(second);
            }
        }
        heard
    }
}

#[test]
fn a_visit_that_was_held_back_goes_once() {
    let (mut window, _) = waiting();
    assert!(window.visits_after(5).is_empty());
    assert_eq!(window.visits_after(1), [1]);
    assert!(window.visits_after(20).is_empty());
}

#[test]
fn a_visit_that_was_held_back_ends_as_it_is_sent_or_the_thread_left_or_covered() {
    let (mut window, server) = waiting();
    // The end of the run is seen at once.
    let mut ended = changed("completed", "2026-12-01T12:00:02Z");
    ended["snapshot"]["threads"][0]["latestRunCompletedAt"] = json!("2026-12-01T12:00:02Z");
    let out = window.shell_out(server, ended);
    assert_eq!(visit(&out), Some((false, None)));
    assert!(window.visits_after(20).is_empty());

    for left in [
        Input::Select(None),
        Input::ServerLeft,
        another_page(),
        Input::Activated(false),
    ] {
        let (mut window, _) = waiting();
        window.take(left);
        assert!(window.visits_after(20).is_empty());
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
