//! Setting Claude Code up on a server: its install, in a terminal there, where the server
//! finds none, and the messages that wait for the Claude Agent SDK. The rules of the two
//! are in `tern_providers::claude_install` and `tern_providers::claude_sdk`.

use jiff::Timestamp;
use tern_connections::servers::ServerKey;
use tern_core::outgoing::Outgoing;
use tern_protocol::command::{Command, LaunchThread};
use tern_protocol::ids::{MessageId, ThreadId};
use tern_protocol::server::ServerProvider;
use tern_providers::claude_install::{self as install, InstallClaude, Next, Phase};
use tern_providers::claude_sdk::{Settled, Waits};
use tern_providers::provider_settings::{self, Service, TurnSdk};

use super::setup_terminals::{SetupTerminal, SetupTerminalId};
use super::{Effect, Out, Request, Server, ServerId, State};

/// What becomes of it.
pub enum ClaudeSetupChange {
    /// The user installs Claude Code on the server on screen, which runs `instead` in place
    /// of Anthropic's installer where a test of a debug build says so.
    Install {
        instead: Option<String>,
        time: Timestamp,
    },
    /// They have that server look for it again.
    LookAgain,
    StopInstall,
    /// The server looked for it. This goes by no ticket: when the install was stopped
    /// meanwhile, the user still hears why the look failed.
    Looked {
        server: ServerKey,
        result: Result<(), String>,
    },
    /// This message waits for the SDK, as [`State::turn_sdk`] says it has to.
    Hold {
        server: ServerKey,
        instance: String,
        message: Box<HeldMessage>,
    },
    /// The user has the server install the SDK.
    InstallSdk {
        server: ServerKey,
        instance: String,
    },
    /// They do not.
    DeclineSdk(ServerKey),
    /// The server did not begin with it, for this reason if it gave one. It is named by its
    /// key: pairing again ends the request, and what waits goes back all the same.
    SdkRefused {
        server: ServerKey,
        reason: String,
    },
    /// The window locks, which closes the question.
    Locked,
}

/// A message that waits for the SDK, showing as sent.
pub struct HeldMessage {
    pub message: MessageId,
    /// The thread it goes to, or starts.
    pub thread: ThreadId,
    pub send: HeldSend,
}

/// What sending it does once the SDK is there.
pub enum HeldSend {
    /// It goes to a thread, after the commands that go before it.
    Message {
        command: Box<Command>,
        attachments: Vec<Outgoing>,
        before: Vec<Command>,
    },
    /// It starts a thread, with what that was to start as when the message was sent: its
    /// project, settings and worktree. So a new thread opened elsewhere meanwhile does not
    /// take it.
    Launch {
        launch: Box<LaunchThread>,
        attachments: Vec<Outgoing>,
    },
}

/// What the state asks a server for it.
pub enum ClaudeSetupRequest {
    /// To look for Claude Code again, past its cache ([`ClaudeSetupChange::Looked`]).
    Look,
    /// To install the SDK for this instance. How far it is comes as its setup, and only a
    /// server that does not begin says so ([`ClaudeSetupChange::SdkRefused`]).
    InstallSdk {
        instance: String,
    },
    Send(HeldSend),
}

/// Messages to the server at this key did not go, so their conversations take them back.
#[derive(Debug)]
pub struct HeldBack {
    pub server: ServerKey,
    pub messages: Vec<(MessageId, ThreadId)>,
    pub why: Unsent,
}

/// Why they did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsent {
    /// The SDK is not installed, as the user stopped that or it went away unfinished.
    NoSdk,
    /// It failed or was stopped, of which the server said this.
    SdkFailed(String),
    /// The server did not begin to install it, for this reason if it gave one.
    SdkRefused(String),
    Disconnected,
}

/// The install under way.
pub(super) struct Installing {
    flow: InstallClaude,
    terminal: SetupTerminal,
}

impl Installing {
    pub(super) fn new(terminal: SetupTerminal) -> Self {
        Self {
            flow: InstallClaude::start(),
            terminal,
        }
    }

    pub(super) fn terminal(&self) -> &SetupTerminal {
        &self.terminal
    }
}

