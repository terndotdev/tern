//! Adding a Claude account: a folder for it, Claude Code's own sign-in there in a terminal
//! on the server on screen, and the answer whether to switch to it. Signing in again where
//! Claude runs takes the same terminal, with no folder and no answer.

use std::time::Duration;

use jiff::Timestamp;
use tern_core::{Answer, Asked, Instant};
use tern_providers::claude_accounts::ShownName;
use tern_providers::claude_add::{self as add, AddClaude, Choice, Phase};
use tern_providers::claude_auto_switch::Why;
use tern_providers::claude_folders;
use tern_providers::claude_homes;
use tern_providers::claude_shown::ShownAdding;
use tern_providers::provider_settings::Service;

use super::super::setup_terminals::{SetupTerminal, SetupTerminalId};
use super::super::{Out, State};
use super::steps::{SignedInHere, Waiting};
use super::{AccountRequest, ask};

/// How long tern waits after a new folder names its account before keeping it, so Claude
/// Code has finished writing its sign-in there.
const KEEP_ADDED_AFTER: Duration = Duration::from_secs(2);
/// How long tern waits after ending the sign-in before reading the folder, so a sign-in
/// that was finishing has finished.
const SETTLE_AFTER_CANCEL: Duration = Duration::from_millis(500);

pub(super) struct Adding {
    flow: AddClaude,
    /// It runs `claude auth login`.
    terminal: Option<SetupTerminal>,
    /// The look at the folder until that names an account.
    look: Option<Asked<String>>,
    /// The folder tern made that Claude runs in, when the user signs in again there.
    here: Option<SignedInHere>,
}

impl Adding {
    pub(super) fn terminal(&self) -> Option<&SetupTerminal> {
        self.terminal.as_ref()
    }

    /// Whether the account is signed in to in this folder.
    pub(super) fn is_in(&self, folder: &str) -> bool {
        self.flow.folder() == Some(folder)
    }

    pub(super) fn kept(&mut self) {
        self.flow.kept();
    }

    pub(super) fn shown(
        &self,
        signed_in: Option<&str>,
        name: impl Fn(&str) -> Option<ShownName>,
    ) -> ShownAdding {
        let phase = self.flow.phase().clone();
        ShownAdding {
            added: match &phase {
                Phase::Keeping { added } | Phase::Finished { added } => name(added),
                Phase::Preparing | Phase::SigningIn => None,
            },
            again: self.flow.again().and_then(&name),
            active: signed_in.and_then(&name),
            can_switch: self.flow.can_switch(signed_in),
            here: self.flow.is_here(),
            phase,
        }
    }
}

/// A sign-in that ended, whose folder is seen to at `at`, whatever the user does until
/// then.
pub(super) struct Later {
    at: Instant,
    ended: Ended,
}

enum Ended {
    /// The folder names an account, which is to be kept.
    SignedIn { folder: String },
    /// The user stopped it. This was the Claude Code binary then.
    Stopped { folder: String, binary: String },
    /// It ran where Claude does, in this folder if tern made it, and may have renewed the
    /// sign-in or not.
    Here(Option<SignedInHere>),
}

impl Later {
    pub(super) fn at(&self) -> Instant {
        self.at
    }
}

impl State {
    /// Adds an account, or signs in to `again`, one kept as signed out.
    pub(super) fn add_account(&mut self, again: Option<&str>, out: &mut Out) {
        let claude = self.window.claude_mut();
        if claude.adding.is_some() || claude.step.is_some() || claude.list.is_none() {
            return;
        }
        claude.adding = Some(Adding {
            flow: AddClaude::start(again),
            terminal: None,
            look: None,
            here: None,
        });
        self.make_folder(out);
    }

    /// Signs in again where `instance` of the server on screen runs Claude. The account
    /// there keeps its folder, and so its name, its place and the sessions.
    pub(super) fn sign_in_here(&mut self, instance: &str, time: Timestamp) {
        let claude = self.window.claude();
        let (Some(list), None, None) = (&claude.list, &claude.adding, &claude.step) else {
            return;
        };
        let on_screen = self.servers.active_key().zip(self.servers.active());
        let config = on_screen
            .filter(|(key, _)| self.is_here(key))
            .and_then(|(_, server)| server.config());
        let Some((config, homes)) = config.zip(claude.homes()) else {
            return;
        };
        let mut providers = homes.instances(config);
        let account = providers
            .any(|provider| provider.instance_id == instance)
            .then(|| claude_homes::home_of(config, instance))
            .and_then(|home| homes.account_in(list, home.as_deref()));
        let command = add::sign_in_here_command(config, &homes, instance);
        let terminal =
            command.and_then(|command| self.login_terminal(instance.to_owned(), command, time));
        let Some(terminal) = terminal else {
            return;
        };
        let here = account.and_then(|account| {
            Some(SignedInHere {
                folder: account.folder()?.to_owned(),
                account: account.id.clone(),
                binary: self.claude_binary(),
            })
        });
        let flow = AddClaude::here(account.map(|account| account.id.as_str()));
        self.window.claude_mut().adding = Some(Adding {
            flow,
            terminal: Some(terminal),
            look: None,
            here,
        });
    }

