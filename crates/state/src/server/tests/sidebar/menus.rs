//! What a menu or a dialog asks for that stayed open as the window went to another server.

use tern_protocol::ids::ProjectId;
use tern_protocol::project::ProjectMutation;
use tern_sidebar::command;

use super::*;

/// Who was asked for something, and what was said instead where nobody was.
fn asked(out: Out) -> (Vec<ServerId>, bool) {
    let servers = out.requests.into_iter().map(|request| {
        let (Request::Dispatch { server, .. } | Request::ChangeProject { server, .. }) = request
        else {
            panic!("only what the user asked for follows");
        };
        server
    });
    let gone = matches!(out.effects[..], [Effect::ServerGone]);
    assert!(gone || out.effects.is_empty());
    (servers.collect(), gone)
}

#[test]
fn what_was_asked_of_a_server_goes_there_wherever_the_window_is() {
    let (mut window, home) = window();
    let away = window.follow(AWAY, "token");
    window.link(away, Link::Connected);
    window.shell(away, listed(&[("a", json!({}))]));
    let asks = |window: &mut Window, origin: &str| {
        let settle = Input::SendTo {
            server: key(origin),
            command: Box::new(command::settle_thread(id("a"))),
        };
        let remove = Input::ChangeProject {
            server: key(origin),
            change: Box::new(tern_connections::project::remove(ProjectId(
                "project".into(),
            ))),
        };
        assert!(matches!(
            &remove,
            Input::ChangeProject { change, .. }
                if matches!(**change, ProjectMutation::Delete { .. })
        ));
        [settle, remove].map(|input| asked(window.take(input)))
    };
    assert_eq!(
        asks(&mut window, AWAY),
        [(vec![away], false), (vec![away], false)]
    );
    // Nothing of it is undone here, where another server is on screen.
    assert_eq!(window.state.undo_notice(), None);
    assert_eq!(
        asks(&mut window, HOME),
        [(vec![home], false), (vec![home], false)]
    );
    assert!(window.state.undo_notice().is_some());

    window.take(Input::ServerDropped(key(AWAY)));
    assert_eq!(asks(&mut window, AWAY), [(vec![], true), (vec![], true)]);
}
