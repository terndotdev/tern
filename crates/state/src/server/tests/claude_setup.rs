//! Installing Claude Code on a server, the messages that wait for the Claude Agent SDK, and
//! when the settings hear of a server's providers.

use tern_core::command::continue_run;
use tern_protocol::command::Command;
use tern_protocol::ids::{MessageId, RunId, ThreadId};
use tern_providers::claude_install::{POSIX_COMMAND, Phase};
use tern_providers::provider_settings::TurnSdk;
use tern_providers::setup::Progress;

use super::super::super::{
    AccountRequest, ClaudeSetupChange, ClaudeSetupRequest, HeldBack, HeldMessage, HeldSend,
    SetupSays, SetupTerminalId, Unsent,
};
use super::*;

const CLAUDE: &str = "claudeAgent";
const BESIDE: &str = "ws://localhost:3775";
/// How a server says that it found no Claude Code.
const NOT_FOUND: &str = "Claude Agent CLI (`claude`) was not found";

/// The config of a server that found Claude Code, or did not.
fn looked(found: bool) -> Value {
    json!({ "providers": [{
        "instanceId": CLAUDE, "driver": CLAUDE, "enabled": true, "installed": found,
        "status": if found { "ready" } else { "error" },
        "message": (!found).then_some(NOT_FOUND), "models": [],
        "setup": { "canAuthenticate": true, "canInstall": true }
    }] })
}

/// What a change led to: what a server is asked, and what its conversations take back.
#[derive(Debug, Default, PartialEq)]
struct Did {
    /// The servers that look for Claude Code.
    looks: Vec<ServerId>,
    /// Those that install the SDK.
    installs: Vec<ServerId>,
    /// The messages that go.
    sent: Vec<(ServerId, String)>,
    /// The names of the terminals whose shells end.
    closed: Vec<String>,
    /// The messages that come back.
    back: Vec<(ServerKey, String, Unsent)>,
}

impl Window {
    fn did(&mut self, input: Input) -> Did {
        let out = self.take(input);
        let mut did = Did::default();
        for request in out.requests {
            if let Request::CloseTerminal { terminal, .. } = request {
                did.closed.push(terminal);
            } else if let Request::ClaudeSetup { server, request } = request {
                match request {
                    ClaudeSetupRequest::Look => did.looks.push(server),
                    ClaudeSetupRequest::InstallSdk { instance } => {
                        assert_eq!(instance, CLAUDE);
                        did.installs.push(server);
                    }
                    ClaudeSetupRequest::Send(HeldSend::Message { command, .. }) => {
                        let Command::MessageDispatch {
                            manual_continuation_of_run_id: Some(run),
                            ..
                        } = *command
                        else {
                            panic!("it is not one that waited");
                        };
                        did.sent.push((server, run.0));
                    }
                    ClaudeSetupRequest::Send(HeldSend::Launch { .. }) => {
                        panic!("nothing was to start a thread");
                    }
                }
            }
        }
        for effect in out.effects {
            if let Effect::HeldBack(HeldBack {
                server,
                messages,
                why,
            }) = effect
            {
                assert!(!messages.is_empty());
                let messages = messages.into_iter();
                let back = messages.map(|(message, _)| (server.clone(), message.0, why.clone()));
                did.back.extend(back);
            }
        }
        did
    }

    fn setup(&mut self, change: ClaudeSetupChange) -> Did {
        self.did(Input::ClaudeSetup(change))
    }

    fn install(&mut self) -> Did {
        let time = self.time();
        self.setup(ClaudeSetupChange::Install {
            instead: None,
            time,
        })
    }

    fn installing(&self) -> Option<Phase> {
        self.state.shown().installing.map(|(phase, _)| phase)
    }

    /// The installer's terminal and what it is called on its server.
    fn installer(&self) -> (SetupTerminalId, String) {
        let [id] = self.state.open().setup_terminals[..] else {
            panic!("one installer runs");
        };
        let terminal = self.state.setup_terminal(id).unwrap();
        assert_eq!(terminal.command, POSIX_COMMAND);
        (id, terminal.name.clone())
    }

    fn says(&mut self, terminal: SetupTerminalId, says: SetupSays) -> Did {
        self.did(Input::SetupTerminal { terminal, says })
    }

    /// The server at this key looked for Claude Code, as it was asked.
    fn looked(&mut self, origin: &str, result: Result<(), String>) -> Did {
        let server = key(origin);
        self.setup(ClaudeSetupChange::Looked { server, result })
    }

