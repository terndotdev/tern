//! The Claude accounts that tern keeps on this computer, one list for all of its servers:
//! which one Claude runs with, the step that changes them, the switch that is owed, what is
//! read of their limits and the one that is added. What to do with them is decided in
//! `tern_providers`, and the window does what needs the disk (docs/accounts.md).

use std::collections::HashMap;
use std::collections::VecDeque;

use jiff::Timestamp;
use tern_connections::local_server;
use tern_connections::servers::ServerKey;
use tern_core::{Answer, Asked, Instant, Ticket};
use tern_protocol::server::ServerConfig;
use tern_protocol::usage_limits::UsageLimits;
use tern_providers::claude_accounts::{Account, AccountError, Accounts, Identity, ShownName};
use tern_providers::claude_auto_switch::{Rules, Why};
use tern_providers::claude_homes::{self, HomeWritten, Homes, Watched};
use tern_providers::claude_shown::{ShownAccounts, ShownAdding};
use tern_providers::claude_usage::{CheckFailure, Checks};

use super::for_window::Computer;
use super::notice::Notice;
use super::setup_terminals::SetupTerminal;
use super::{Effect, Out, Request, Server, ServerId, State};

mod adding;
mod steps;
mod switching;

use adding::{Adding, Later};
pub use steps::{AccountStep, StepEnd, Stepped};
use steps::{UnderWay, Waiting};
pub use switching::AccountPrefs;
use switching::Switching;
pub use tern_providers::claude_shown::AccountAsk;

/// What becomes of the accounts.
pub enum AccountChange {
    /// The list was read from the disk.
    Loaded(Accounts),
    /// The window is about to look at the files of [`State::sign_in_files`].
    LookBegins,
    /// It looked, and found this.
    Looked(Looked),
    /// The preferences have this now. It alone switches nothing.
    Set(AccountPrefs),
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
    /// The window words this of the switch that waits for the turns running, or nothing
    /// any more ([`State::going_back`]).
    GoingBackWorded(Option<Notice>),
}

/// What a look at the files of the sign-in found.
pub struct Looked {
    /// When it began.
    pub checked_at: Timestamp,
    /// The account that the folder Claude runs in is signed in to.
    pub signed_in: Option<String>,
    /// The one that the default home is, once that read.
    pub default: Option<Option<Identity>>,
    /// Whether Claude signed in or out there since the look before.
    pub changed: bool,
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
#[derive(Debug, PartialEq)]
pub enum AccountEffect {
    /// The switch log gets this line.
    Log(String),
    /// The footer says this.
    Tell(AccountNews),
}

/// What the user hears of the accounts. The window has the words.
#[derive(Debug, PartialEq)]
pub enum AccountNews {
    /// Why their accounts need signing in to again.
    SignInAgain,
    /// Claude runs with this one now, and what a limit stopped goes on there.
    SwitchedResuming(ShownName),
    /// It does as the one before reached its limit.
    Switched(ShownName),
    /// It does as this one, higher in the order, has room again.
    WentBack(ShownName),
    /// It does for the next turns, as the user said. Those running go on where they are.
    SwitchedWhileRunning(ShownName),
    /// The account in use has room again.
    LimitReset { resumes: bool },
    /// Every account is at its limit, until this time if one says when it resets.
    AllLimited(Option<Timestamp>),
}

/// What is known of them until the window closes.
pub(super) struct ClaudeAccounts {
    /// The computer they are kept on. A page in a browser has none, and so no accounts.
    computer: Option<Computer>,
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
    switching: Switching,
}

impl ClaudeAccounts {
    pub(super) fn new(computer: Option<Computer>) -> Self {
        Self {
            computer,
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
            switching: Switching::default(),
        }
    }

    /// Claude's homes, with the one the user set for the default account.
    fn homes(&self) -> Option<Homes> {
        let list = self.list.as_ref();
        Some(Homes {
            default_home: list.and_then(|list| list.default_home.clone()),
            ..self.computer.as_ref()?.claude_homes.clone()
        })
    }

    /// Whether Claude switches by itself, and back.
    fn rules(&self) -> Rules {
        let off = Rules {
            on: false,
            return_to_higher: false,
        };
        let computer = self.computer.as_ref();
        computer.map_or(off, |computer| computer.accounts.rules)
    }