/// The messages that wait for the SDK of a server, also while another is on screen or it is
/// paired again.
pub(super) type HeldMessages = Waits<ServerKey, HeldMessage>;

impl State {
    pub(super) fn change_claude_setup(&mut self, change: ClaudeSetupChange) -> Out {
        let mut out = Out::nothing();
        match change {
            ClaudeSetupChange::Install { instead, time } => {
                self.install_claude(instead, time, &mut out);
            }
            ClaudeSetupChange::LookAgain => {
                self.step_install(None, InstallClaude::check_again, &mut out);
            }
            ClaudeSetupChange::StopInstall => self.end_install(&mut out),
            ClaudeSetupChange::Looked { server, result } => {
                if let Err(reason) = result {
                    self.on_screen.fail(Some(reason.into()));
                }
                let found = self.listed_claude(&server).cloned();
                let installing = self.window.claude_install_mut().as_mut();
                let installing = installing.filter(|on| on.terminal.server == server);
                let next = installing.map(|on| on.flow.checked(found.as_ref()));
                self.follow_install(next, &mut out);
            }
            ClaudeSetupChange::Hold {
                server,
                instance,
                message,
            } => {
                let sdk = self.turn_sdk(&server, &instance);
                let waits = self.window.held_messages_mut();
                waits.hold(server, instance, sdk, *message);
            }
            ClaudeSetupChange::InstallSdk { server, instance } => {
                if let Some(followed) = self.servers.get(&server) {
                    let request = ClaudeSetupRequest::InstallSdk { instance };
                    ask(followed.id(), request, &mut out);
                } else {
                    self.give_back(server, Unsent::Disconnected, &mut out);
                }
            }
            ClaudeSetupChange::DeclineSdk(server) => {
                self.give_back(server, Unsent::NoSdk, &mut out);
            }
            ClaudeSetupChange::SdkRefused { server, reason } => {
                self.give_back(server, Unsent::SdkRefused(reason), &mut out);
            }
            ClaudeSetupChange::Locked => {
                let servers: Vec<ServerKey> = self.servers.keys().cloned().collect();
                for server in servers {
                    self.give_back(server, Unsent::Disconnected, &mut out);
                }
            }
        }
        out
    }

    /// Opens the installer's terminal on the server on screen, unless an install runs
    /// already. After a look that found nothing it starts over in another terminal, since
    /// the shell before may have ended.
    fn install_claude(&mut self, instead: Option<String>, time: Timestamp, out: &mut Out) {
        match self.window.claude_install().map(|on| on.flow.phase()) {
            Some(Phase::NotFound) => self.end_install(out),
            Some(Phase::Running | Phase::Checking) => return,
            None => {}
        }
        let on_screen = self.servers.active_key().zip(self.servers.active());
        let Some((key, server)) = on_screen else {
            return;
        };
        let environment = || server.config()?.environment.as_ref();
        let command = instead.unwrap_or_else(|| install::command(environment()).to_owned());
        let name = format!("claude-install-{}", time.as_millisecond());
        let terminal = SetupTerminal::new(key.clone(), name, self.setup_folder(), command);
        *self.window.claude_install_mut() = Some(Installing::new(terminal));
    }

    /// Takes the install a `step` on, if one is under way in `terminal`, where it is of one.
    pub(super) fn step_install(
        &mut self,
        terminal: Option<SetupTerminalId>,
        step: impl FnOnce(&mut InstallClaude) -> Next,
        out: &mut Out,
    ) {
        let installing = self.window.claude_install_mut().as_mut();
        let installing =
            installing.filter(|on| terminal.is_none_or(|terminal| on.terminal.id() == terminal));
        let next = installing.map(|on| step(&mut on.flow));
        self.follow_install(next, out);
    }

    fn follow_install(&mut self, next: Option<Next>, out: &mut Out) {
        match next {
            Some(Next::Check) => {
                let installing = self.window.claude_install();
                let server = installing.and_then(|on| self.servers.get(&on.terminal.server));
                match server.map(Server::id) {
                    Some(server) => ask(server, ClaudeSetupRequest::Look, out),
                    None => self.end_install(out),
                }
            }
            Some(Next::Done) => self.end_install(out),
            Some(Next::Wait) | None => {}
        }
    }

