//! The Claude accounts tern keeps, as the settings, the thread panel and a
//! usage limit notice reach them, and switching on a limit by itself. What
//! to switch to and when is decided in `tern_providers::claude_accounts` and
//! `tern_providers::claude_switch`, and what tern owes between two looks is
//! kept in `tern_providers::claude_auto_switch`.

use tern_core::{Job, dirs};
use tern_protocol::ids::RunId;
use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::{CheckClaudeAccountInput, UsageLimits};

use tern_providers::claude_accounts::{self as logic, Account, Identity, LimitedRuns, ShownName};
use tern_providers::claude_add::Choice;
use tern_providers::claude_auto_switch::{
    AutoSwitching, Held, Late, Look, Reached, Rules, Run, Seen, Step, Why,
};
use tern_providers::claude_homes::{self, Homes};
use tern_providers::claude_profiles as profiles;
use tern_providers::claude_shown::ShownAccounts;
use tern_providers::claude_sign_in;
use tern_providers::claude_switch as switching;
use tern_providers::claude_switch_log as switch_log;
use tern_providers::claude_usage::{self, CheckFailure};
use tern_providers::usage_comparison::{self, Source};

use super::*;
use crate::claude_accounts::{self as store, AccountError};
use crate::state::{
    AccountAsk, AccountChange, AccountEffect, AccountRequest, Notice, Reading, Save,
};
use tern_providers_view::host::{AccountsShown, AddShown, ClaudeAddShown};

/// What of the accounts has not moved to the state yet: the switching between them.
#[derive(Default)]
pub(super) struct ClaudeAccounts {
    /// The switch tern owes and the runs it left, by hand or by itself.
    switching: AutoSwitching,
    /// The sidebar notice that says a switch waits for the Claude turns
    /// running, to take away when the wait ends.
    going_back_notice: Option<SharedString>,
    /// The account the user switched to while Claude turns ran, until those
    /// turns end on the account they started with.
    running_notice: Option<ShownName>,
    /// The servers on this Mac whose first look at their threads came, whose
    /// runs a limit stopped wait again when tern closed waiting.
    to_restore: Vec<ServerKey>,
    /// Looking again when the soonest account resets, with every account at
    /// its limit.
    _wake: Option<(Timestamp, Task<()>)>,
    /// Out of App Nap while every account is at its limit.
    _awake: Option<crate::app_nap::Awake>,
    _resume: Option<Task<()>>,
}

/// Where the Claude homes are on this Mac, without the one the user set for the default
/// account.
pub(super) fn homes_here() -> Homes {
    Homes {
        home: dirs::home().unwrap_or_default(),
        profiles: profiles::profiles_dir(),
        default_home: None,
        config_dir: std::env::var_os("CLAUDE_CONFIG_DIR"),
    }
}

/// `change` of the accounts, now.
pub(super) fn input(change: AccountChange) -> Input {
    let time = Timestamp::now();
    Input::Accounts { change, time }
}

/// Reads `account`'s limits with Claude Code in its folder, through
/// `instance` on `backend`'s server. The folder names the account before and
/// after, so a sign-in changed meanwhile never passes for this one's.
async fn check_claude_account(
    backend: Backend,
    homes: Homes,
    instance: String,
    account: Account,
) -> Result<UsageLimits, CheckFailure> {
    let home_path = match homes.home_path(&account.home) {
        Ok(home_path) => home_path,
        Err(AccountError::NeedsSignIn) => return Err(CheckFailure::SignedOut),
        Err(_) => return Err(CheckFailure::Unavailable),
    };
    let config = homes.config_for(home_path.as_deref());
    let named = || match profiles::identity_in(&config) {
        Ok(Some(identity)) if identity.id == account.id => Ok(()),
        Ok(_) => Err(CheckFailure::SignedOut),
        Err(_) => Err(CheckFailure::Unavailable),
    };
    named()?;
    let input = CheckClaudeAccountInput {
        instance_id: instance,
        home_path,
    };
    let answer = backend.check_claude_account(input).await;
    let Ok(Ok(answer)) = answer else {
        return Err(CheckFailure::Unavailable);
    };
    let limits = claude_usage::checked_limits(&account, answer)?;
    named()?;
    Ok(limits)
}

#[cfg(test)]
mod tests;

