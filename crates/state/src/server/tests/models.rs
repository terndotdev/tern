//! What the providers of the server on screen offer a thread.

use tern_protocol::ids::ThreadId;

use super::*;

/// A config whose provider `codex` offers `models`, and says whether it can rewind.
fn offers(models: &[&str], rewinds: Option<bool>) -> Value {
    let models = models
        .iter()
        .map(|slug| json!({ "slug": slug, "name": slug }));
    json!({ "providers": [{
        "instanceId": "codex", "driver": "codex", "enabled": true, "installed": true,
        "status": "ready", "models": models.collect::<Vec<_>>(),
        "supportsConversationRollback": rewinds
    }] })
}

/// A window on a server that offers the model `one`.
fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    window.shell(server, rows("idle"));
    window.config(server, offers(&["one"], None));
    (window, server)
}

impl Window {
    fn rewinds(&self) -> bool {
        self.state.shown().conversation.can_rewind
    }

    fn models(&self) -> Vec<&str> {
        let models = self.state.models().iter();
        models.map(|choice| choice.slug.as_str()).collect()
    }
}

#[test]
fn the_models_are_those_of_the_server_on_screen_as_it_said_last() {
    let (mut window, server) = window();
    assert_eq!(window.models(), ["one"]);
    let away = window.follow(AWAY, "away");
    window.config(away, offers(&["elsewhere"], None));
    assert_eq!(window.models(), ["one"]);
    window.take(Input::ServerShown(key(AWAY)));
    assert_eq!(window.models(), ["elsewhere"]);
    // What changes meanwhile shows as the window comes back.
    window.config(server, offers(&["one", "two"], None));
    assert_eq!(window.models(), ["elsewhere"]);
    window.take(Input::ServerShown(key(HOME)));
    assert_eq!(window.models(), ["one", "two"]);

    // The connection may be down, and its providers can change without a new config.
    window.link(server, Link::Connecting);
    assert_eq!(window.models(), ["one", "two"]);
    let config: ServerConfig = serde_json::from_value(offers(&["three"], None)).unwrap();
    let providers = config.providers;
    let time = window.time();
    window.take(Input::Providers {
        server,
        providers,
        time,
    });
    assert_eq!(window.models(), ["three"]);

    // One that has not said anything has none, nor has a window without a server.
    window.follow(HOME, "again");
    assert!(window.models().is_empty());
    window.take(Input::ServerDropped(key(HOME)));
    window.take(Input::ServerDropped(key(AWAY)));
    assert!(window.models().is_empty());
}

#[test]
fn a_conversation_rewinds_unless_the_provider_it_runs_on_cannot() {
    let (mut window, server) = window();
    assert!(window.rewinds(), "no thread is on screen");
    window.take(Input::Select(Some(ThreadId("a".into()))));
    for (rewinds, expected) in [(Some(false), false), (Some(true), true), (None, true)] {
        window.config(server, offers(&["one"], rewinds));
        assert_eq!(window.rewinds(), expected, "{rewinds:?}");
    }
    window.config(server, offers(&["one"], Some(false)));
    // The user has the thread go on at another provider.
    let mut moved = rows("idle");
    moved["snapshot"]["threads"][0]["modelSelection"]["instanceId"] = json!("claude");
    window.shell(server, moved);
    assert!(window.rewinds());
}