    /// Ends the install once its server lists Claude Code, however it got there.
    pub(super) fn settle_install(&mut self, out: &mut Out) {
        let Some(installing) = self.window.claude_install() else {
            return;
        };
        let found = self.listed_claude(&installing.terminal.server);
        if installing.flow.listed(found) == Next::Done {
            self.end_install(out);
        }
    }

    /// Forgets the install on the server at `key`, which is removed: no card would show it,
    /// so the user could neither stop it nor begin one elsewhere.
    pub(super) fn drop_install(&mut self, key: &ServerKey) {
        let install = self.window.claude_install_mut();
        install.take_if(|installing| installing.terminal.server == *key);
    }

    fn end_install(&mut self, out: &mut Out) {
        if let Some(installing) = self.window.claude_install_mut().take() {
            self.close_setup_terminal(installing.terminal, out);
        }
    }

    /// The default Claude instance, as the server at `key` lists it now.
    fn listed_claude(&self, key: &ServerKey) -> Option<&ServerProvider> {
        let config = self.servers.get(key)?.config()?;
        provider_settings::provider(&config.providers, Service::Claude.default_instance())
    }

    /// Whether a turn on `instance` of the server at `key` waits for the SDK.
    pub fn turn_sdk(&self, key: &ServerKey, instance: &str) -> TurnSdk {
        let server = self.servers.get(key);
        let config = server.and_then(Server::config);
        let provider = config.and_then(|config| {
            let mut providers = config.providers.iter();
            providers.find(|provider| provider.instance_id == instance)
        });
        let setup = server.and_then(|server| server.provider_setup().get(instance));
        let install = setup.and_then(|setup| setup.install.as_ref());
        provider.map_or(TurnSdk::Ready, |provider| {
            provider_settings::turn_sdk(provider, install)
        })
    }

    /// Sends or gives back what waits for `instance` of a server whose setup is another now:
    /// installed, it goes. Failed, stopped or gone unfinished, it goes back.
    pub(super) fn settle_held(&mut self, id: ServerId, instance: &str, out: &mut Out) {
        let Some(key) = self.key_of(id).cloned() else {
            return;
        };
        let Some(server) = self.servers.get(&key) else {
            return;
        };
        let setup = server.provider_setup().get(instance);
        let Some(install) = setup.and_then(|setup| setup.install.as_ref()) else {
            return;
        };
        match self
            .window
            .held_messages_mut()
            .settle(&key, instance, install)
        {
            Settled::Waiting => {}
            Settled::Go(messages) => {
                for HeldMessage { send, .. } in messages {
                    ask(id, ClaudeSetupRequest::Send(send), out);
                }
            }
            Settled::Back(messages, said) => {
                let why = said.map_or(Unsent::NoSdk, Unsent::SdkFailed);
                tell_held_back(key, messages, why, out);
            }
        }
    }

    /// Gives back every message that waits on the server at `key`.
    pub(super) fn give_back(&mut self, key: ServerKey, why: Unsent, out: &mut Out) {
        let messages = self.window.held_messages_mut().take_server(&key);
        tell_held_back(key, messages, why, out);
    }

    /// How far the install is and its terminal, for the card of the server it runs on.
    pub(super) fn shown_install(&self) -> Option<(Phase, SetupTerminalId)> {
        let installing = self.window.claude_install()?;
        let is_shown = self.servers.is_active(&installing.terminal.server);
        is_shown.then(|| (installing.flow.phase(), installing.terminal.id()))
    }
}

fn ask(server: ServerId, request: ClaudeSetupRequest, out: &mut Out) {
    out.requests.push(Request::ClaudeSetup { server, request });
}

fn tell_held_back(server: ServerKey, messages: Vec<HeldMessage>, why: Unsent, out: &mut Out) {
    if messages.is_empty() {
        return;
    }
    let messages = messages.into_iter();
    let held = HeldBack {
        server,
        messages: messages.map(|held| (held.message, held.thread)).collect(),
        why,
    };
    out.effects.push(Effect::HeldBack(held));
}
