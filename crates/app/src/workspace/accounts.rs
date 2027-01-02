//! The Claude accounts tern keeps: what the state asks of the disk and of the servers for
//! them, what the user hears of them, and how the settings, the thread panel and a usage
//! limit notice reach them. When Claude switches between them and what goes on then is in
//! `crate::state` (docs/accounts.md).

use tern_core::{Job, dirs};
use tern_protocol::usage_limits::{CheckClaudeAccountInput, UsageLimits};

use tern_providers::claude_accounts::{Account, ShownName};
use tern_providers::claude_add::Choice;
use tern_providers::claude_auto_switch::Rules;
use tern_providers::claude_homes::Homes;
use tern_providers::claude_profiles as profiles;
use tern_providers::claude_sign_in;
use tern_providers::claude_switch_log as switch_log;
use tern_providers::claude_usage::{self, CheckFailure};
use tern_providers::usage_comparison::{self, Source};

use super::*;
use crate::claude_accounts::{self as store, AccountError};
use crate::state::{
    AccountAsk, AccountChange, AccountEffect, AccountNews, AccountPrefs, AccountRequest, Notice,
    Reading, Save,
};
use tern_providers_view::host::AddShown;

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

/// What the user set that decides about the accounts.
pub(super) fn prefs_now(cx: &App) -> AccountPrefs {
    let prefs = prefs::get(cx);
    AccountPrefs {
        rules: Rules {
            on: prefs.auto_switch_claude,
            return_to_higher: prefs.claude_return_to_higher,
        },
        own_server: tern_connections_view::local::local_origin(cx),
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
    pub(crate) fn usage_comparison(&self) -> Vec<Source> {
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
            .and_then(|(key, server)| self.state.shared_claude(key, server));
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
                this.take(input(AccountChange::Loaded(list)), cx);
            });
        })
        .detach();
    }

    /// Shows the accounts where the settings, the thread panel and the
    /// thread read them.
    pub(super) fn show_accounts(&mut self, cx: &mut Context<Self>) {
        let terminals = &self.stage.terminals.setup;
        let terminal = self.state.adding_terminal();
        let terminal = terminal.and_then(|id| terminals.view(id));
        let adding = self.state.shown_adding().map(|adding| AddShown {
            adding,
            terminal: terminal.map(|view| view.clone().into()),
        });
        let accounts = self.state.shown_accounts();
        self.stage.pages.providers.update(cx, |content, cx| {
            content.show_adding(adding, cx);
            content.show_accounts(accounts, cx);
        });
        cx.notify();
    }

    /// Does what of the accounts the state wants done once.
    pub(super) fn account_effect(&mut self, effect: AccountEffect, cx: &mut Context<Self>) {
        match effect {
            AccountEffect::Log(line) => switch_log::write(&line),
            AccountEffect::Tell(news) => self.tell_of_accounts(&news, cx),
        }
    }

    fn tell_of_accounts(&mut self, news: &AccountNews, cx: &mut Context<Self>) {
        let at = &tern_providers_view::text::t(cx).accounts;
        let notice = match news {
            AccountNews::SignInAgain => at.sign_in_again_notice.into(),
            AccountNews::SwitchedResuming(to) => notice_of((at.switched_resuming)(&to.text), to),
            AccountNews::Switched(to) => notice_of((at.switched)(&to.text), to),
            AccountNews::WentBack(to) => notice_of((at.went_back)(&to.text), to),
            AccountNews::SwitchedWhileRunning(to) => {
                notice_of((at.switched_while_running)(&to.text), to)
            }
            AccountNews::LimitReset { resumes } => (at.limit_reset)(*resumes).into(),
            AccountNews::AllLimited(until) => {
                let locale = text::locale(cx);
                let when = until.map(|at| tern_core::timestamps::ahead_now(at, locale));
                (at.all_limited)(when.as_deref()).into()
            }
        };
        self.say(notice, cx);
    }

    /// Has the footer say that Claude goes back to an account up the order once the turns
    /// running end, in the words of today, for as long as it waits for that.
    pub(super) fn tell_going_back(&mut self, cx: &mut Context<Self>) {
        let notice = self.state.going_back().map(|(name, until)| {
            let when = tern_core::timestamps::ahead_now(until, text::locale(cx));
            let at = &tern_providers_view::text::t(cx).accounts;
            notice_of((at.waiting_to_go_back)(&name.text, &when), &name)
        });
        if notice.as_ref() != self.state.said_going_back() {
            self.take(input(AccountChange::GoingBackWorded(notice)), cx);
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

    /// Has the state do what the user asks of the accounts.
    fn ask_accounts(&mut self, ask: AccountAsk, cx: &mut Context<Self>) {
        self.take(input(AccountChange::Asked(ask)), cx);
    }

    /// Shows the Claude accounts in the settings.
    pub fn open_claude_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some(page) = self.stage.pages.settings() {
            page.update(cx, |page, cx| page.show_claude_accounts(window, cx));
        }
    }
}

/// A notice that names the account `name`.
fn notice_of(says: String, name: &ShownName) -> Notice {
    let email = name.email().map(str::to_owned);
    Notice { says, email }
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
    ask_from_view(AccountAsk::Switch(id), cx);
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
    ask_from_view(AccountAsk::Remove(id), cx);
}

/// Shows the Claude accounts in the settings.
pub fn open_claude_accounts(window: &mut Window, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.open_claude_accounts(window, cx));
    }
}
