//! The Claude accounts that tern keeps on this computer, one list for all of its servers:
//! which one Claude runs with, the step that changes them, what is read of their limits
//! and the one that is added. What to do with them is decided in `tern_providers`, and the
//! window does what needs the disk (docs/accounts.md).

use std::collections::HashMap;
use std::collections::VecDeque;
use std::time::Instant;

use jiff::Timestamp;
use tern_connections::local_server;
use tern_connections::servers::ServerKey;
use tern_core::{Answer, Asked, Ticket};
use tern_protocol::server::ServerConfig;
use tern_protocol::usage_limits::UsageLimits;
use tern_providers::claude_accounts::{Account, AccountError, Accounts, Identity, ShownName};
use tern_providers::claude_add::Choice;
use tern_providers::claude_auto_switch::{Run, Why};
use tern_providers::claude_homes::{self, HomeWritten, Homes, Watched};
use tern_providers::claude_shown::{ShownAccounts, ShownAdding};
use tern_providers::claude_usage::{CheckFailure, Checks};

use super::setup_terminals::{SetupTerminal, SetupTerminalId};
use super::{Effect, Out, Request, Server, ServerId, State};

mod adding;
mod steps;

use adding::{Adding, Later};
pub use steps::{AccountStep, StepEnd, Stepped};
use steps::{UnderWay, Waiting};

/// What becomes of the accounts.
pub enum AccountChange {
    /// The list was read from the disk.
    Loaded(Accounts),
    /// The window is about to look at the files of [`State::sign_in_files`].
    LookBegins,
    /// This account is signed in to the default home, or none.
    DefaultSeen(Option<Identity>),
    /// This one is to the folder Claude runs in. What is left of the old code has seen
    /// that no switch came since the look.
    SignedIn(Option<String>),
    /// Claude signed in or out there since the look before.
    SignInChanged,
    /// The server sent these limits of the account in use since the last switch. What is
    /// left of the old code picks them.
    LimitsCame {
        server: ServerId,
        fresh: Vec<UsageLimits>,
        comparison: Option<UsageLimits>,
    },
    Asked(AccountAsk),
    /// The window did [`AccountRequest::Step`].
    StepEnded(Answer<StepEnd>),
    /// It saved what [`AccountRequest::Save`] says while `signed_in` was in use, or could
    /// not.
    Saved {
        signed_in: Option<String>,
        failed: bool,
    },
    /// The server answered [`AccountRequest::Check`] for this account.
    Checked {
        account: String,
        answer: Answer<Checked>,
    },
    /// The folder of the account that is added names this one.
    AddedSignedIn(Answer<String>),
    /// The shell of a terminal ended.
    TerminalEnded(SetupTerminalId),
}

/// What the user asks of them.
pub enum AccountAsk {
    /// To read the limits of those not in use.
    Check,
    /// To have Claude run with this one. For now the old code asks for it too, with why
    /// and what goes on then.
    Switch {
        to: String,
        resume: Vec<Run>,
        why: Why,
    },
    Add,
    /// To sign in to one that is signed out, which keeps its place.
    SignInAgain(String),
    CancelAdding,
    FinishAdding(Choice),
    /// To move one to this gap in the order.
    Move {
        account: String,
        slot: usize,
    },
    Rename {
        account: String,
        label: String,
    },
    /// To forget one. A turn from before a switch may still run on it, as the old code
    /// says for now.
    Remove {
        account: String,
        in_use: bool,
    },
}

/// The limits of an account not in use, or why they were not read.
pub type Checked = Result<UsageLimits, CheckFailure>;

