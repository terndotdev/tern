//! What the state asks a server of its providers, and whose answers it takes.

use tern_core::Ticket;
use tern_protocol::usage_limits::RefreshProvidersInput;
use tern_providers::setup::Progress;

use super::*;

impl Window {
    /// Presses the refresh of the card of `codex`, and gives what goes to the
    /// server for it.
    fn press_refresh(&mut self) -> Option<(ServerId, Ticket<()>)> {
        let requests = self.take(Input::CheckProvider {
            instance: "codex".into(),
            input: RefreshProvidersInput::default(),
        });
        let mut asked = requests.requests.into_iter().map(|request| match request {
            Request::CheckProvider { server, ticket, .. } => (server, ticket),
            Request::Dispatch { .. }
            | Request::MakeNoProject { .. }
            | Request::ChangeProject { .. }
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
            | Request::Git { .. } => {
                panic!("a card's refresh asks for its own check alone")
            }
        });
        let first = asked.next();
        assert!(asked.next().is_none());
        first
    }

    fn end(&mut self, server: ServerId, ticket: Ticket<()>, result: Result<(), String>) {
        self.take(Input::ProviderChecked {
            server,
            instance: "codex".into(),
            answer: ticket.answer(result),
        });
    }

    fn is_checking(&self, origin: &str) -> bool {
        self.server(origin).checked().next().is_some()
    }

    /// The instances whose setup `input` has a server send from now on.
    fn follows(&mut self, input: Input) -> Vec<(ServerId, Vec<String>)> {
        let requests = self.take(input).requests.into_iter();
        let followed = requests.map(|request| match request {
            Request::FollowSetup { server, instances } => (server, instances),
            Request::Dispatch { .. }
            | Request::MakeNoProject { .. }
            | Request::ChangeProject { .. }
            | Request::FollowConversation { .. }
            | Request::FollowBeside { .. }
            | Request::Limits { .. }
            | Request::Accounts(_)
            | Request::ClaudeSetup { .. }
            | Request::Watch { .. }
            | Request::CheckProvider { .. }
            | Request::CheckProviders { .. }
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
            | Request::Workflows { .. } => {
                panic!("nobody asked for a check")
            }
        });
        followed.collect()
    }
}

fn why(window: &Window) -> Option<&str> {
    let failure = window.state.failure();
    failure.map(|failure| failure.reason.as_str())
}

#[test]
fn a_card_checks_once_until_the_server_answers_also_while_it_is_out_of_reach() {
    let mut window = Window::new();
    assert!(window.press_refresh().is_none(), "there is no server");
    let home = window.follow(HOME, "token");
    window.link(home, Link::Connected);
    let (asked, ticket) = window.press_refresh().unwrap();
    assert_eq!(asked, home);
    assert!(window.press_refresh().is_none());
    window.link(home, Link::Disconnected("gone".into()));
    assert!(window.is_checking(HOME) && window.press_refresh().is_none());
    window.end(home, ticket, Err("too slow".into()));
    assert!(!window.is_checking(HOME));
    assert_eq!(why(&window), Some("too slow"));
    assert!(window.press_refresh().is_some());
}

#[test]
fn an_answer_to_the_connection_before_does_not_end_the_check_of_the_new_one() {
    let mut window = Window::new();
    let before = window.follow(HOME, "old");
    let (_, old) = window.press_refresh().unwrap();
    let after = window.follow(HOME, "new");
    assert!(!window.is_checking(HOME));
    let (asked, new) = window.press_refresh().unwrap();
    assert_eq!(asked, after);
    window.end(before, old, Err("the old one stopped".into()));
    assert!(window.is_checking(HOME));
    assert_eq!(why(&window), None);
    window.end(after, new, Ok(()));
    assert!(!window.is_checking(HOME));
}

#[test]
fn the_check_a_composer_asked_for_ends_as_the_window_leaves_the_server() {
    let mut window = Window::new();
    let ask = || Input::CheckProviders(None);
    assert!(window.take(ask()).requests.is_empty());
    assert!(!window.state.checks_providers(), "there is no server");
    let home = window.follow(HOME, "token");
    let requests = window.take(ask()).requests;
    let [Request::CheckProviders { server, instance }] = &requests[..] else {
        panic!("it asks for one check");
    };
    assert_eq!((*server, instance), (home, &None));
    assert!(window.state.checks_providers());
    window.take(Input::ProvidersChecked(Err("no".into())));
    assert!(!window.state.checks_providers());
    assert_eq!(why(&window), Some("no"));
    window.take(ask());
    window.take(Input::ServerLeft);
    assert!(!window.state.checks_providers());
}

#[test]
fn a_provider_is_checked_again_as_its_sign_in_succeeds_on_any_server() {
    let mut window = Window::new();
    window.follow(HOME, "token");
    let away = window.follow(AWAY, "away");
    let mut checks = |phase: &str| {
        let auth = json!({ "instanceId": "codex", "phase": phase });
        let requests = window.take(Input::ProviderSetup {
            server: away,
            instance: "codex".into(),
            progress: Progress::Auth(serde_json::from_value(auth).unwrap()),
        });
        match &requests.requests[..] {
            [] => false,
            [Request::CheckProviders { server, instance }] => {
                assert_eq!((*server, instance.as_deref()), (away, Some("codex")));
                true
            }
            _ => panic!("it asks for one check at most"),
        }
    };
    for (phase, is_checked) in [
        ("waiting", false),
        ("succeeded", true),
        ("succeeded", false),
    ] {
        assert_eq!(checks(phase), is_checked, "{phase}");
    }
    let setup = window.server(AWAY).provider_setup();
    assert!(setup["codex"].auth.is_some() && setup["codex"].install.is_none());
    assert!(window.server(HOME).provider_setup().is_empty());
}

#[test]
fn the_setup_of_providers_is_followed_on_screen_and_asked_for_once() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    let away = window.follow(AWAY, "away");
    // A server that signs codex in itself.
    let config = |server| {
        let mut config = config();
        config["providers"][0]["setup"] = json!({ "canAuthenticate": true, "canInstall": false });
        let config = Box::new(serde_json::from_value(config).unwrap());
        Input::Config {
            server,
            config,
            time: BEGAN.parse().unwrap(),
        }
    };
    let codex = || vec!["codex".to_owned()];
    assert_eq!(window.follows(config(home)), [(home, codex())]);
    assert_eq!(window.follows(config(home)), []);
    // The backend asks again by itself as it is back.
    for link in [Link::Disconnected("gone".into()), Link::Connected] {
        assert_eq!(window.follows(Input::Linked { server: home, link }), []);
    }
    assert_eq!(window.follows(config(away)), [], "it is off screen");
    assert_eq!(
        window.follows(Input::ServerShown(key(AWAY))),
        [(away, codex())]
    );
    assert_eq!(window.follows(Input::ServerShown(key(HOME))), []);
    let gone = Input::Providers {
        server: home,
        providers: Vec::new(),
        time: BEGAN.parse().unwrap(),
    };
    assert_eq!(window.follows(gone), [(home, Vec::new())]);
}