    /// Begins the sign-in in `folder`, in a terminal on the server on screen, and looks at
    /// the folder until that names an account.
    pub(super) fn folder_made(&mut self, folder: String, time: Timestamp, out: &mut Out) {
        let claude = self.window.claude();
        // Cancelled while the folder was made, or there is no server to sign in on.
        let opened = claude.adding.as_ref().and_then(|_| {
            let profiles = claude.computer.as_ref()?.claude_homes.profiles.as_deref();
            let path = claude_folders::profile_path(profiles, &folder).ok()?;
            Some((self.sign_in_terminal(&path, time)?, path))
        });
        let claude = self.window.claude_mut();
        let adding = claude.adding.as_mut().zip(opened);
        let Some((adding, (terminal, path))) = adding else {
            claude.adding = None;
            ask(AccountRequest::RemoveFolder(folder), out);
            return;
        };
        adding.flow.prepared(folder);
        adding.terminal = Some(terminal);
        let (asked, ticket) = Asked::new();
        adding.look = Some(asked);
        let config = path.join(".claude.json");
        ask(AccountRequest::AwaitSignIn { config, ticket }, out);
    }

    fn sign_in_terminal(&self, folder: &std::path::Path, time: Timestamp) -> Option<SetupTerminal> {
        let config = self.servers.active()?.config();
        let command = add::sign_in_command(config, folder)?;
        let instance = Service::Claude.default_instance().to_owned();
        self.login_terminal(instance, command, time)
    }

    /// A terminal on the server on screen that runs `command` with the environment of
    /// `instance`.
    fn login_terminal(
        &self,
        instance: String,
        command: String,
        time: Timestamp,
    ) -> Option<SetupTerminal> {
        let server = self.servers.active_key()?.clone();
        let name = format!("claude-login-{}", time.as_millisecond());
        let folder = self.setup_folder();
        Some(SetupTerminal::new(server, instance, name, folder, command))
    }

    /// Takes in the account that the new folder names: the terminal goes, and the account
    /// is kept once Claude Code has written its sign-in whole.
    pub(super) fn added_signed_in(&mut self, answer: Answer<String>, now: Instant, out: &mut Out) {
        let claude = self.window.claude_mut();
        let Some(adding) = &mut claude.adding else {
            return;
        };
        let account = adding.look.as_ref().and_then(|look| look.open(answer));
        let Some(Ok(account)) = account else {
            return;
        };
        adding.look = None;
        if adding.flow.signed_in(Some(&account)).is_none() {
            return;
        }
        let terminal = adding.terminal.take();
        if let Some(folder) = adding.flow.folder().map(str::to_owned) {
            claude.later.push(Later {
                at: now + KEEP_ADDED_AFTER,
                ended: Ended::SignedIn { folder },
            });
        }
        if let Some(terminal) = terminal {
            self.close_setup_terminal(terminal, out);
        }
    }

    /// The shell ended before the sign-in did, as when the user typed `exit`: the adding
    /// ends as if they had cancelled it. Where Claude runs, it ends with the sign-in.
    pub(in super::super) fn adding_terminal_ended(
        &mut self,
        terminal: SetupTerminalId,
        now: Instant,
        out: &mut Out,
    ) {
        let adding = self.window.claude().adding.as_ref();
        let ended = adding.and_then(Adding::terminal).map(SetupTerminal::id) == Some(terminal);
        if ended && adding.is_some_and(|adding| *adding.flow.phase() == Phase::SigningIn) {
            self.cancel_adding(now, out);
        }
    }

    /// Stops adding: the sign-in's shell ends. A folder that has named an account by then
    /// is kept as added, else it goes. Where Claude runs, the servers look at the sign-in
    /// again either way, as it may have gone through.
    pub(super) fn cancel_adding(&mut self, now: Instant, out: &mut Out) {
        let binary = self.claude_binary();
        let claude = self.window.claude_mut();
        let Some(adding) = claude.adding.take() else {
            return;
        };
        let Adding {
            flow,
            terminal,
            here,
            ..
        } = adding;
        let ended = if flow.is_here() {
            Some(Ended::Here(here))
        } else {
            let folder = flow.cancelled();
            folder.map(|folder| Ended::Stopped { folder, binary })
        };
        if let Some(ended) = ended {
            let at = now + SETTLE_AFTER_CANCEL;
            claude.later.push(Later { at, ended });
        }
        if let Some(terminal) = terminal {
            self.close_setup_terminal(terminal, out);
        }
    }

    /// Ends adding with the user's answer.
    pub(super) fn finish_adding(&mut self, choice: Choice, out: &mut Out) {
        let claude = self.window.claude_mut();
        let Some(Adding { flow, terminal, .. }) = claude.adding.take() else {
            return;
        };
        let to = flow.choose(choice, claude.signed_in.as_deref());
        if let Some(terminal) = terminal {
            self.close_setup_terminal(terminal, out);
        }
        if let Some(to) = to {
            self.switch_account(to, Vec::new(), Why::AfterAdding, out);
        }
    }

    /// Sees to the folders that are due by `now`, as the window wakes.
    pub(super) fn wake_adding(&mut self, now: Instant, out: &mut Out) {
        let later = &mut self.window.claude_mut().later;
        let due: Vec<Later> = later.extract_if(.., |later| later.at <= now).collect();
        for Later { ended, .. } in due {
            let step = match ended {
                Ended::SignedIn { folder } => Waiting::Keep {
                    folder,
                    binary: self.claude_binary(),
                },
                Ended::Stopped { folder, binary } => Waiting::Settle { folder, binary },
                Ended::Here(Some(here)) => Waiting::KeepAccountIn(here),
                Ended::Here(None) => {
                    self.recheck_sign_ins(out);
                    continue;
                }
            };
            self.step_when_free(step, out);
        }
    }
}