/// What the state asks for them: of the disk, or of a server on this computer.
pub enum AccountRequest {
    /// To do this with a copy of the list, which then takes the place of the list.
    Step {
        list: Box<Accounts>,
        step: AccountStep,
        ticket: Ticket<StepEnd>,
    },
    Save(Save),
    /// To remove the folder of an account that is not added after all.
    RemoveFolder(String),
    /// To say which account this config file names, once it names one.
    AwaitSignIn {
        config: std::path::PathBuf,
        ticket: Ticket<String>,
    },
    /// To read the limits of `account` with Claude Code in its folder.
    Check {
        server: ServerId,
        instance: String,
        account: Box<Account>,
        homes: Box<Homes>,
        ticket: Ticket<Checked>,
    },
    /// To save the settings of a provider instance.
    SaveInstance {
        server: ServerId,
        instance: String,
        settings: serde_json::Value,
    },
    /// To check the sign-in of a provider instance again, past what the server cached,
    /// which reads the limits too.
    RecheckSignIn {
        server: ServerId,
        instance: String,
    },
}

/// What to save of the accounts.
pub enum Save {
    /// The list. The switch log says if it fails.
    List(Box<Accounts>),
    /// What came in while `signed_in` was in use. Whether it failed comes as
    /// [`AccountChange::Saved`].
    Reading {
        signed_in: Option<String>,
        what: Reading,
    },
}

pub enum Reading {
    /// The list, with a plan that is new.
    Plan(Box<Accounts>),
    /// One account, with limits that are new.
    Limits(Box<Account>),
}

/// What of the accounts the window does once.
#[derive(Debug)]
pub enum AccountEffect {
    /// The switch log gets this line.
    Log(String),
    /// The user hears why their accounts need signing in to again.
    TellSignInAgain,
    /// Claude runs with `to` now, no longer with `left`. This and the next three are for
    /// the switching between accounts, which has not moved yet.
    Switched {
        to: String,
        left: Option<String>,
        resume: Vec<Run>,
        why: Why,
    },
    Reordered,
    /// The accounts are others, so the limits that show may be news for them.
    LimitsMayCount,
    /// The last of the checks ended.
    AllChecked,
}

/// What is known of them until the window closes.
pub(super) struct ClaudeAccounts {
    /// Where Claude's homes are on this computer, but for the one the user set for the
    /// default account, which is in the list.
    homes: Homes,
    /// The accounts kept, once read.
    list: Option<Accounts>,
    /// The account Claude runs with: the one the folder in use is signed in to, as the
    /// sign-in watch last saw.
    signed_in: Option<String>,
    /// Whether the watch looked yet.
    watched: bool,
    /// What it looks at.
    files: Option<Watched>,
    /// The home tern wrote to the Claude instances here for a switch, until their
    /// settings show it.
    home_written: HomeWritten,
    /// The step under way, which the controls wait for.
    step: Option<UnderWay>,
    /// What waits for it, in the order it came.
    waiting: VecDeque<Waiting>,
    error: Option<AccountError>,
    adding: Option<Adding>,
    /// The folders of sign-ins that ended, until Claude Code has written there.
    later: Vec<Later>,
    /// Which accounts are being checked, and how that went.
    checks: Checks,
    asked: HashMap<String, Asked<Checked>>,
}

impl ClaudeAccounts {
    pub(super) fn new(homes: Homes) -> Self {
        Self {
            homes,
            list: None,
            signed_in: None,
            watched: false,
            files: None,
            home_written: HomeWritten::default(),
            step: None,
            waiting: VecDeque::new(),
            error: None,
            adding: None,
            later: Vec::new(),
            checks: Checks::default(),
            asked: HashMap::new(),
        }
    }

    /// Claude's homes, with the one the user set for the default account.
    fn homes(&self) -> Homes {
        let list = self.list.as_ref();
        Homes {
            default_home: list.and_then(|list| list.default_home.clone()),
            ..self.homes.clone()
        }
    }

    /// The user's home folder, if it is known and can be written in a command.
    pub(super) fn user_home(&self) -> Option<&str> {
        self.homes.home.to_str().filter(|home| !home.is_empty())
    }

    /// The account `id` as the switch log names it.
    fn name(&self, id: &str) -> String {
        let list = self.list.as_ref();
        list.map_or_else(|| id.to_owned(), |list| list.name_of(id))
    }

    pub(super) fn adding_terminal(&self) -> Option<&SetupTerminal> {
        self.adding.as_ref()?.terminal()
    }

    /// When something of them is due.
    pub(super) fn wakes(&self) -> Option<Instant> {
        self.later.iter().map(Later::at).min()
    }