    /// The user's home folder, if it is known and can be written in a command.
    pub(super) fn user_home(&self) -> Option<&str> {
        let home = &self.computer.as_ref()?.claude_homes.home;
        home.to_str().filter(|home| !home.is_empty())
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
        let later = self.later.iter().map(Later::at);
        later.chain(self.switching.wakes()).min()
    }

    /// Whether every account is at its limit, and tern waits for one to reset.
    pub(super) fn awaits_reset(&self) -> bool {
        self.switching.all_limited().is_some()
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
                let claude = self.window.claude_mut();
                // Before limits come in over the saved ones.
                claude.switching.loaded(&list);
                claude.list = Some(list);
                self.next_step(&mut out);
                self.restore_wait();
                self.reread_limits(now, time, &mut out);
            }
            AccountChange::LookBegins => {
                let server = self.claude_server_home();
                let claude = self.window.claude_mut();
                claude.files = None;
                if let Some(list) = &claude.list {
                    let last = list.home_in_use.as_deref();
                    let home = claude.home_written.in_use(server, last, time);
                    let homes = claude.homes();
                    claude.files = homes.map(|homes| homes.watched(home.as_deref()));
                }
            }
            AccountChange::Looked(looked) => self.looked(looked, now, time, &mut out),
            AccountChange::Set(prefs) => {
                if let Some(computer) = &mut self.window.claude_mut().computer {
                    computer.accounts = prefs;
                }
            }
            AccountChange::Asked(ask) => self.ask_of_accounts(ask, (now, time), &mut out),
            AccountChange::StepEnded(answer) => self.step_ended(answer, now, time, &mut out),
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
                self.account_checked(&account, answer, (now, time), &mut out);
            }
            AccountChange::AddedSignedIn(answer) => self.added_signed_in(answer, now, &mut out),
            AccountChange::GoingBackWorded(notice) => self.say_going_back(notice),
        }
        out
    }

    fn ask_of_accounts(
        &mut self,
        ask: AccountAsk,
        (now, time): (Instant, Timestamp),
        out: &mut Out,
    ) {
        match ask {
            AccountAsk::Check => self.check_accounts(out),
            AccountAsk::Switch(to) => self.switch_account(to, Vec::new(), Why::Hand, out),
            AccountAsk::Add => self.add_account(None, out),
            AccountAsk::SignInHere { instance } => self.sign_in_here(&instance, time),
            AccountAsk::SignInAgain(account) => self.add_account(Some(&account), out),
            AccountAsk::CancelAdding => self.cancel_adding(now, out),
            AccountAsk::FinishAdding(choice) => self.finish_adding(choice, out),
            AccountAsk::Move { account, slot } => self.move_account(account, slot, out),
            AccountAsk::Rename { account, label } => self.rename_account(account, label, out),
            AccountAsk::Remove(account) => self.remove_account(account, out),
        }
    }

    /// The servers on this computer, which share its accounts, in their order.
    fn local_servers(&self) -> impl Iterator<Item = (&ServerKey, &Server)> {
        let servers = self.servers.iter();
        servers.filter(|(key, _)| self.is_here(key))
    }

    /// Whether the server at `key` is on this computer, where its folders and the accounts
    /// are.
    pub(super) fn is_here(&self, key: &ServerKey) -> bool {
        self.window.claude().computer.is_some() && local_server::is_loopback(key.origin())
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

    fn looked(&mut self, looked: Looked, now: Instant, time: Timestamp, out: &mut Out) {
        let Looked {
            checked_at,
            signed_in,
            default,
            changed,
        } = looked;
        if let Some(default) = default {
            self.default_seen(default.as_ref(), out);
        }
        // One that began before the last switch may come after it.
        if !self.window.claude().switching.is_stale(checked_at) {
            self.see_signed_in(signed_in, now, time, out);
            // It looks every other second, which also catches the first account's reset.
            self.run_auto_switch(now, time, out);
        }
        if changed {
            self.recheck_sign_ins(out);
        }
    }

    /// Takes in the account that the folder in use is signed in to. After the first look,
    /// another one counts as a switch made outside tern, as tern's own note the account
    /// before the window looks: limits read before it are not taken as the new account's.
    fn see_signed_in(
        &mut self,
        account: Option<String>,
        now: Instant,
        time: Timestamp,
        out: &mut Out,
    ) {
        let claude = self.window.claude_mut();
        if claude.watched {
            if claude.signed_in == account {
                return;
            }
            let line = match &account {
                Some(id) => format!("Claude signed in to {} outside tern", claude.name(id)),
                None => "Claude signed out outside tern".to_owned(),
            };
            log(line, out);
            claude.switching.switched_outside(time);
        }
        claude.watched = true;
        // A save that failed was of what the account before had read.
        claude
            .error
            .take_if(|error| *error == AccountError::SaveInterrupted);
        claude.signed_in = account;
        self.reread_limits(now, time, out);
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
        if let Some(home) = server_home.filter(|_| !claude.home_written.waits())
            && let Some(computer) = &claude.computer
        {
            changed |= computer.claude_homes.home_seen(list, home);
        }
        // The default account is known now, so those left need signing in to.
        let told = list.tell_sign_in_again;
        if list.take_sign_in_again() {
            tell(AccountEffect::Tell(AccountNews::SignInAgain), out);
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
            .and_then(|config| homes?.plan_in_use(config));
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
            .filter(|(key, server)| self.is_here(key) && server.is_connected())
            .and_then(|(_, server)| Some((server.id(), server.config()?)));
        // Until the sign-in watch looks, the account in use is not known.
        let Some((server, config)) = here.filter(|_| self.window.claude().watched) else {
            return;
        };
        let homes = self.window.claude().homes();
        let checks = homes.and_then(|homes| Some((homes.checking_instance(config)?, homes)));
        let Some((instance, homes)) = checks else {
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
    fn account_checked(
        &mut self,
        id: &str,
        answer: Answer<Checked>,
        (now, time): (Instant, Timestamp),
        out: &mut Out,
    ) {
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
            self.run_auto_switch(now, time, out);
        }
    }

    /// Does what is due by `now`, as the window wakes.
    pub(super) fn wake_accounts(&mut self, now: Instant, time: Timestamp, out: &mut Out) {
        self.wake_adding(now, out);
        self.wake_switching(now, time, out);
    }

    /// The files by which the window sees who Claude is signed in as, once it knows them.
    pub fn sign_in_files(&self) -> Option<&Watched> {
        self.window.claude().files.as_ref()
    }

    /// The account Claude runs with.
    pub fn claude_signed_in(&self) -> Option<&str> {
        self.window.claude().signed_in.as_deref()
    }

    /// The accounts, once they were read.
    pub fn claude_accounts(&self) -> Option<&Accounts> {
        self.window.claude().list.as_ref()
    }

    /// The account Claude runs with, while the server on screen finds it signed out. Right
    /// after a switch that server may still tell of the folder that was left.
    fn found_signed_out(&self) -> Option<&str> {
        let claude = self.window.claude();
        if claude.home_written.waits() || !self.is_here(self.servers.active_key()?) {
            return None;
        }
        let config = self.servers.active()?.config()?;
        let homes = claude.homes()?;
        if !homes.finds_signed_out(config) {
            return None;
        }
        let home = claude_homes::saved_home(config);
        let account = homes.account_in(claude.list.as_ref()?, home.as_deref())?;
        Some(&account.id)
    }

    /// The account `id` as a notice names it.
    fn shown_account(&self, id: &str) -> ShownName {
        let account = self.claude_accounts().and_then(|list| list.get(id));
        account.map_or_else(
            || ShownName {
                text: id.to_owned(),
                email: false,
            },
            Account::shown_name,
        )
    }

    /// The accounts as the settings, the thread panel and the thread show them.
    pub fn shown_accounts(&self) -> ShownAccounts {
        let claude = self.window.claude();
        let local = match self.servers.active_key() {
            Some(key) => self.is_here(key),
            // With no server yet, the accounts are still this computer's.
            None => claude.computer.is_some(),
        };
        let name = |id: &str| Some(claude.list.as_ref()?.get(id)?.shown_name());
        let held = claude.switching.held();
        let limited = self.servers.active().map(Server::limited_runs);
        ShownAccounts {
            loading: local && claude.list.is_none(),
            accounts: claude
                .list
                .as_ref()
                .map(|list| list.accounts.clone())
                .unwrap_or_default(),
            signed_in: claude.signed_in.clone(),
            signed_out: self.found_signed_out().map(str::to_owned),
            local,
            busy: claude.step.is_some(),
            error: claude.error.clone(),
            limited_runs: limited
                .into_iter()
                .flat_map(|runs| runs.runs().cloned())
                .collect(),
            waiting: held.and_then(|(to, until)| Some((name(to)?, until))),
            all_limited: claude.switching.all_limited(),
            running_notice: claude.switching.running().cloned(),
            checks: claude.checks.clone(),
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