impl Workspace {
    /// Binds an instance to a saved account only when the app's own server
    /// reports that account's email for the shared Claude sign-in.
    fn shared_claude_for_comparison<'a>(
        &self,
        key: &ServerKey,
        server: &'a state::Server,
        cx: &App,
    ) -> Option<&'a ServerProvider> {
        if key.origin() != tern_connections_view::local::local_origin(cx) {
            return None;
        }
        let id = self.state.claude_signed_in()?;
        let list = self.state.claude_accounts()?;
        let homes = self.state.claude_homes();
        let provider = homes.signed_in_provider(list, id, server.config()?)?;
        server
            .usage_reports()
            .get(&provider.instance_id)
            .is_none_or(|limits| self.claude.switching.fresh(&limits.checked_at))
            .then_some(provider)
    }

    pub(crate) fn usage_comparison(&self, cx: &App) -> Vec<Source> {
        let active = self.servers().active();
        let config = active.and_then(|server| server.config());
        let local = self
            .servers()
            .active_key()
            .is_none_or(|key| local_server::is_loopback(key.origin()));
        let accounts = self
            .state
            .claude_accounts()
            .filter(|_| local)
            .map_or(&[][..], |list| list.accounts.as_slice());
        let empty_saved = Default::default();
        let empty_reports = Default::default();
        let shared = self
            .servers()
            .active_key()
            .zip(active)
            .and_then(|(key, server)| self.shared_claude_for_comparison(key, server, cx));
        usage_comparison::sources(
            config.map_or(&[], |config| &config.providers),
            config.map_or(&empty_saved, |config| &config.settings.provider_instances),
            active.map_or(&empty_reports, state::Server::usage_reports),
            self.is_connected(),
            usage_comparison::Claude {
                accounts,
                active: self.state.claude_signed_in(),
                shared,
            },
        )
    }

    /// Reads the accounts kept, off the UI thread.
    pub(super) fn load_claude_accounts(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let list = cx
                .background_spawn(async move {
                    let mut list = store::load();
                    if let Err(error) = store::drop_old_sign_ins(&mut list) {
                        switch_log::write(&format!(
                            "could not remove the old sign-ins, will try again: {error:?}"
                        ));
                    }
                    if store::settle_leftovers(&mut list) {
                        switch_log::write("kept an account whose adding tern quit during");
                    }
                    list
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                // Read before limits come in over the saved ones.
                this.claude.switching.loaded(&list);
                this.take(input(AccountChange::Loaded(list)), cx);
                this.restore_claude_wait(cx);
                this.record_shown_limits(cx);
            });
        })
        .detach();
    }

    /// Shows the accounts where the settings, the thread panel and the
    /// thread read them.
    pub(super) fn show_accounts(&mut self, cx: &mut Context<Self>) {
        let runs = self
            .active_run()
            .map(|run| run.old.limited_runs.runs().cloned());
        let switching = &self.claude.switching;
        let list = self.state.claude_accounts();
        let name = |id: &str| list.and_then(|list| list.get(id)).map(Account::shown_name);
        let waiting = switching
            .held()
            .and_then(|held| Some((name(&held.to)?, held.until)));
        let terminals = &self.stage.terminals.setup;
        let terminal = self.state.adding_terminal();
        let terminal = terminal.and_then(|id| terminals.view(id));
        let adding = self.state.shown_adding().map(|adding| AddShown {
            adding,
            terminal: terminal.map(|view| view.clone().into()),
        });
        cx.set_global(ClaudeAddShown(adding));
        cx.set_global(AccountsShown(ShownAccounts {
            limited_runs: runs.into_iter().flatten().collect(),
            waiting,
            all_limited: switching.all_limited(),
            running_notice: self.claude.running_notice.clone(),
            ..self.state.shown_accounts()
        }));
        cx.notify();
    }

    /// Does what of the accounts the state wants done once.
    pub(super) fn account_effect(&mut self, effect: AccountEffect, cx: &mut Context<Self>) {
        match effect {
            AccountEffect::Log(line) => switch_log::write(&line),
            AccountEffect::TellSignInAgain => {
                let at = &tern_providers_view::text::t(cx).accounts;
                self.say(at.sign_in_again_notice, cx);
            }
            AccountEffect::Switched {
                to,
                left,
                resume,
                why,
            } => self.claude_switched(&to, left.as_deref(), resume, why, cx),
            AccountEffect::Reordered => {
                if let Some(list) = self.state.claude_accounts() {
                    self.claude.switching.reordered(list, Timestamp::now());
                }
            }
            AccountEffect::LimitsMayCount => self.record_shown_limits(cx),
            AccountEffect::AllChecked => self.run_auto_switch(cx),
        }
    }

    /// Does what the state asks of the disk, or of a server on this Mac, for them.
    pub(super) fn ask_of_accounts(&mut self, request: AccountRequest, cx: &mut Context<Self>) {
        match request {
            AccountRequest::Step { list, step, ticket } => {
                let step = move || Ok(store::step(*list, step));
                let step = cx.background_spawn(self.runs.account_writes.in_turn(step));
                let job = ticket.write(step, |answer| input(AccountChange::StepEnded(answer)));
                self.run_job(job, cx);
            }
            AccountRequest::Save(Save::List(list)) => {
                let save = move || {
                    if let Err(error) = store::save(&list) {
                        switch_log::write(&format!("saving the accounts failed: {error:?}"));
                    }
                };
                let save = self.runs.account_writes.in_turn(save);
                cx.background_spawn(save).detach();
            }
            AccountRequest::Save(Save::Reading { signed_in, what }) => {
                let saved = match what {
                    Reading::Plan(list) => {
                        let save = move || store::save(&list);
                        cx.background_spawn(self.runs.account_writes.in_turn(save))
                    }
                    // It is put into the list that is saved by then.
                    Reading::Limits(account) => {
                        cx.background_spawn(async move { store::save_usage(&account) })
                    }
                };
                let save = async move {
                    let failed = saved.await.is_err();
                    Some(input(AccountChange::Saved { signed_in, failed }))
                };
                self.run_job(Job(Box::pin(save)), cx);
            }
            AccountRequest::RemoveFolder(folder) => {
                cx.background_spawn(async move {
                    let _ = profiles::remove_folder(&folder);
                })
                .detach();
            }
            AccountRequest::AwaitSignIn { config, ticket } => {
                let executor = cx.background_executor().clone();
                let named = async move {
                    loop {
                        executor.timer(claude_sign_in::POLL).await;
                        let config = config.clone();
                        let read = executor.spawn(async move { profiles::identity_in(&config) });
                        if let Ok(Some(identity)) = read.await {
                            return Ok(identity.id);
                        }
                    }
                };
                let job = ticket.read(named, |answer| input(AccountChange::AddedSignedIn(answer)));
                self.run_job(job, cx);
            }
            AccountRequest::Check {
                server,
                instance,
                account,
                homes,
                ticket,
            } => {
                let id = account.id.clone();
                let backend = self.runs.backend(server).cloned();
                let check = cx.background_spawn(async move {
                    Ok(match backend {
                        Some(backend) => {
                            check_claude_account(backend, *homes, instance, *account).await
                        }
                        None => Err(CheckFailure::Unavailable),
                    })
                });
                let job = ticket.write(check, |answer| {
                    input(AccountChange::Checked {
                        account: id,
                        answer,
                    })
                });
                self.run_job(job, cx);
            }
            AccountRequest::SaveInstance {
                server,
                instance,
                settings,
            } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.save_provider_instance(&instance, settings);
                }
            }
            AccountRequest::RecheckSignIn { server, instance } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.recheck_sign_in(instance);
                }
            }
        }
    }

    /// Has the state do what the user, or the switching, asks of the accounts.
    fn ask_accounts(&mut self, ask: AccountAsk, cx: &mut Context<Self>) {
        self.take(input(AccountChange::Asked(ask)), cx);
    }

    /// Takes in what the sign-in watch found: the account the folder in use
    /// is signed in to, and the one the default home is, once it read. A
    /// change of the account in use after the first look counts as a
    /// switch, made here or outside tern, so limits read before it are not
    /// taken as the new account's.
    pub(super) fn claude_signed_in(
        &mut self,
        account: Option<String>,
        default: Option<Option<Identity>>,
        checked_at: Timestamp,
        cx: &mut Context<Self>,
    ) {
        if let Some(default) = default {
            self.take_again(input(AccountChange::DefaultSeen(default)), cx);
        }
        // A read started before the switch can reach the UI after it completes.
        if self.claude.switching.sign_in_is_stale(checked_at) {
            return;
        }
        let watched = self.state.saw_sign_in();
        if !watched || self.state.claude_signed_in() != account.as_deref() {
            if watched {
                // tern's own switches note the account before the watch.
                switch_log::write(&match account.as_deref() {
                    Some(id) => {
                        let list = self.state.claude_accounts();
                        let name = list.map_or_else(|| id.to_owned(), |list| list.name_of(id));
                        format!("Claude signed in to {name} outside tern")
                    }
                    None => "Claude signed out outside tern".to_owned(),
                });
                self.claude.switching.switched_outside(Timestamp::now());
                self.claude._resume = None;
            }
            self.take(input(AccountChange::SignedIn(account)), cx);
            self.record_shown_limits(cx);
            self.show_accounts(cx);
        }
        // The watch looks every few seconds, which also catches the first
        // account's reset.
        self.run_auto_switch(cx);
    }

    /// Takes in the limits the servers show now, as when they arrive: the
    /// accounts or the sign-in may come after them.
    fn record_shown_limits(&mut self, cx: &mut Context<Self>) {
        let servers: Vec<ServerKey> = self.servers().keys().cloned().collect();
        for key in servers {
            self.claude_limits_arrived(&key, cx);
        }
    }

    /// Takes in that Claude runs with the account `to` now, no longer with `left`:
    /// resumes `resume` once the servers run it there, and tells the user.
    fn claude_switched(
        &mut self,
        to: &str,
        left: Option<&str>,
        mut resume: Vec<Run>,
        why: Why,
        cx: &mut Context<Self>,
    ) {
        let reached = self.runs_reached();
        let manual = why == Why::Hand;
        if manual {
            resume.extend(reached.stopped);
        }
        let switching = &mut self.claude.switching;
        switching.switched(why, left, reached.running, Timestamp::now());
        let name = self.state.shown_account(to);
        let at = &tern_providers_view::text::t(cx).accounts;
        self.claude.running_notice = None;
        let notice = if !resume.is_empty() {
            Some((at.switched_resuming)(&name.text))
        } else {
            match why {
                Why::Limit => Some((at.switched)(&name.text)),
                Why::Back => Some((at.went_back)(&name.text)),
                // A turn under way finishes on the account it
                // started with.
                Why::Hand | Why::AfterAdding if self.claude_turn_running() => {
                    self.claude.running_notice = Some(name.clone());
                    Some((at.switched_while_running)(&name.text))
                }
                Why::Hand | Why::AfterAdding => None,
            }
        };
        if let Some(notice) = notice {
            self.say(notice_of(notice, &name), cx);
        }
        self.resume_after_switch(resume, manual, cx);
        self.show_accounts(cx);
    }

    /// The runs on the servers on this Mac that a switch reaches.
    fn runs_reached(&self) -> Reached {
        let homes = self.state.claude_homes();
        let mut reached = Reached::default();
        for (key, server) in self.servers().iter() {
            if local_server::is_loopback(key.origin()) && server.is_connected() {
                reached.add(
                    &homes,
                    key.origin(),
                    &server.shell().threads,
                    server.config(),
                );
            }
        }
        reached
    }

    /// Resumes each run of `resume` still stopped by its limit, once the
    /// sessions have dropped the old credential.
    fn resume_after_switch(&mut self, resume: Vec<Run>, manual: bool, cx: &mut Context<Self>) {
        self.claude._resume = (!resume.is_empty()).then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(logic::RESUME_AFTER).await;
                let _ = this.update(cx, |this, _| this.resume_claude_runs(resume, manual));
            })
        });
    }

    /// Resumes each run of `late` still stopped by its limit when it says,
    /// as a turn that stopped just after a switch away from a limit is.
    fn resume_late(&mut self, late: Late, cx: &mut Context<Self>) {
        let wait = std::time::Duration::try_from(late.at.duration_since(Timestamp::now()))
            .unwrap_or_default();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, _| {
                if let Some(manual) = this.claude.switching.resumes_late(late.switched) {
                    this.resume_claude_runs(late.runs, manual);
                }
            });
        })
        .detach();
    }

    /// Resumes each run of `resume` still stopped by its limit.
    fn resume_claude_runs(&self, resume: Vec<Run>, manual: bool) {
        let homes = self.state.claude_homes();
        for Run {
            server,
            thread,
            run,
        } in resume
        {
            let key = ServerKey(server);
            let (Some(server), Some(backend)) =
                (self.servers().get(&key), self.connected_backend(&key))
            else {
                continue;
            };
            let row = server.shell().threads.iter().find(|row| row.id == thread);
            if row.is_some_and(|row| !LimitedRuns::resumed_after_switch(row)) {
                continue;
            }
            let held = if manual {
                row.is_some_and(|row| {
                    LimitedRuns::stopped_run(row) == Some(&run) && homes.moves(row, server.config())
                })
            } else {
                let its = self.runs.of(server);
                its.is_some_and(|its| its.old.limited_runs.still_limited(&thread, &run))
            };
            if held {
                backend.dispatch(command::continue_run(thread, run));
            }
        }
    }

    /// Takes back the wait tern was in when it closed, with every account
    /// at its limit: the runs a limit stopped on each server on this Mac,
    /// as its first look found them, wait for an account to reset again.
    fn restore_claude_wait(&mut self, cx: &mut Context<Self>) {
        if self.state.claude_accounts().is_none() {
            return;
        }
        let servers = std::mem::take(&mut self.claude.to_restore);
        if !self.claude.switching.waited() {
            return;
        }
        if !prefs::get(cx).auto_switch_claude {
            return;
        }
        for key in servers {
            let Some(run) = self.run(&key) else {
                continue;
            };
            let stopped: Vec<_> = run
                .old
                .limited_runs
                .stopped()
                .map(|(thread, run)| claude_run(&key, thread.clone(), run.clone()))
                .collect();
            self.claude.switching.restore(stopped);
        }
    }

    /// Whether a turn that was under way when Claude left account `id` still
    /// runs in its folder.
    fn claude_run_left_on(&self, id: &str) -> bool {
        self.claude.switching.left_on(id).any(|left| {
            let server = self.servers().get(&ServerKey(left.server.clone()));
            server.is_some_and(|server| {
                server.shell().threads.iter().any(|row| {
                    row.id == left.thread
                        && row.latest_run_id.as_ref() == Some(&left.run)
                        && switching::turn_running([row], |_| true)
                })
            })
        })
    }

    /// Whether a Claude turn is under way on a server on this Mac, which
    /// holds going back up the order. A server still connecting, or whose
    /// threads have not all arrived, may be running one, so it counts.
    fn claude_turn_running(&self) -> bool {
        self.claude_turns_holding().is_some()
    }

    /// What holds going back up the order, as the switch log says it: the
    /// first server on this Mac that may be running a Claude turn, and the
    /// threads running one.
    fn claude_turns_holding(&self) -> Option<String> {
        self.servers().iter().find_map(|(key, server)| {
            if !local_server::is_loopback(key.origin()) {
                return None;
            }
            let label = key.label();
            match server.link() {
                Link::Connecting => Some(format!("{label} is connecting")),
                Link::Connected if !server.shell().synchronized => {
                    Some(format!("the threads of {label} have not all arrived"))
                }
                Link::Connected => {
                    let running: Vec<&str> = server
                        .shell()
                        .threads
                        .iter()
                        .filter(|thread| {
                            switching::turn_running([*thread], |thread| {
                                claude_homes::is_claude(thread, server.config())
                            })
                        })
                        .map(|thread| thread.id.as_str())
                        .collect();
                    (!running.is_empty()).then(|| {
                        format!(
                            "{} Claude turns under way on {label} ({})",
                            running.len(),
                            running.join(", ")
                        )
                    })
                }
                Link::Disconnected(_) | Link::Unencrypted => None,
            }
        })
    }

    /// A limit seen on `from` now, with what holds an automatic switch.
    fn limit_seen(&self, from: &ServerKey, cx: &App) -> Seen {
        Seen {
            automatic: prefs::get(cx).auto_switch_claude,
            local: local_server::is_loopback(from.origin()),
            busy: self.state.accounts_busy(),
            read: self.state.claude_accounts().is_some(),
        }
    }

    /// Takes in the limits a server sent: notes them as the signed-in
    /// account's, and switches when Claude is at its limit and the setting
    /// says to.
    pub(super) fn claude_limits_arrived(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        if !local_server::is_loopback(from.origin()) {
            return;
        }
        let Some(server) = self.servers().get(from) else {
            return;
        };
        let Some(config) = server.config() else {
            return;
        };
        let now = Timestamp::now();
        let shared = self.shared_claude_for_comparison(from, server, cx);
        let comparison =
            shared.and_then(|provider| server.usage_reports().get(&provider.instance_id).cloned());
        let fresh: Vec<UsageLimits> = claude_homes::with_limits(config)
            .filter_map(|provider| provider.usage_limits.clone())
            .filter(|limits| self.claude.switching.fresh(&limits.checked_at))
            .collect();
        let came = AccountChange::LimitsCame {
            server: server.id(),
            fresh: fresh.clone(),
            comparison,
        };
        self.take(input(came), cx);
        if fresh.is_empty() {
            return;
        }
        let seen = self.limit_seen(from, cx);
        if let Some(line) = self.claude.switching.limits_arrived(&fresh, seen, now) {
            switch_log::write(&line);
        }
        self.run_auto_switch(cx);
    }

    /// Takes in a server's threads: notes the Claude runs a usage limit
    /// stopped, and switches and resumes them when the setting says to.
    pub(super) fn claude_runs_changed(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        let Some(server) = self.state.servers().get(from) else {
            return;
        };
        let Some(run) = self.runs.of_mut(server) else {
            return;
        };
        let limited = &mut run.old.limited_runs;
        let config = server.config();
        let first_look = !limited.primed();
        let before = limited.runs().count();
        let stopped = limited.observe(&server.shell().threads, |thread| {
            claude_homes::is_claude(thread, config)
        });
        let after = limited.runs().count();
        if self.servers().is_active(from) && (before != after || !stopped.is_empty()) {
            self.show_accounts(cx);
        }
        if !stopped.is_empty() {
            let runs = stopped
                .into_iter()
                .map(|(thread, run)| claude_run(from, thread, run))
                .collect();
            let seen = self.limit_seen(from, cx);
            let stopped = self
                .claude
                .switching
                .runs_stopped(runs, seen, Timestamp::now());
            for line in &stopped.log {
                switch_log::write(line);
            }
            self.resume_claude_runs(stopped.resume, true);
            if let Some(late) = stopped.late {
                self.resume_late(late, cx);
            }
        }
        if first_look && local_server::is_loopback(from.origin()) {
            self.claude.to_restore.push(from.clone());
            self.restore_claude_wait(cx);
        }
        self.run_auto_switch(cx);
    }

    /// Makes the automatic switch tern owes, as [`AutoSwitching::decide`]
    /// decides it. Each decision goes to the switch log.
    fn run_auto_switch(&mut self, cx: &mut Context<Self>) {
        let prefs = prefs::get(cx);
        let rules = Rules {
            on: prefs.auto_switch_claude,
            return_to_higher: prefs.claude_return_to_higher,
        };
        let holding = self.claude_turns_holding();
        let unsettled = self.state.accounts_busy() || !self.state.saw_sign_in();
        let claude = &mut self.claude;
        let shown = (claude.switching.shown(), claude.running_notice.is_some());
        if holding.is_none() {
            claude.running_notice = None;
        }
        let decision = claude.switching.decide(Look {
            accounts: self.state.claude_accounts(),
            active: self.state.claude_signed_in(),
            unsettled,
            rules,
            holding: holding.as_deref(),
            now: Timestamp::now(),
        });
        for line in &decision.log {
            switch_log::write(line);
        }
        match decision.step {
            Step::Nothing => {}
            Step::Switch { to, resume, reason } => {
                let why = reason.into();
                self.ask_accounts(AccountAsk::Switch { to, resume, why }, cx);
            }
            Step::Resume(resume) => {
                let at = &tern_providers_view::text::t(cx).accounts;
                self.say((at.limit_reset)(!resume.is_empty()), cx);
                self.resume_claude_runs(resume, false);
            }
            Step::TellAllLimited(wake) => {
                let when = wake.map(|at| tern_core::timestamps::ahead_now(at, text::locale(cx)));
                let at = &tern_providers_view::text::t(cx).accounts;
                self.say((at.all_limited)(when.as_deref()), cx);
            }
        }
        self.tell_going_back(cx);
        self.wake_claude_on_reset(cx);
        let claude = &self.claude;
        if (claude.switching.shown(), claude.running_notice.is_some()) != shown {
            self.show_accounts(cx);
        }
    }

    /// Says in the sidebar that going back up the order waits for the
    /// Claude turns running, once for each wait, and takes it away when the
    /// wait ends, unless another notice took its place.
    fn tell_going_back(&mut self, cx: &mut Context<Self>) {
        let Some(Held { to, until }) = self.claude.switching.held().cloned() else {
            if let Some(told) = self.claude.going_back_notice.take() {
                self.unsay(&told, cx);
            }
            return;
        };
        let name = self.state.shown_account(&to);
        let when = tern_core::timestamps::ahead_now(until, text::locale(cx));
        let at = &tern_providers_view::text::t(cx).accounts;
        let notice: SharedString = (at.waiting_to_go_back)(&name.text, &when).into();
        if self.claude.going_back_notice.as_ref() == Some(&notice) {
            return;
        }
        self.say(notice_of(notice.to_string(), &name), cx);
        self.claude.going_back_notice = Some(notice);
    }

    /// With every account at its limit, looks again when the soonest one
    /// resets, and keeps tern out of App Nap until then, so the wait holds
    /// with tern in the background. With no reset known, the limits the
    /// servers read again bring the next look.
    fn wake_claude_on_reset(&mut self, cx: &mut Context<Self>) {
        let all_limited = self.claude.switching.all_limited();
        match (all_limited.is_some(), self.claude._awake.is_some()) {
            (true, false) => {
                self.claude._awake = Some(crate::app_nap::Awake::begin(
                    "Waiting for a Claude usage limit to reset",
                ));
            }
            (false, true) => self.claude._awake = None,
            _ => {}
        }
        let wake = all_limited.flatten();
        if self.claude._wake.as_ref().map(|(at, _)| *at) == wake {
            return;
        }
        self.claude._wake = wake.map(|at| {
            let wait = std::time::Duration::try_from(at.duration_since(Timestamp::now()))
                .unwrap_or_default();
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| this.run_auto_switch(cx));
            });
            (at, task)
        });
    }

    /// Shows the Claude accounts in the settings.
    pub fn open_claude_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some((page, _)) = &self.settings {
            page.update(cx, |page, cx| page.show_claude_accounts(window, cx));
        }
    }
}