    /// Follows a server that is connected and did not find Claude Code.
    fn without_claude(&mut self, origin: &str) -> ServerId {
        let server = self.follow(origin, "token");
        self.link(server, Link::Connected);
        self.config(server, looked(false));
        server
    }

    /// The server says how far the SDK's install is.
    fn sdk(&mut self, server: ServerId, state: Value) -> Did {
        let state = serde_json::from_value(state).unwrap();
        self.did(Input::ProviderSetup {
            server,
            instance: CLAUDE.into(),
            progress: Progress::Install(state),
        })
    }

    fn holds(&mut self, origin: &str, message: &str) {
        let thread = ThreadId("thread".into());
        // What it does is not looked at, but for the run, which tells it from others.
        let command = continue_run(thread.clone(), RunId(message.into()));
        let did = self.setup(ClaudeSetupChange::Hold {
            server: key(origin),
            instance: CLAUDE.into(),
            message: Box::new(HeldMessage {
                message: MessageId(message.into()),
                thread,
                send: HeldSend::Message {
                    command: Box::new(command),
                    attachments: Vec::new(),
                    before: Vec::new(),
                },
            }),
        });
        assert_eq!(did, Did::default());
    }
}

#[test]
fn the_server_looks_once_as_the_installer_ends_and_the_user_can_try_again_there() {
    let mut window = Window::new();
    assert_eq!(window.install(), Did::default(), "there is no server");
    let home = window.without_claude(HOME);
    window.install();
    let (terminal, name) = window.installer();
    assert_eq!(
        window.says(terminal, SetupSays::Running(false)),
        Did::default()
    );
    window.says(terminal, SetupSays::Running(true));
    let looks = Did {
        looks: vec![home],
        ..Did::default()
    };
    assert_eq!(window.says(terminal, SetupSays::Running(false)), looks);
    assert_eq!(window.installing(), Some(Phase::Checking));
    let again = window.setup(ClaudeSetupChange::LookAgain);
    assert_eq!(again, Did::default(), "it looks already");
    window.looked(HOME, Ok(()));
    assert_eq!(window.installing(), Some(Phase::NotFound));

    // Another command in the same terminal is another try.
    window.says(terminal, SetupSays::Running(true));
    assert_eq!(window.installing(), Some(Phase::Running));
    assert_eq!(window.says(terminal, SetupSays::Ended), looks);
    window.looked(HOME, Ok(()));

    // From the card it begins in another one, and the one before says nothing of it.
    window.now += Duration::from_secs(1);
    let closed = |name: String| Did {
        closed: vec![name],
        ..Did::default()
    };
    assert_eq!(window.install(), closed(name));
    let (other, name) = window.installer();
    assert_ne!(other, terminal);
    assert_eq!(window.says(terminal, SetupSays::Ended), Did::default());
    assert_eq!(window.installing(), Some(Phase::Running));
    let stopped = window.setup(ClaudeSetupChange::StopInstall);
    assert_eq!(stopped, closed(name));
    assert_eq!(window.installing(), None);
}

#[test]
fn a_look_that_failed_says_why_also_once_the_install_was_stopped() {
    let mut window = Window::new();
    window.without_claude(HOME);
    window.install();
    window.setup(ClaudeSetupChange::LookAgain);
    window.setup(ClaudeSetupChange::StopInstall);
    window.looked(HOME, Err("no".into()));
    let failure = window.state.failure();
    assert_eq!(failure.map(|failure| failure.reason.as_str()), Some("no"));
    assert_eq!(window.installing(), None);
}

#[test]
fn an_install_ends_as_its_own_server_lists_claude_code() {
    let mut window = Window::new();
    let [home, beside] = [HOME, BESIDE].map(|origin| window.without_claude(origin));
    window.install();
    let (_, name) = window.installer();
    let found = |window: &Window, server| Input::Config {
        server,
        config: Box::new(serde_json::from_value(looked(true)).unwrap()),
        time: window.time(),
    };
    let input = found(&window, beside);
    assert_eq!(window.did(input), Did::default());
    // The card shows the server on screen, and what runs goes on elsewhere.
    window.take(Input::ServerShown(key(BESIDE)));
    assert_eq!(window.installing(), None);
    window.installer();
    let input = found(&window, home);
    assert_eq!(window.did(input).closed, [name]);
    assert!(window.state.open().setup_terminals.is_empty());
}

