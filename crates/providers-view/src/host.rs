//! What the providers views read from the app and ask of it: the active
//! server's providers and their setup, the Claude accounts and adding one.
//! The app sets [`ProvidersShown`], [`ClaudeAddShown`],
//! [`ClaudeInstallShown`] and [`AccountsShown`] as they change and puts its
//! functions in [`Host`].

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::{AnyView, App, Global, Window};
use jiff::Timestamp;
use tern_backend::SetupCall;
use tern_protocol::ids::RunId;
use tern_protocol::provider_setup::{
    AuthMethod, AuthSelectAccountInput, AuthState, InstallState, SavedAccount,
};
use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::RefreshProvidersInput;
use tern_providers::claude_accounts::{
    self as logic, Account, AccountError, Accounts, Offer, ShownName,
};
use tern_providers::claude_add::{Choice, Phase};
use tern_providers::claude_switch::{self as switching, Mode, Reason};
use tern_providers::claude_usage::Checks;
use tern_providers::shell::Shell;
use tokio::sync::oneshot;

/// Where a provider instance's setup through the server is, once the server
/// said.
#[derive(Debug, Clone, Default)]
pub struct SetupState {
    pub auth: Option<AuthState>,
    pub install: Option<InstallState>,
}

/// The active server's providers, as the AI services settings show them.
#[derive(Debug, Clone, Default)]
pub struct ProvidersState {
    pub session: Option<tern_backend::Session>,
    pub scope: AccountScope,
    /// The server key, independent of its editable display name.
    pub origin: String,
    /// Whether the server is connected, so a change can reach it.
    pub connected: bool,
    /// Whether the server runs on this Mac, so tern can run a provider's own
    /// sign-in here.
    pub local: bool,
    /// What the sidebar calls the server, `None` when it runs on this Mac.
    pub server_name: Option<String>,
    /// `None` until the server lists them.
    pub providers: Option<Vec<ServerProvider>>,
    /// Each provider instance's saved settings, by instance id.
    pub saved: serde_json::Map<String, serde_json::Value>,
    /// By instance id.
    pub setup: HashMap<String, SetupState>,
    /// The instances a card's refresh is checking now, until the server
    /// answers.
    pub refreshing: std::collections::HashSet<String>,
    /// The command that installs Claude Code on the server's system.
    pub claude_install_command: String,
    /// What a command the user is told to run is written for.
    pub shell: Shell,
}

impl ProvidersState {
    pub fn removes_google_profile(&self, instance: &str) -> bool {
        let mode = self
            .providers
            .as_deref()
            .unwrap_or_default()
            .iter()
            .find(|provider| provider.instance_id == instance)
            .and_then(|provider| provider.setup_mode.as_deref())
            .unwrap_or(if self.local { "existing" } else { "managed" });
        tern_providers::accounts::removes_google_profile(
            instance,
            self.saved.get(instance),
            Some(mode),
        )
    }
}

/// The active server's providers, where the settings page reads them. `None`
/// with no server.
#[derive(Default)]
pub struct ProvidersShown(pub Option<ProvidersState>);

impl Global for ProvidersShown {}

/// A dialog may outlive Settings. Keep its connection and the incarnation
/// of the selected row, including across a removal followed by a re-add.
#[derive(Debug, Clone, Default)]
pub struct AccountScope {
    connection: Rc<()>,
    rows: HashMap<String, Rc<()>>,
}

impl ProvidersShown {
    pub fn publish(mut state: ProvidersState, cx: &mut App) {
        state.scope = AccountScope::default();
        let previous = cx
            .try_global::<Self>()
            .and_then(|shown| shown.0.as_ref())
            .filter(|old| {
                old.connected
                    && state.connected
                    && old.providers.is_some()
                    && state.providers.is_some()
                    && old.origin == state.origin
                    && match (&old.session, &state.session) {
                        (Some(a), Some(b)) => a.same_connection(b),
                        (None, None) => true, // View examples without a backend.
                        _ => false,
                    }
            });
        if let Some(old) = previous {
            state.scope.connection = old.scope.connection.clone();
        }
        let providers = state.providers.as_deref().unwrap_or_default();
        for id in state
            .saved
            .keys()
            .chain(providers.iter().map(|p| &p.instance_id))
        {
            let row = previous
                .filter(|old| {
                    old.saved.get(id) == state.saved.get(id)
                        && driver(old, id) == driver(&state, id)
                })
                .and_then(|old| old.scope.rows.get(id))
                .cloned()
                .unwrap_or_default();
            state.scope.rows.insert(id.clone(), row);
        }
        cx.set_global(Self(Some(state)));
    }
}