/// A notice that names the account `name`.
fn notice_of(says: String, name: &ShownName) -> Notice {
    let email = name.email().map(str::to_owned);
    Notice { says, email }
}

/// `run` of `thread` on `server`, as `tern_providers` names it.
fn claude_run(server: &ServerKey, thread: ThreadId, run: RunId) -> Run {
    Run {
        server: server.origin().to_owned(),
        thread,
        run,
    }
}

fn workspace(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade())
}

/// Has the state do what the user asks of the accounts in the settings, the thread panel or
/// a thread.
fn ask_from_view(ask: AccountAsk, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.ask_accounts(ask, cx));
    }
}

/// Checks the limits of every Claude account not in use.
pub fn check_claude_accounts(cx: &mut App) {
    ask_from_view(AccountAsk::Check, cx);
}

/// Switches Claude to account `id`.
pub fn switch_claude_account(id: String, cx: &mut App) {
    let ask = AccountAsk::Switch {
        to: id,
        resume: Vec::new(),
        why: Why::Hand,
    };
    ask_from_view(ask, cx);
}

/// Adds a Claude account from the app.
pub fn add_claude_account(cx: &mut App) {
    ask_from_view(AccountAsk::Add, cx);
}

/// Signs in again to account `id`, kept as signed out, in a new folder.
pub fn sign_in_claude_again(id: String, cx: &mut App) {
    ask_from_view(AccountAsk::SignInAgain(id), cx);
}

/// Stops adding a Claude account.
pub fn cancel_adding_claude(cx: &mut App) {
    ask_from_view(AccountAsk::CancelAdding, cx);
}

/// Ends adding a Claude account with the user's answer.
pub fn finish_adding_claude(choice: Choice, cx: &mut App) {
    ask_from_view(AccountAsk::FinishAdding(choice), cx);
}

/// Moves account `id` to `slot` in the user's order.
pub fn move_claude_account(id: String, slot: usize, cx: &mut App) {
    ask_from_view(AccountAsk::Move { account: id, slot }, cx);
}

/// Names account `id`.
pub fn rename_claude_account(id: String, label: String, cx: &mut App) {
    ask_from_view(AccountAsk::Rename { account: id, label }, cx);
}

/// Forgets account `id`.
pub fn remove_claude_account(id: String, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| {
            let in_use = this.claude_run_left_on(&id);
            let ask = AccountAsk::Remove {
                account: id,
                in_use,
            };
            this.ask_accounts(ask, cx);
        });
    }
}

/// Shows the Claude accounts in the settings.
pub fn open_claude_accounts(window: &mut Window, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.open_claude_accounts(window, cx));
    }
}