#[test]
fn an_install_ends_as_its_server_is_removed_but_not_as_that_is_paired_again() {
    let mut window = Window::new();
    window.without_claude(HOME);
    window.without_claude(BESIDE);
    window.install();
    let (terminal, _) = window.installer();
    window.without_claude(HOME);
    assert_eq!(window.installer().0, terminal);
    window.take(Input::ServerDropped(key(BESIDE)));
    assert_eq!(window.installer().0, terminal);
    window.take(Input::ServerDropped(key(HOME)));
    assert!(window.state.open().setup_terminals.is_empty());

    // So the user can install it on another one.
    window.without_claude(BESIDE);
    window.install();
    assert_eq!(window.installing(), Some(Phase::Running));
}

/// The server at this address gives these messages back.
fn back(origin: &str, messages: &[&str], why: Unsent) -> Did {
    let messages = messages.iter();
    Did {
        back: messages
            .map(|message| (key(origin), (*message).to_owned(), why.clone()))
            .collect(),
        ..Did::default()
    }
}

#[test]
fn what_waits_for_the_sdk_goes_once_as_its_server_has_it() {
    let mut window = Window::new();
    let home = window.without_claude(HOME);
    window.without_claude(AWAY);
    let turn = |window: &Window| window.state.turn_sdk(&key(HOME), CLAUDE);
    assert_eq!(turn(&window), TurnSdk::Ready, "nobody said it is missing");
    window.sdk(home, json!({ "phase": "idle" }));
    assert_eq!(turn(&window), TurnSdk::Missing);
    window.holds(HOME, "first");
    window.holds(AWAY, "elsewhere");
    let accepted = window.setup(ClaudeSetupChange::InstallSdk {
        server: key(HOME),
        instance: CLAUDE.into(),
    });
    assert_eq!(accepted.installs, [home]);
    assert_eq!(
        window.sdk(home, json!({ "phase": "idle" })),
        Did::default(),
        "it did not begin yet"
    );
    let downloads = json!({ "phase": "downloading" });
    assert_eq!(window.sdk(home, downloads.clone()), Did::default());
    assert_eq!(turn(&window), TurnSdk::Installing);
    window.holds(HOME, "second");

    // Paired again, it says itself how far it is.
    let again = window.follow(HOME, "again");
    window.link(again, Link::Connected);
    window.config(again, looked(false));
    assert_eq!(window.sdk(again, downloads), Did::default());
    let installed = json!({ "phase": "succeeded", "installedVersion": "0.3.321" });
    let went = window.sdk(again, installed.clone());
    let sent = [(again, "first".to_owned()), (again, "second".to_owned())];
    assert_eq!(went.sent, sent);
    assert_eq!(window.sdk(again, installed), Did::default());
}

#[test]
fn what_waits_for_the_sdk_comes_back_once_with_the_reason() {
    let declined = Input::ClaudeSetup(ClaudeSetupChange::DeclineSdk(key(HOME)));
    let refused = Input::ClaudeSetup(ClaudeSetupChange::SdkRefused {
        server: key(HOME),
        reason: "no space".into(),
    });
    for (input, why) in [
        (declined, Unsent::NoSdk),
        (refused, Unsent::SdkRefused("no space".into())),
        (Input::ServerDropped(key(HOME)), Unsent::Disconnected),
    ] {
        let mut window = Window::new();
        window.without_claude(HOME);
        window.without_claude(AWAY);
        window.holds(HOME, "first");
        window.holds(AWAY, "elsewhere");
        window.holds(HOME, "second");
        assert_eq!(window.did(input), back(HOME, &["first", "second"], why));
        let locked = window.setup(ClaudeSetupChange::Locked);
        assert_eq!(locked, back(AWAY, &["elsewhere"], Unsent::Disconnected));
        let locked = window.setup(ClaudeSetupChange::Locked);
        assert_eq!(locked, Did::default());
    }

    for (ends, why) in [
        (json!({ "phase": "idle" }), Unsent::NoSdk),
        (json!({ "phase": "cancelled" }), Unsent::NoSdk),
        (
            json!({ "phase": "failed", "message": "no network" }),
            Unsent::SdkFailed("no network".into()),
        ),
    ] {
        let mut window = Window::new();
        let home = window.without_claude(HOME);
        window.holds(HOME, "first");
        window.sdk(home, json!({ "phase": "downloading" }));
        assert_eq!(window.sdk(home, ends.clone()), back(HOME, &["first"], why));
        assert_eq!(window.sdk(home, ends), Did::default());
    }
}