fn driver<'a>(state: &'a ProvidersState, id: &str) -> Option<&'a Option<String>> {
    state
        .providers
        .as_ref()?
        .iter()
        .find(|p| p.instance_id == id)
        .map(|p| &p.driver)
}

#[derive(Clone)]
pub struct AccountServer {
    local_only: bool,
    connection: Rc<()>,
    row: Option<(String, Option<Rc<()>>)>,
    pub(crate) method: Option<AuthMethod>,
    pub(crate) sign_out: Option<tern_protocol::server::ProviderAuth>,
}

impl AccountServer {
    pub(crate) fn new(state: &ProvidersState, instance: Option<&str>) -> Self {
        Self {
            local_only: false,
            connection: state.scope.connection.clone(),
            method: None,
            sign_out: None,
            row: instance.map(|id| (id.to_owned(), state.scope.rows.get(id).cloned())),
        }
    }

    /// A local command must never follow a switch to a remote server.
    pub(crate) fn local_agent(state: &ProvidersState, id: Option<&str>) -> Self {
        Self {
            local_only: true,
            ..Self::new(state, id)
        }
    }

    pub fn current<'a>(&self, cx: &'a App) -> Option<&'a ProvidersState> {
        let state = cx.try_global::<ProvidersShown>()?.0.as_ref()?;
        if (self.local_only && !state.local)
            || !state.connected
            || state.providers.is_none()
            || !Rc::ptr_eq(&self.connection, &state.scope.connection)
            || state.session.as_ref().is_some_and(|s| !s.is_connected())
        {
            return None;
        }
        if let Some((id, row)) = &self.row {
            if let Some(auth) = &self.sign_out
                && state
                    .providers
                    .as_ref()?
                    .iter()
                    .find(|p| p.instance_id == *id)
                    .and_then(|p| p.auth.as_ref())
                    != Some(auth)
            {
                return None;
            }
            if let Some(method) = &self.method
                && !state
                    .setup
                    .get(id)
                    .and_then(|setup| setup.auth.as_ref())
                    .and_then(|auth| auth.methods.as_ref())
                    .is_some_and(|methods| methods.contains(method))
            {
                return None;
            }
            match (row, state.scope.rows.get(id)) {
                (Some(a), Some(b)) if Rc::ptr_eq(a, b) => (),
                (None, None) => (),
                _ => return None,
            }
        }
        Some(state)
    }

    /// Recheck the exact row before dispatch and after the settings read.
    /// A successful switch itself changes the row, so replies use current().
    pub fn permits(&self, request: &AccountRequest, cx: &App) -> bool {
        let Some(state) = self.current(cx) else {
            return false;
        };
        let AccountRequest::Select(input, account) = request else {
            return true;
        };
        let Some((id, _)) = &self.row else {
            return false;
        };
        id == &input.instance_id
            && account.method_id == input.method_id
            && account.can_select
            && !account.active
            && state
                .setup
                .get(id)
                .and_then(|setup| setup.auth.as_ref())
                .is_some_and(|auth| {
                    auth.instance_id == *id
                        && !auth.phase.is_active()
                        && auth
                            .accounts
                            .as_ref()
                            .is_some_and(|list| list.contains(account))
                })
    }

    pub(crate) fn send(&self, action: AccountRequest, cx: &mut App) -> Option<SetupAnswer> {
        if !self.permits(&action, cx) {
            return None;
        }
        (host(cx)?.account_request)(self.clone(), action, cx)
    }
}

pub enum AccountRequest {
    Add(String, serde_json::Value),
    Update(String, serde_json::Value),
    Remove(String),
    Setup(SetupCall),
    Select(AuthSelectAccountInput, SavedAccount),
}

/// Adding a Claude account, where Claude Code's card reads it.
#[derive(Clone, Default)]
pub struct ClaudeAddShown(pub Option<AddShown>);

impl Global for ClaudeAddShown {}