    fn save_reading(&self, what: Reading, out: &mut Out) {
        let signed_in = self.signed_in.clone();
        ask(Save::Reading { signed_in, what }.into(), out);
    }
}

impl From<Save> for AccountRequest {
    fn from(save: Save) -> Self {
        Self::Save(save)
    }
}

fn ask(request: AccountRequest, out: &mut Out) {
    out.requests.push(Request::Accounts(request));
}

fn tell(effect: AccountEffect, out: &mut Out) {
    out.effects.push(Effect::Accounts(effect));
}

fn log(line: String, out: &mut Out) {
    tell(AccountEffect::Log(line), out);
}

impl State {
    pub(super) fn change_accounts(
        &mut self,
        change: AccountChange,
        now: Instant,
        time: Timestamp,
    ) -> Out {
        let mut out = Out::nothing();
        match change {
            AccountChange::Loaded(list) => {
                self.window.claude_mut().list = Some(list);
                self.next_step(&mut out);
            }
            AccountChange::LookBegins => {
                let server = self.claude_server_home();
                let claude = self.window.claude_mut();
                claude.files = None;
                if let Some(list) = &claude.list {
                    let last = list.home_in_use.as_deref();
                    let home = claude.home_written.in_use(server, last, time);
                    claude.files = Some(claude.homes().watched(home.as_deref()));
                }
            }
            AccountChange::DefaultSeen(default) => self.default_seen(default.as_ref(), &mut out),
            AccountChange::SignedIn(account) => {
                let claude = self.window.claude_mut();
                claude.watched = true;
                // A save that failed was of what the account before had read.
                claude
                    .error
                    .take_if(|error| *error == AccountError::SaveInterrupted);
                claude.signed_in = account;
            }
            AccountChange::SignInChanged => self.recheck_sign_ins(&mut out),
            AccountChange::LimitsCame {
                server,
                fresh,
                comparison,
            } => self.record_limits(server, &fresh, comparison.as_ref(), &mut out),
            AccountChange::Asked(ask) => self.ask_of_accounts(ask, now, &mut out),
            AccountChange::StepEnded(answer) => self.step_ended(answer, time, &mut out),
            AccountChange::Saved { signed_in, failed } => {
                let claude = self.window.claude_mut();
                // An error of a save that took long is not the next account's.
                if claude.step.is_some() || claude.signed_in != signed_in {
                    return out;
                }
                match (&claude.error, failed) {
                    (None, true) => claude.error = Some(AccountError::SaveInterrupted),
                    (Some(AccountError::SaveInterrupted), false) => claude.error = None,
                    (None, false) | (Some(_), _) => {}
                }
            }
            AccountChange::Checked { account, answer } => {
                self.account_checked(&account, answer, &mut out);
            }
            AccountChange::AddedSignedIn(answer) => self.added_signed_in(answer, now, &mut out),
            AccountChange::TerminalEnded(terminal) => {
                self.adding_terminal_ended(terminal, now, &mut out);
            }
        }
        out
    }

    fn ask_of_accounts(&mut self, ask: AccountAsk, now: Instant, out: &mut Out) {
        match ask {
            AccountAsk::Check => self.check_accounts(out),
            AccountAsk::Switch { to, resume, why } => self.switch_account(to, resume, why, out),
            AccountAsk::Add => self.add_account(None, out),
            AccountAsk::SignInAgain(account) => self.add_account(Some(&account), out),
            AccountAsk::CancelAdding => self.cancel_adding(now, out),
            AccountAsk::FinishAdding(choice) => self.finish_adding(choice, out),
            AccountAsk::Move { account, slot } => self.move_account(account, slot, out),
            AccountAsk::Rename { account, label } => self.rename_account(account, label, out),
            AccountAsk::Remove { account, in_use } => self.remove_account(account, in_use, out),
        }
    }

    /// The servers on this computer, which share its accounts, in their order.
    fn local_servers(&self) -> impl Iterator<Item = (&ServerKey, &Server)> {
        let servers = self.servers.iter();
        servers.filter(|(key, _)| local_server::is_loopback(key.origin()))
    }