#[test]
fn the_settings_hear_of_the_providers_on_screen_as_something_of_them_is_another() {
    let mut window = Window::new();
    assert_eq!(window.state.shown().providers, None);
    let home = window.without_claude(HOME);
    let away = window.without_claude(AWAY);
    let mut before = window.state.shown().providers;
    let mut changes = |window: &mut Window, input: Input| {
        window.take(input);
        let now = window.state.shown().providers;
        std::mem::replace(&mut before, now) != now
    };
    let setup = |server| Input::ProviderSetup {
        server,
        instance: CLAUDE.into(),
        progress: Progress::Install(serde_json::from_value(json!({ "phase": "idle" })).unwrap()),
    };
    let link = |link| Input::Linked { server: home, link };
    let gone = || link(Link::Disconnected("gone".into()));
    let check = Input::CheckProvider {
        instance: CLAUDE.into(),
        input: Default::default(),
    };
    assert!(!changes(&mut window, setup(away)));
    assert!(!changes(&mut window, Input::Activated(false)));
    assert!(changes(&mut window, setup(home)));
    assert!(changes(&mut window, check));
    assert!(changes(&mut window, gone()));
    // A connection that is back before anything is drawn is another one all the same.
    window.take(link(Link::Connected));
    let connected = window.state.shown().providers;
    window.take(gone());
    window.take(link(Link::Connected));
    assert_ne!(window.state.shown().providers, connected);
    window.take(Input::ServerShown(key(AWAY)));
    assert_ne!(window.state.shown().providers, connected);
}

#[test]
fn an_instance_that_is_made_again_is_another_though_it_is_the_same_in_all() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    let of = |window: &Window, instance: &str| {
        let mut registrations = window.server(HOME).registrations();
        let found = registrations.find(|(id, _)| *id == instance);
        found.map(|(_, registration)| registration)
    };
    let saved = |label: Option<&str>| {
        let mut config = looked(true);
        config["settings"]["providerInstances"] = match label {
            Some(label) => json!({ "work": { "driver": CLAUDE, "label": label } }),
            None => json!({}),
        };
        config
    };
    window.config(home, saved(Some("Work")));
    let (work, claude) = (of(&window, "work"), of(&window, CLAUDE));
    assert!(work.is_some() && claude.is_some() && work != claude);
    window.config(home, saved(Some("Work")));
    assert_eq!((of(&window, "work"), of(&window, CLAUDE)), (work, claude));
    window.config(home, saved(None));
    assert_eq!(of(&window, "work"), None);
    window.config(home, saved(Some("Work")));
    let again = of(&window, "work");
    assert!(again.is_some() && again != work);
    window.config(home, saved(Some("Home")));
    assert_ne!(of(&window, "work"), again);
    assert_eq!(of(&window, CLAUDE), claude);
}

#[test]
fn a_google_sign_in_outside_tern_has_the_servers_here_check_theirs_again() {
    let mut window = Window::new();
    let google = |signs_in: bool| {
        json!({
            "providers": [{
                "instanceId": "google", "driver": "antigravity", "enabled": true,
                "installed": true, "status": "ready", "models": [], "setupMode": "existing",
                "setup": { "canAuthenticate": signs_in, "canInstall": false }
            }],
            "settings": { "providerInstances": {} }
        })
    };
    assert!(!window.state.watches_google());
    let servers = [(HOME, false), (BESIDE, true), (AWAY, false)].map(|(origin, signs_in)| {
        let server = window.follow(origin, "token");
        window.link(server, Link::Connected);
        window.config(server, google(signs_in));
        server
    });
    assert!(window.state.watches_google());
    let seen = |window: &mut Window, account: Option<&str>| -> Vec<ServerId> {
        let out = window.take(Input::GoogleSeen(account.map(str::to_owned)));
        let requests = out.requests.into_iter();
        let rechecks = requests.map(|request| {
            let Request::Accounts(AccountRequest::RecheckSignIn { server, instance }) = request
            else {
                panic!("it checks sign-ins alone");
            };
            assert_eq!(instance, "google");
            server
        });
        rechecks.collect()
    };
    assert_eq!(seen(&mut window, Some("one")), [], "the first look");
    assert_eq!(seen(&mut window, Some("one")), []);
    assert_eq!(seen(&mut window, None), [servers[0]]);
    window.link(servers[0], Link::Connecting);
    assert!(!window.state.watches_google());
    assert_eq!(seen(&mut window, Some("one")), []);
}