#[derive(Clone)]
pub struct AddShown {
    pub phase: Phase,
    /// The terminal the sign-in runs in.
    pub terminal: Option<AnyView>,
    /// The name of the account the user is signing in to again, when they
    /// asked to.
    pub again: Option<ShownName>,
    /// The name of the account Claude runs with.
    pub active: Option<ShownName>,
    /// The name of the account added, once the folder names it.
    pub added: Option<ShownName>,
    /// Whether the finish asks to switch to the account added.
    pub can_switch: bool,
}

/// Installing Claude Code, where its card reads it.
#[derive(Clone, Default)]
pub struct ClaudeInstallShown(pub Option<InstallShown>);

impl Global for ClaudeInstallShown {}

#[derive(Clone)]
pub struct InstallShown {
    pub phase: tern_providers::claude_install::Phase,
    /// The terminal the installer runs in.
    pub terminal: Option<AnyView>,
}

/// The accounts, where the settings, the thread panel and the thread read
/// them.
#[derive(Debug, Clone, Default)]
pub struct AccountsShown {
    pub accounts: Vec<Account>,
    /// The local store has yet to return its first list.
    pub loading: bool,
    /// The account Claude runs with: the one the folder in use is signed
    /// in to.
    pub signed_in: Option<String>,
    /// Whether the active server runs on this Mac.
    pub local: bool,
    pub busy: bool,
    pub error: Option<AccountError>,
    /// The active server's Claude runs a usage limit stopped, whose notices
    /// offer a switch.
    pub limited_runs: std::collections::HashSet<RunId>,
    /// Going back up the order, or moving on before the warning, waiting
    /// for Claude turns to end: the account it switches to, when it
    /// switches anyway, and which of the two it is.
    pub waiting: Option<(ShownName, Timestamp, Reason)>,
    /// Every account is at its limit, with when tern carries on if an
    /// account says when it resets.
    pub all_limited: Option<Option<Timestamp>>,
    /// The account the user switched to while Claude turns ran, until they
    /// end.
    pub running_notice: Option<ShownName>,
    /// Checking the limits of the accounts not in use, and why a check
    /// failed.
    pub checks: Checks,
}

impl Global for AccountsShown {}

impl AccountsShown {
    /// What to offer about a Claude limit on the active server.
    pub fn offer(&self) -> Offer {
        let accounts = Accounts {
            accounts: self.accounts.clone(),
            ..Accounts::default()
        };
        logic::offer(self.local, &accounts, self.signed_in.as_deref())
    }

    /// The accounts Claude can switch to other than the one in use, the one
    /// `mode` picks first, then the user's order.
    pub fn others(&self, mode: Mode) -> Vec<&Account> {
        switching::others(
            &self.accounts,
            self.signed_in.as_deref(),
            Timestamp::now(),
            mode,
        )
        .into_iter()
        .filter(|account| account.signed_in())
        .collect()
    }
}

/// The server's answer to a setup step: done, or why it failed.
pub type SetupAnswer = oneshot::Receiver<Result<(), String>>;

/// How the providers views reach the active server and the Claude
/// accounts, which the app puts in place.
#[derive(Clone, Copy)]
pub struct Host {
    /// Saves one provider instance's settings, whole, on the active server.
    pub save_provider_instance: fn(&str, serde_json::Value, &App),
    pub account_request: fn(AccountServer, AccountRequest, &mut App) -> Option<SetupAnswer>,
    /// Takes a step of setting a provider up on the active server. `None`
    /// when there is no server to send it to.
    pub provider_setup: fn(SetupCall, &App) -> Option<SetupAnswer>,
    /// Asks the active server to check a provider instance again, as its
    /// card's refresh asks, and notes it in [`ProvidersState::refreshing`]
    /// until the server answers.
    pub refresh_provider: fn(String, RefreshProvidersInput, &mut App),
    /// Checks the limits of every Claude account not in use, each once, and
    /// notes it in [`AccountsShown::checks`].
    pub check_claude_accounts: fn(&mut App),
    /// Switches Claude to an account.
    pub switch_claude_account: fn(String, &mut App),
    /// Adds a Claude account from the app.
    pub add_claude_account: fn(&mut App),
    /// Stops adding a Claude account.
    pub cancel_adding_claude: fn(&mut App),
    /// Ends adding a Claude account with the user's answer.
    pub finish_adding_claude: fn(Choice, &mut App),
    /// Moves an account to a slot in the user's order
    /// ([`switching::move_account`]).
    pub move_claude_account: fn(String, usize, &mut App),
    /// Names an account.
    pub rename_claude_account: fn(String, String, &mut App),
    /// Forgets an account.
    pub remove_claude_account: fn(String, &mut App),
    /// Shows the Claude accounts in the settings.
    pub open_claude_accounts: fn(&mut Window, &mut App),
    /// Signs in again to an account kept as signed out, in a new folder.
    pub sign_in_claude_again: fn(String, &mut App),
    /// Runs Anthropic's installer for Claude Code in a terminal on the
    /// active server, or again after it found nothing.
    pub install_claude_code: fn(&mut App),
    /// Asks the server to look for the installed Claude Code again.
    pub check_claude_install: fn(&mut App),
    /// Stops installing Claude Code and closes its terminal.
    pub cancel_claude_install: fn(&mut App),
}