    fn local_config(&self) -> Option<&ServerConfig> {
        self.local_servers().find_map(|(_, server)| server.config())
    }

    /// The home the default Claude instance is saved with on the first server here that
    /// sent its settings, `None` inside for its own.
    fn claude_server_home(&self) -> Option<Option<String>> {
        self.local_config().map(claude_homes::saved_home)
    }

    /// The Claude Code binary of the default instance on that server: the one the user
    /// set, else the one the server found, else `claude` on their `PATH`.
    fn claude_binary(&self) -> String {
        let binary = self.local_config().and_then(claude_homes::binary);
        binary.unwrap_or_else(|| "claude".to_owned())
    }

    /// Takes in the account the default home is signed in to, which is the default
    /// account, and the home the user set for the instance, which tern goes back to for it.
    fn default_seen(&mut self, default: Option<&Identity>, out: &mut Out) {
        let server_home = self.claude_server_home();
        let claude = self.window.claude_mut();
        // A step on its way puts its own list back when it ends.
        if claude.step.is_some() {
            return;
        }
        let Some(list) = &mut claude.list else {
            return;
        };
        let mut changed = list.default_signed_in(default);
        if let Some(home) = server_home.filter(|_| !claude.home_written.waits()) {
            changed |= claude.homes.home_seen(list, home);
        }
        // The default account is known now, so those left need signing in to.
        let told = list.tell_sign_in_again;
        if list.take_sign_in_again() {
            tell(AccountEffect::TellSignInAgain, out);
        }
        if changed || told {
            ask(Save::List(Box::new(list.clone())).into(), out);
        }
    }

    /// Has the servers here check their Claude providers again, instead of at their own
    /// next check, as the sign-in is another or Claude runs in another folder.
    fn recheck_sign_ins(&self, out: &mut Out) {
        let servers = self.local_servers().map(|(_, server)| server);
        for server in servers.filter(|server| server.is_connected()) {
            let config = server.config().into_iter();
            let providers = config.flat_map(claude_homes::providers);
            for provider in providers {
                let (server, instance) = (server.id(), provider.instance_id.clone());
                ask(AccountRequest::RecheckSignIn { server, instance }, out);
            }
        }
    }

    /// Notes what a server says of the account in use: its plan, which tern can no longer
    /// read from a sign-in, and its limits.
    fn record_limits(
        &mut self,
        server: ServerId,
        fresh: &[UsageLimits],
        comparison: Option<&UsageLimits>,
        out: &mut Out,
    ) {
        let homes = self.window.claude().homes();
        let server = self.server_mut(server);
        let plan = server
            .and_then(|server| server.config())
            .and_then(|config| homes.plan_in_use(config));
        let claude = self.window.claude_mut();
        let (Some(id), Some(list)) = (&claude.signed_in, &mut claude.list) else {
            return;
        };
        let has_new_plan = claude.step.is_none() && list.note_plan(id, plan.as_deref());
        let plan = has_new_plan.then(|| Reading::Plan(Box::new(list.clone())));
        let limits = (!fresh.is_empty()).then(|| list.record_reading(id, fresh, comparison));
        let limits = limits
            .flatten()
            .map(|account| Reading::Limits(Box::new(account)));
        for reading in plan.into_iter().chain(limits) {
            claude.save_reading(reading, out);
        }
    }

    /// Checks the limits of every account not in use, once each. The server on screen
    /// does, with Claude Code in the account's folder. The one in use comes with that
    /// server's own check.
    fn check_accounts(&mut self, out: &mut Out) {
        let on_screen = self.servers.active_key().zip(self.servers.active());
        let here = on_screen
            .filter(|(key, server)| {
                local_server::is_loopback(key.origin()) && server.is_connected()
            })
            .and_then(|(_, server)| Some((server.id(), server.config()?)));
        // Until the sign-in watch looks, the account in use is not known.
        let Some((server, config)) = here.filter(|_| self.window.claude().watched) else {
            return;
        };
        let homes = self.window.claude().homes();
        let Some(instance) = homes.checking_instance(config) else {
            return;
        };
        let claude = self.window.claude_mut();
        let Some(list) = &claude.list else {
            return;
        };
        let Some(targets) = claude.checks.start(list, claude.signed_in.as_deref()) else {
            return;
        };
        for id in targets {
            let Some(account) = list.get(&id).cloned() else {
                continue;
            };
            let (asked, ticket) = Asked::new();
            claude.asked.insert(id, asked);
            let check = AccountRequest::Check {
                server,
                instance: instance.clone(),
                account: Box::new(account),
                homes: Box::new(homes.clone()),
                ticket,
            };
            ask(check, out);
        }
    }

