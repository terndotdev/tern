//! Where the window is on the server on screen, and what goes with that.

use tern_protocol::ids::{ProjectId, ThreadId};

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
    window.shell(server, rows("running"));
    (window, server)
}

impl Window {
    /// Whether the window went elsewhere by `input`.
    fn moves(&mut self, input: Input) -> bool {
        match self.take(input).effects[..] {
            [] => false,
            [Effect::Moved] => true,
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
        window.take(Input::Draft(ProjectId("project".into())));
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
    for input in [
        Input::Select(Some(id("a"))),
        Input::Draft(ProjectId("project".into())),
    ] {
        let (mut window, _) = window();
        window.take(input);
        window.take(Input::ServerLeft);
        assert_eq!(window.state.selected(), None);
        assert_eq!(window.state.draft(), None);
    }
}