impl Global for Host {}

fn host(cx: &App) -> Option<Host> {
    cx.try_global::<Host>().copied()
}

/// Saves one provider instance's settings, whole, on the active server.
pub fn save_provider_instance(instance: &str, settings: serde_json::Value, cx: &App) {
    if let Some(host) = host(cx) {
        (host.save_provider_instance)(instance, settings, cx);
    }
}

/// Takes a step of setting a provider up on the active server. `None` when
/// there is no server to send it to.
pub fn provider_setup(call: SetupCall, cx: &App) -> Option<SetupAnswer> {
    (host(cx)?.provider_setup)(call, cx)
}

/// Asks the active server to check provider instance `instance` again with
/// `input`, as its card's refresh asks.
pub fn refresh_provider(instance: String, input: RefreshProvidersInput, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.refresh_provider)(instance, input, cx);
    }
}

/// Checks the limits of every Claude account not in use.
pub fn check_claude_accounts(cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.check_claude_accounts)(cx);
    }
}

/// Signs the Claude Code CLI in to account `id`.
pub fn switch_claude_account(id: String, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.switch_claude_account)(id, cx);
    }
}

/// Adds a Claude account from the app.
pub fn add_claude_account(cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.add_claude_account)(cx);
    }
}

/// Stops adding a Claude account.
pub fn cancel_adding_claude(cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.cancel_adding_claude)(cx);
    }
}

/// Ends adding a Claude account with the user's answer.
pub fn finish_adding_claude(choice: Choice, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.finish_adding_claude)(choice, cx);
    }
}

/// Adding a Claude account, as the workspace last showed it.
pub fn claude_add_shown(cx: &App) -> Option<AddShown> {
    cx.try_global::<ClaudeAddShown>()
        .and_then(|shown| shown.0.clone())
}

/// Moves account `id` to `slot` in the user's order, the gap before the
/// account at that index.
pub fn move_claude_account(id: String, slot: usize, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.move_claude_account)(id, slot, cx);
    }
}

/// Names account `id`.
pub fn rename_claude_account(id: String, label: String, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.rename_claude_account)(id, label, cx);
    }
}

/// Forgets account `id`.
pub fn remove_claude_account(id: String, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.remove_claude_account)(id, cx);
    }
}

/// Shows the Claude accounts in the settings.
pub fn open_claude_accounts(window: &mut Window, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.open_claude_accounts)(window, cx);
    }
}

/// Signs in again to account `id`, kept as signed out, in a new folder.
pub fn sign_in_claude_again(id: String, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.sign_in_claude_again)(id, cx);
    }
}

/// The accounts, as the workspace last showed them.
pub fn accounts_shown(cx: &App) -> AccountsShown {
    cx.try_global::<AccountsShown>()
        .cloned()
        .unwrap_or_default()
}

/// Installs Claude Code on the active server.
pub fn install_claude_code(cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.install_claude_code)(cx);
    }
}

/// Looks for the installed Claude Code again.
pub fn check_claude_install(cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.check_claude_install)(cx);
    }
}

/// Stops installing Claude Code.
pub fn cancel_claude_install(cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.cancel_claude_install)(cx);
    }
}

/// Installing Claude Code, as the workspace last showed it.
pub fn claude_install_shown(cx: &App) -> Option<InstallShown> {
    cx.try_global::<ClaudeInstallShown>()
        .and_then(|shown| shown.0.clone())
}