    /// Takes in one account's check: records its limits, or notes why it failed, which
    /// leaves its last reading showing as old.
    fn account_checked(&mut self, id: &str, answer: Answer<Checked>, out: &mut Out) {
        let claude = self.window.claude_mut();
        let asked = claude.asked.get(id);
        let Some(result) = asked.and_then(|asked| asked.open(answer)) else {
            return;
        };
        claude.asked.remove(id);
        let result = result.unwrap_or(Err(CheckFailure::Unavailable));
        let Some(list) = &mut claude.list else {
            claude.checks.finished(id, None, result.err());
            return;
        };
        let signed_in = claude.signed_in.as_deref();
        let taken = claude.checks.take(list, signed_in, id, result);
        if let Some(line) = taken.log {
            log(line, out);
        }
        if let Some(account) = taken.save {
            claude.save_reading(Reading::Limits(Box::new(account)), out);
        }
        // Another account's room may settle a switch owed. Every account's is compared,
        // so the last check decides it.
        if !claude.checks.running() {
            tell(AccountEffect::AllChecked, out);
        }
    }

    /// The files by which the window sees who Claude is signed in as, once it knows them.
    pub fn sign_in_files(&self) -> Option<&Watched> {
        self.window.claude().files.as_ref()
    }

    /// Whether the sign-in watch looked yet.
    pub fn saw_sign_in(&self) -> bool {
        self.window.claude().watched
    }

    /// The account Claude runs with.
    pub fn claude_signed_in(&self) -> Option<&str> {
        self.window.claude().signed_in.as_deref()
    }

    /// The accounts, once they were read.
    pub fn claude_accounts(&self) -> Option<&Accounts> {
        self.window.claude().list.as_ref()
    }

    /// Whether a step changes them now.
    pub fn accounts_busy(&self) -> bool {
        self.window.claude().step.is_some()
    }

    pub fn claude_homes(&self) -> Homes {
        self.window.claude().homes()
    }

    /// The account `id` as a notice names it.
    pub fn shown_account(&self, id: &str) -> ShownName {
        let account = self.claude_accounts().and_then(|list| list.get(id));
        account.map_or_else(
            || ShownName {
                text: id.to_owned(),
                email: false,
            },
            Account::shown_name,
        )
    }

    /// The accounts as the settings, the thread panel and the thread show them, but for
    /// what the switching says of them, which has not moved yet.
    pub fn shown_accounts(&self) -> ShownAccounts {
        // With no server yet, the accounts are still this computer's.
        let on_screen = self.servers.active_key();
        let local = on_screen.is_none_or(|key| local_server::is_loopback(key.origin()));
        let claude = self.window.claude();
        ShownAccounts {
            loading: local && claude.list.is_none(),
            accounts: claude
                .list
                .as_ref()
                .map(|list| list.accounts.clone())
                .unwrap_or_default(),
            signed_in: claude.signed_in.clone(),
            local,
            busy: claude.step.is_some(),
            error: claude.error.clone(),
            checks: claude.checks.clone(),
            ..ShownAccounts::default()
        }
    }

    /// How far adding an account is, while one is added.
    pub fn shown_adding(&self) -> Option<ShownAdding> {
        let claude = self.window.claude();
        let name = |id: &str| Some(claude.list.as_ref()?.get(id)?.shown_name());
        let adding = claude.adding.as_ref()?;
        Some(adding.shown(claude.signed_in.as_deref(), name))
    }
}
