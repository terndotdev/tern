//! The Claude accounts tern keeps, as the settings, the thread panel and a
//! usage limit notice reach them, and switching on a limit by itself. What
//! to switch to and when is decided in `tern_providers::claude_accounts` and
//! `tern_providers::claude_switch`.

use std::collections::{HashMap, HashSet};

use std::path::PathBuf;
use tern_protocol::ids::RunId;
use tern_protocol::server::{AuthStatus, ServerProvider};
use tern_protocol::usage_limits::{CheckClaudeAccountInput, CheckedClaudeAccount, UsageLimits};

use tern_providers::claude_accounts::{
    self as logic, Account, Accounts, AutoSwitch, Home, Identity, LimitedRuns, ShownName,
};
use tern_providers::claude_add::{self as add, AddClaude, Choice, Phase};
use tern_providers::claude_folders as folders;
use tern_providers::claude_sign_in;
use tern_providers::claude_switch::{
    self as switching, Ahead, Mode, Next, Pending, Reason, ReturnToHigher, Situation,
};
use tern_providers::claude_usage::{CheckFailure, Checks};
use tern_providers::claude_warning as warning;
use tern_providers::provider_settings::{self, Service};
use tern_providers::usage_comparison::{self, Source};
use tern_providers::usage_limits;

use super::*;
use crate::claude_accounts::{self as store, AccountError};
use crate::claude_profiles as profiles;
use crate::claude_switch_log as switch_log;
use tern_providers_view::host::{AccountsShown, AddShown, ClaudeAddShown};
use tern_terminal_view::{TerminalEvent, TerminalView};

/// How long tern waits after a new folder names its account before keeping
/// it, so Claude Code has finished writing its sign-in there.
const KEEP_ADDED_AFTER: std::time::Duration = std::time::Duration::from_secs(2);
/// How long tern waits after ending the sign-in before reading the folder,
/// so a sign-in that was finishing has finished.
const SETTLE_AFTER_CANCEL: std::time::Duration = std::time::Duration::from_millis(500);
/// How long tern takes the home it wrote as the one in use before the
/// server's settings show it, after which the server's settings win.
const HOME_WRITTEN_FOR: jiff::SignedDuration = jiff::SignedDuration::from_secs(30);

/// The driver of Claude Code providers.
pub(super) const CLAUDE: &str = "claudeAgent";

type ClaudeRun = (ServerKey, ThreadId, RunId);

struct LimitSwitch {
    at: Timestamp,
    /// For a manual switch, only runs already under way can stop on the old account.
    /// An automatic switch already knows the old account was at its limit.
    manual_running: Option<HashSet<ClaudeRun>>,
}

/// What the workspace keeps of the accounts.
#[derive(Default)]
pub(super) struct ClaudeAccounts {
    /// The accounts kept, once read.
    list: Option<Accounts>,
    /// The account Claude runs with: the one the folder in use is signed in
    /// to, as the sign-in watch last saw.
    signed_in: Option<String>,
    /// Whether the watch looked yet.
    watched: bool,
    /// The home tern wrote to the Claude instances on this Mac for a switch
    /// ("" for the default home's), and when, until their settings show it.
    home_written: Option<(String, Timestamp)>,
    /// A step on its way, which the controls wait for.
    busy: bool,
    error: Option<AccountError>,
    auto: AutoSwitch,
    /// An automatic switch owed, with the runs to resume after it.
    pending: Pending<ClaudeRun>,
    /// Going back up the order, or moving on before the warning, waiting
    /// for the Claude turns running: the account it switches to, when it
    /// switches anyway, and which of the two it is.
    going_back: Option<(String, Timestamp, Reason)>,
    /// When the user last picked an account, by hand here or with the CLI,
    /// which tern does not move on from before the warning for an hour.
    hand_picked: Option<Timestamp>,
    /// The sidebar notice that says so, to take away when the wait ends.
    going_back_notice: Option<SharedString>,
    /// The switch that may still have turns stopping on the old credential.
    left_limit: Option<LimitSwitch>,
    /// The runs that were under way when Claude left an account, with that
    /// account: each finishes there, so a limit that stops one is not the
    /// account's in use, and the account's folder stays until it ends.
    left_running: HashMap<ClaudeRun, String>,
    /// The last line of each kind the switch log holds, written again only
    /// when it changes.
    logged: HashMap<&'static str, String>,
    /// Going back up the order once a higher account's limit resets.
    back: ReturnToHigher,
    /// The account the user switched to while Claude turns ran, which they
    /// pick up from their next request, until those turns end.
    running_notice: Option<ShownName>,
    /// When tern last said it carries on with every account at its limit,
    /// so it says it once.
    told_all_limited: Option<Option<Timestamp>>,
    /// Since when every account was at its limit when tern last closed, as
    /// the accounts were saved, until the wait is taken back or over.
    restored: Option<Timestamp>,
    /// The servers on this Mac whose first look at their threads came, whose
    /// runs a limit stopped wait again when tern closed waiting.
    to_restore: Vec<ServerKey>,
    /// Looking again when the soonest account resets, with every account at
    /// its limit.
    _wake: Option<(Timestamp, Task<()>)>,
    /// Out of App Nap while every account is at its limit.
    _awake: Option<crate::app_nap::Awake>,
    _resume: Option<Task<()>>,
    /// Adding an account from the app, while it lasts.
    adding: Option<Adding>,
    /// Checking the limits of the accounts not in use.
    checks: Checks,
}

/// Adding a Claude account from the app: the decisions, the terminal on the
/// server that runs `claude auth login`, and the look at the new folder.
struct Adding {
    flow: AddClaude,
    terminal: Option<AddTerminal>,
    _watch: Option<Task<()>>,
}

struct AddTerminal {
    server: ServerKey,
    id: String,
    view: Entity<TerminalView>,
    _events: Subscription,
}

/// What [`Workspace::run_auto_switch`] decided.
enum Decided {
    /// Switch to the account, resume the runs, why, and whether it gave up
    /// waiting for the turns running.
    Switch(String, Vec<ClaudeRun>, Reason, bool),
    /// Resume the runs on the account in use.
    Resume(Vec<ClaudeRun>),
    /// Every account is at its limit, with when tern looks again.
    Wait(Option<Timestamp>),
    /// Going back, or moving on, to the account waits for the turns
    /// running, until then.
    Hold(String, Timestamp, Reason),
}

/// Why tern switches accounts, which says what the notice tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    /// The user picked the account.
    Hand,
    /// The account choice or rollback at the end of the add-account flow.
    AfterAdding,
    /// The account in use hit its limit.
    Limit,
    /// A higher account's limit reset.
    Back,
    /// The account in use reached its threshold before the warning.
    Ahead,
}

impl From<Reason> for Why {
    fn from(reason: Reason) -> Self {
        match reason {
            Reason::Limit => Why::Limit,
            Reason::Back => Why::Back,
            Reason::Ahead => Why::Ahead,
        }
    }
}

/// Which window of the account in use reached which threshold, as the
/// switch log says a state that lasts.
/// Which window reached its threshold, as a state the log writes once: the
/// threshold itself moves with the margin, so the switch says it instead.
fn reached(past: &warning::Past) -> String {
    format!("its {} window reached its threshold", past.kind)
}

/// Whether `thread` runs on a Claude provider of `config`.
fn is_claude(thread: &ThreadShell, config: Option<&ServerConfig>) -> bool {
    config
        .and_then(|config| claude_provider(thread, config))
        .is_some()
}

fn claude_provider<'a>(
    thread: &ThreadShell,
    config: &'a ServerConfig,
) -> Option<&'a ServerProvider> {
    let instance = thread
        .provider_instance_id
        .as_deref()
        .or_else(|| thread.model_selection.0.get("instanceId")?.as_str())?;
    provider_settings::provider(&config.providers, instance)
        .filter(|provider| provider.driver.as_deref() == Some(CLAUDE))
}

/// Where the Claude homes are on this Mac: the user's home folder, the
/// folder of tern's account folders, and the home the user set for the
/// default account, `None` for Claude Code's own.
#[derive(Debug, Clone, Default)]
pub(super) struct Homes {
    home: PathBuf,
    profiles: Option<PathBuf>,
    default_home: Option<String>,
}

impl Homes {
    fn here(list: Option<&Accounts>) -> Self {
        Self {
            home: std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default(),
            profiles: profiles::profiles_dir(),
            default_home: list.and_then(|list| list.default_home.clone()),
        }
    }

    /// The account folder `home_path` names, when it names one tern made.
    fn profile(&self, home_path: &str) -> Option<String> {
        folders::profile_of(home_path, &self.home, self.profiles.as_deref()?)
    }

    /// Whether a Claude instance saved as `saved` runs in the accounts'
    /// homes, so switching moves it: in the default home, as the user set
    /// it, or in a folder tern made. An instance with a home of its own, or
    /// one its environment sets, keeps it.
    fn follows(&self, saved: Option<&serde_json::Value>) -> bool {
        let environment = saved.is_some_and(|saved| {
            saved["environment"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|variable| {
                    matches!(
                        variable["name"].as_str(),
                        Some("HOME" | "CLAUDE_CONFIG_DIR" | "CLAUDE_SECURESTORAGE_CONFIG_DIR")
                    )
                })
        });
        if environment {
            return false;
        }
        match provider_settings::home_path(saved) {
            None => self.default_home.is_none(),
            Some(path) => {
                self.profile(&path).is_some()
                    || self.default_home.as_deref().map(str::trim) == Some(path.as_str())
            }
        }
    }

    /// The default home's folder, which account folders share from.
    fn default_dir(&self) -> PathBuf {
        let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR");
        folders::default_home(
            &self.home,
            self.default_home.as_deref(),
            config_dir.as_deref(),
        )
    }

    /// The default home's `.claude.json`.
    fn default_config(&self) -> PathBuf {
        let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR");
        folders::default_config(
            &self.home,
            self.default_home.as_deref(),
            config_dir.as_deref(),
        )
    }

    /// The `.claude.json` Claude runs with when the instance's home is
    /// `home_path`.
    fn config_for(&self, home_path: Option<&str>) -> PathBuf {
        match home_path.map(str::trim).filter(|path| !path.is_empty()) {
            None => {
                let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR");
                claude_sign_in::config_path(&self.home, config_dir.as_deref())
            }
            Some(path) => folders::expand(path, &self.home).join(".claude.json"),
        }
    }

    /// The home to write for an account in `home`.
    fn home_path(&self, home: &Home) -> Result<Option<String>, AccountError> {
        match home {
            Home::Default => Ok(self.default_home.clone()),
            Home::Profile { folder } => Ok(Some(
                profiles::profile_path(folder)?
                    .to_string_lossy()
                    .into_owned(),
            )),
            Home::SignedOut => Err(AccountError::NeedsSignIn),
        }
    }
}

/// The config files the sign-in watch reads: the folder Claude runs with,
/// and the default home.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Watched {
    pub in_use: PathBuf,
    pub default: PathBuf,
}

/// Whether this Claude instance runs in the accounts' homes, so a switch
/// moves it.
fn shares_claude_sign_in(
    thread: &ThreadShell,
    config: Option<&ServerConfig>,
    homes: &Homes,
) -> bool {
    let Some(config) = config else {
        return false;
    };
    let Some(provider) = claude_provider(thread, config) else {
        return false;
    };
    uses_shared_claude_sign_in(provider, config, homes)
}

fn uses_shared_claude_sign_in(
    provider: &ServerProvider,
    config: &ServerConfig,
    homes: &Homes,
) -> bool {
    let saved = config
        .settings
        .provider_instances
        .get(&provider.instance_id);
    homes.follows(saved)
        && !matches!(
            provider.auth.as_ref().and_then(|auth| auth.kind.as_deref()),
            Some("apiKey" | "bedrock" | "customEndpoint")
        )
}

/// The Claude instance whose settings the accounts are checked with: one that
/// runs in the accounts' homes, the original first.
fn checking_instance(config: &ServerConfig, homes: &Homes) -> Option<String> {
    let checks = |provider: &&ServerProvider| {
        let saved = config
            .settings
            .provider_instances
            .get(&provider.instance_id);
        provider.driver.as_deref() == Some(CLAUDE) && provider.enabled && homes.follows(saved)
    };
    provider_settings::provider(&config.providers, Service::Claude.default_instance())
        .filter(checks)
        .or_else(|| config.providers.iter().find(checks))
        .map(|provider| provider.instance_id.clone())
}

/// What the server's `answer` about `account` says, or why its limits were
/// not read. Limits of another account are not this one's.
fn checked_limits(
    account: &Account,
    answer: CheckedClaudeAccount,
) -> Result<UsageLimits, CheckFailure> {
    if let Some(failure) = answer.failure {
        return Err(failure.into());
    }
    let other = |email: &String| {
        (account.email.as_ref()).is_some_and(|kept| !kept.eq_ignore_ascii_case(email))
    };
    if answer.email.as_ref().is_some_and(other) {
        return Err(CheckFailure::SignedOut);
    }
    answer.limits.ok_or(CheckFailure::Unavailable)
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
    let limits = checked_limits(&account, answer)?;
    named()?;
    Ok(limits)
}

// The tests switch between account folders, which share through links, with
// a fake `claude` that is a shell script; Windows has neither yet (#1219).
#[cfg(test)]
#[cfg(unix)]
mod tests;

/// The Claude providers of `config` that sent limits.
fn claude_limits(config: &ServerConfig) -> impl Iterator<Item = &ServerProvider> {
    config.providers.iter().filter(|provider| {
        provider.driver.as_deref() == Some(CLAUDE) && provider.usage_limits.is_some()
    })
}

impl Workspace {
    /// Binds an instance to a saved account only when the app's own server
    /// reports that account's email for the shared Claude sign-in.
    fn shared_claude_for_comparison<'a>(
        &self,
        key: &ServerKey,
        server: &'a Server,
        cx: &App,
    ) -> Option<&'a ServerProvider> {
        if key.origin() != tern_connections_view::local::local_origin(cx) {
            return None;
        }
        let id = self.claude.signed_in.as_deref()?;
        let list = self.claude.list.as_ref()?;
        let email = list.get(id)?.email.as_deref()?;
        if list.accounts.iter().any(|account| {
            account.id != id
                && account
                    .email
                    .as_deref()
                    .is_some_and(|other| other.eq_ignore_ascii_case(email))
        }) {
            return None;
        }
        let config = server.config.as_ref()?;
        let instance = Service::Claude.default_instance();
        let provider = provider_settings::provider(&config.providers, instance)?;
        let auth = provider.auth.as_ref()?;
        (provider.enabled
            && provider.driver.as_deref() == Some(CLAUDE)
            && auth.status == AuthStatus::Authenticated
            && auth
                .email
                .as_deref()
                .is_some_and(|reported| reported.eq_ignore_ascii_case(email))
            && uses_shared_claude_sign_in(provider, config, &Homes::here(Some(list)))
            && server
                .usage_reports
                .get(instance)
                .is_none_or(|limits| self.claude.auto.fresh(&limits.checked_at)))
        .then_some(provider)
    }

    pub(crate) fn usage_comparison(&self, cx: &App) -> Vec<Source> {
        let active = self.servers.active();
        let config = active.and_then(|server| server.config.as_ref());
        let local = self
            .servers
            .active_key()
            .is_none_or(|key| local_server::is_loopback(key.origin()));
        let accounts = self
            .claude
            .list
            .as_ref()
            .filter(|_| local)
            .map_or(&[][..], |list| list.accounts.as_slice());
        let empty_saved = Default::default();
        let empty_reports = Default::default();
        let shared = self
            .servers
            .active_key()
            .zip(active)
            .and_then(|(key, server)| self.shared_claude_for_comparison(key, server, cx));
        usage_comparison::sources(
            config.map_or(&[], |config| &config.providers),
            config.map_or(&empty_saved, |config| &config.settings.provider_instances),
            active.map_or(&empty_reports, |server| &server.usage_reports),
            self.status() == Some(&ConnectionStatus::Connected),
            usage_comparison::Claude {
                accounts,
                active: self.claude.signed_in.as_deref(),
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
                let switchable = list.switchable();
                this.claude.back = ReturnToHigher::loaded(&switchable);
                // Read before limits come in over the saved ones.
                this.claude.restored = switching::waiting_when_saved(&switchable);
                this.claude.list = Some(list);
                this.restore_claude_wait(cx);
                this.record_shown_limits(cx);
                this.show_accounts(cx);
            });
        })
        .detach();
    }

    /// Shows the accounts where the settings, the thread panel and the
    /// thread read them.
    pub(super) fn show_accounts(&mut self, cx: &mut Context<Self>) {
        // With no server yet, the accounts are still this Mac's.
        let local = self
            .servers
            .active_key()
            .is_none_or(|key| local_server::is_loopback(key.origin()));
        let limited_runs = self
            .servers
            .active()
            .map(|server| server.limited_runs.runs().cloned().collect())
            .unwrap_or_default();
        let claude = &self.claude;
        let name = |id: &str| {
            claude
                .list
                .as_ref()
                .and_then(|list| list.get(id))
                .map(Account::shown_name)
        };
        let adding = claude.adding.as_ref().map(|adding| {
            let phase = adding.flow.phase().clone();
            AddShown {
                added: match &phase {
                    Phase::Keeping { added } | Phase::Finished { added } => name(added),
                    Phase::Preparing | Phase::SigningIn => None,
                },
                again: adding.flow.again().and_then(name),
                active: claude.signed_in.as_deref().and_then(name),
                can_switch: adding.flow.can_switch(claude.signed_in.as_deref()),
                terminal: adding
                    .terminal
                    .as_ref()
                    .map(|terminal| terminal.view.clone().into()),
                phase,
            }
        });
        cx.set_global(ClaudeAddShown(adding));
        cx.set_global(AccountsShown {
            loading: local && claude.list.is_none(),
            accounts: claude
                .list
                .as_ref()
                .map(|list| list.accounts.clone())
                .unwrap_or_default(),
            signed_in: claude.signed_in.clone(),
            local,
            busy: claude.busy,
            error: claude.error.clone(),
            limited_runs,
            waiting: claude
                .going_back
                .as_ref()
                .and_then(|(id, until, reason)| Some((name(id)?, *until, *reason))),
            all_limited: claude.pending.all_limited(),
            running_notice: claude.running_notice.clone(),
            checks: claude.checks.clone(),
        });
        cx.notify();
    }

    /// The home the default Claude instance is saved with on the first
    /// server on this Mac that sent its settings, `None` inside for its own.
    /// `None` when no server on this Mac has sent them.
    fn claude_server_home(&self) -> Option<Option<String>> {
        let config = self
            .servers
            .iter()
            .filter(|(key, _)| local_server::is_loopback(key.origin()))
            .find_map(|(_, server)| server.config.as_ref())?;
        Some(provider_settings::home_path(
            config
                .settings
                .provider_instances
                .get(Service::Claude.default_instance()),
        ))
    }

    /// The home Claude runs with on this Mac, `None` for the instance's
    /// own: the one tern wrote for a switch, until the server's settings
    /// show it, else the server's, else the one tern last saw.
    fn claude_home_in_use(&mut self) -> Option<String> {
        let server = self.claude_server_home();
        if let Some((written, at)) = &self.claude.home_written {
            let shown = server
                .as_ref()
                .is_some_and(|home| home.as_deref().unwrap_or("") == written);
            if !shown && Timestamp::now().duration_since(*at) < HOME_WRITTEN_FOR {
                return (!written.is_empty()).then(|| written.clone());
            }
            self.claude.home_written = None;
        }
        server.unwrap_or_else(|| {
            self.claude
                .list
                .as_ref()
                .and_then(|list| list.home_in_use.clone())
        })
    }

    /// The config files the sign-in watch reads now, once the accounts are
    /// read.
    pub(super) fn claude_watched(&mut self) -> Option<Watched> {
        self.claude.list.as_ref()?;
        let home_path = self.claude_home_in_use();
        let homes = Homes::here(self.claude.list.as_ref());
        Some(Watched {
            in_use: homes.config_for(home_path.as_deref()),
            default: homes.default_config(),
        })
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
            self.claude_default_signed_in(default.as_ref(), cx);
        }
        let claude = &mut self.claude;
        // A read started before the switch can reach the UI after it completes.
        if claude
            .left_limit
            .as_ref()
            .is_some_and(|switch| checked_at < switch.at)
        {
            return;
        }
        if !claude.watched || claude.signed_in != account {
            if claude.watched {
                // tern's own switches note the account before the watch.
                let name = account.as_deref().map(|id| {
                    claude
                        .list
                        .as_ref()
                        .and_then(|list| list.get(id))
                        .map_or_else(|| id.to_owned(), |kept| kept.name().to_owned())
                });
                switch_log::write(&match name {
                    Some(name) => format!("Claude signed in to {name} outside tern"),
                    None => "Claude signed out outside tern".to_owned(),
                });
                claude.auto.switched(Timestamp::now());
                claude.hand_picked = Some(Timestamp::now());
                claude.told_all_limited = None;
                // A limit owed was the account left's.
                claude.pending.clear();
                claude.restored = None;
                claude.left_limit = None;
                claude._resume = None;
            }
            claude.watched = true;
            if matches!(claude.error, Some(AccountError::SaveInterrupted)) {
                claude.error = None;
            }
            claude.signed_in = account;
            self.record_shown_limits(cx);
            self.show_accounts(cx);
        }
        // The watch looks every few seconds, which also catches the first
        // account's reset.
        self.run_auto_switch(cx);
    }

    /// Takes in the account the default home is signed in to, which is the
    /// default account, and the home the user set for the instance, which
    /// tern goes back to for it. Saves the list when either changed it.
    fn claude_default_signed_in(&mut self, default: Option<&Identity>, cx: &mut Context<Self>) {
        // A step on its way puts its own list back when it ends.
        if self.claude.busy {
            return;
        }
        let server_home = match self.claude.home_written {
            Some(_) => None,
            None => self.claude_server_home(),
        };
        let homes = Homes::here(None);
        let Some(list) = self.claude.list.as_mut() else {
            return;
        };
        let mut changed = list.default_signed_in(default);
        if let Some(home_path) = server_home {
            // The instance's home is the user's own unless it is a folder
            // tern made.
            if home_path
                .as_deref()
                .is_none_or(|path| homes.profile(path).is_none())
                && list.default_home != home_path
            {
                list.default_home.clone_from(&home_path);
                changed = true;
            }
            if list.home_in_use != home_path {
                list.home_in_use = home_path;
                changed = true;
            }
        }
        // The default account is known now, so those left need signing in to.
        let told = list.tell_sign_in_again;
        if list.take_sign_in_again() {
            let at = &tern_providers_view::text::t(cx).accounts;
            self.notice = Some(at.sign_in_again_notice.into());
            self.notice_email = None;
            cx.notify();
        }
        if changed || told {
            let list = list.clone();
            cx.background_spawn(async move {
                if let Err(error) = store::save(&list) {
                    switch_log::write(&format!("saving the accounts failed: {error:?}"));
                }
            })
            .detach();
            self.show_accounts(cx);
        }
    }

    /// Takes in the limits the servers show now, as when they arrive: the
    /// accounts or the sign-in may come after them.
    fn record_shown_limits(&mut self, cx: &mut Context<Self>) {
        let servers: Vec<ServerKey> = self.servers.keys().cloned().collect();
        for key in servers {
            self.claude_limits_arrived(&key, cx);
        }
    }

    /// Runs `step` on the accounts off the UI thread, then shows them.
    fn account_step<R: Send + 'static>(
        &mut self,
        step: impl FnOnce(&mut Accounts) -> Result<R, AccountError> + Send + 'static,
        then: impl FnOnce(&mut Self, R, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.claude.busy {
            return;
        }
        let Some(mut list) = self.claude.list.clone() else {
            return;
        };
        self.claude.busy = true;
        self.claude.error = None;
        self.show_accounts(cx);
        cx.spawn(async move |this, cx| {
            let (mut list, result) = cx
                .background_spawn(async move {
                    let result = step(&mut list);
                    (list, result)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.claude.busy = false;
                if let Some(current) = &this.claude.list {
                    for account in &mut list.accounts {
                        if let Some(prior) = current.get(&account.id) {
                            // Readings that came in while the step ran.
                            account.merge_limits(prior);
                            account.merge_comparison(prior);
                        }
                    }
                }
                this.claude.list = Some(list);
                match result {
                    Ok(value) => then(this, value, cx),
                    Err(error) => {
                        switch_log::write(&format!("an account step failed: {error:?}"));
                        this.claude.error = Some(error);
                    }
                }
                this.show_accounts(cx);
            });
        })
        .detach();
    }

    /// Runs `step` as [`Self::account_step`] does, once no other step is on
    /// its way, so it is never dropped.
    fn account_step_when_free<R: Send + 'static>(
        &mut self,
        step: impl FnOnce(&mut Accounts) -> Result<R, AccountError> + Send + 'static,
        then: impl FnOnce(&mut Self, R, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let mut waiting = Some((step, then));
        cx.spawn(async move |this, cx| {
            loop {
                let started = this
                    .update(cx, |this, cx| {
                        if this.claude.busy || this.claude.list.is_none() {
                            return false;
                        }
                        if let Some((step, then)) = waiting.take() {
                            this.account_step(step, then, cx);
                        }
                        true
                    })
                    .unwrap_or(true);
                if started {
                    break;
                }
                cx.background_executor().timer(SETTLE_AFTER_CANCEL).await;
            }
        })
        .detach();
    }

    /// The Claude Code binary of the default instance on the first server on
    /// this Mac: the one the user set, else the one the server found, else
    /// `claude` on their `PATH`.
    fn claude_binary(&self) -> String {
        self.servers
            .iter()
            .filter(|(key, _)| local_server::is_loopback(key.origin()))
            .find_map(|(_, server)| server.config.as_ref())
            .and_then(|config| {
                let instance = Service::Claude.default_instance();
                provider_settings::run_binary(
                    config.settings.provider_instances.get(instance),
                    provider_settings::provider(&config.providers, instance),
                )
            })
            .unwrap_or_else(|| "claude".to_owned())
    }

    /// Adds a Claude account from the app, or signs in again to `again`, an
    /// account kept as signed out: makes a folder for it, then runs
    /// `claude auth login` with it in a terminal on the server.
    fn add_claude_in_app(&mut self, again: Option<String>, cx: &mut Context<Self>) {
        let claude = &mut self.claude;
        if claude.adding.is_some() || claude.busy || claude.list.is_none() {
            return;
        }
        claude.adding = Some(Adding {
            flow: AddClaude::start(again.as_deref()),
            terminal: None,
            _watch: None,
        });
        let default_dir = Homes::here(claude.list.as_ref()).default_dir();
        self.account_step(
            move |_| Ok(profiles::make_folder(&default_dir)),
            |this, made, cx| match made {
                Ok(folder) => match this.claude.adding.as_mut() {
                    Some(adding) => {
                        adding.flow.prepared(folder.clone());
                        this.open_add_terminal(&folder, cx);
                    }
                    // Cancelled while the folder was made.
                    None => {
                        cx.background_spawn(async move {
                            let _ = profiles::remove_folder(&folder);
                        })
                        .detach();
                    }
                },
                Err(error) => {
                    switch_log::write(&format!("making an account folder failed: {error:?}"));
                    this.claude.adding = None;
                    this.claude.error = Some(error);
                }
            },
            cx,
        );
    }

    /// Opens the terminal that signs folder `folder` in, on the active
    /// server, with Claude Code's environment and the binary the user set,
    /// and looks at the folder until it names an account.
    fn open_add_terminal(&mut self, folder: &str, cx: &mut Context<Self>) {
        let opened = (|| {
            let key = self.servers.active_key()?.clone();
            let server = self.servers.active()?;
            let config = server.config.as_ref();
            let instance = Service::Claude.default_instance();
            let saved = config.and_then(|config| config.settings.provider_instances.get(instance));
            let found = provider_settings::provider(
                config
                    .map(|config| config.providers.as_slice())
                    .unwrap_or_default(),
                instance,
            );
            let binary = provider_settings::run_binary(saved, found);
            let login = provider_settings::login_command(Service::Claude, binary.as_deref())?;
            let path = profiles::profile_path(folder).ok()?;
            let command = folders::in_folder(&path, &login);
            let cwd = config
                .and_then(|config| config.cwd.clone())
                .or_else(|| std::env::var("HOME").ok())
                .unwrap_or_else(|| "/".to_owned());
            let backend = server.backend.clone();
            let id = format!("claude-login-{}", Timestamp::now().as_millisecond());
            let thread = ThreadId(add::TERMINAL_THREAD.to_owned());
            let terminal_id = id.clone();
            let view = cx.new(|cx| {
                TerminalView::new(thread, terminal_id, cwd, None, backend, cx)
                    .run_for_provider(instance.to_owned(), format!("{command}\r"))
            });
            let events = cx.subscribe(&view, |this, _, event, cx| match event {
                TerminalEvent::Exited => this.add_terminal_exited(cx),
                TerminalEvent::CommandRunning(_) => {}
            });
            Some((
                AddTerminal {
                    server: key,
                    id,
                    view,
                    _events: events,
                },
                path.join(".claude.json"),
            ))
        })();
        match (opened, self.claude.adding.as_mut()) {
            (Some((terminal, config)), Some(adding)) => {
                adding.terminal = Some(terminal);
                adding._watch = Some(cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor().timer(claude_sign_in::POLL).await;
                        let file = config.clone();
                        let named = cx
                            .background_spawn(async move { profiles::identity_in(&file) })
                            .await
                            .ok()
                            .flatten()
                            .map(|identity| identity.id);
                        let done = this
                            .update(cx, |this, cx| this.claude_add_signed_in(named, cx))
                            .unwrap_or(true);
                        if done {
                            break;
                        }
                    }
                }));
            }
            _ => {
                if let Some(adding) = self.claude.adding.take()
                    && let Some(folder) = adding.flow.folder().map(str::to_owned)
                {
                    cx.background_spawn(async move {
                        let _ = profiles::remove_folder(&folder);
                    })
                    .detach();
                }
            }
        }
        self.show_accounts(cx);
    }

    /// The view of the sign-in terminal `terminal` of `thread` on `from`,
    /// which takes that terminal's stream.
    pub(super) fn claude_add_terminal(
        &self,
        from: &ServerKey,
        thread: &ThreadId,
        terminal: &str,
    ) -> Option<Entity<TerminalView>> {
        let open = self.claude.adding.as_ref()?.terminal.as_ref()?;
        (thread.as_str() == add::TERMINAL_THREAD && open.server == *from && open.id == terminal)
            .then(|| open.view.clone())
    }

    /// Ends the sign-in's shell on its server.
    fn close_add_terminal(&mut self, terminal: Option<AddTerminal>) {
        let Some(terminal) = terminal else {
            return;
        };
        if let Some(server) = self.servers.get(&terminal.server) {
            tern_terminal::server::close(
                &server.backend,
                ThreadId(add::TERMINAL_THREAD.to_owned()),
                terminal.id,
            );
        }
    }

    /// The shell ended before the sign-in did, as when the user typed
    /// `exit`: the adding ends as if cancelled.
    fn add_terminal_exited(&mut self, cx: &mut Context<Self>) {
        let signing_in = self
            .claude
            .adding
            .as_ref()
            .is_some_and(|adding| *adding.flow.phase() == Phase::SigningIn);
        if signing_in {
            self.cancel_adding_claude(cx);
        }
    }

    /// Takes in the account the new folder names, `named`: once it names
    /// one, the terminal goes and tern keeps the account, after Claude Code
    /// has written its sign-in whole. Returns whether the look is over.
    fn claude_add_signed_in(&mut self, named: Option<String>, cx: &mut Context<Self>) -> bool {
        let Some(adding) = self.claude.adding.as_mut() else {
            return true;
        };
        if adding.flow.signed_in(named.as_deref()).is_none() {
            return *adding.flow.phase() != Phase::SigningIn;
        }
        let Some(folder) = adding.flow.folder().map(str::to_owned) else {
            return true;
        };
        let terminal = adding.terminal.take();
        self.close_add_terminal(terminal);
        self.show_accounts(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(KEEP_ADDED_AFTER).await;
            let _ = this.update(cx, |this, cx| this.keep_added(folder, cx));
        })
        .detach();
        true
    }

    /// Keeps the account folder `folder` is signed in to. An account kept
    /// already keeps its own folder, and this one is signed out and goes.
    fn keep_added(&mut self, folder: String, cx: &mut Context<Self>) {
        let binary = self.claude_binary();
        self.account_step_when_free(
            move |list| Ok(store::keep_added(list, &folder, &binary)),
            |this, kept, cx| {
                match kept {
                    Ok(identity) => {
                        switch_log::write(&format!("added {}", this.claude_name(&identity.id)));
                        if let Some(adding) = this.claude.adding.as_mut() {
                            adding.flow.kept();
                        }
                    }
                    Err(error) => {
                        switch_log::write(&format!("keeping an added account failed: {error:?}"));
                        this.claude.adding = None;
                        this.claude.error = Some(error);
                    }
                }
                this.record_shown_limits(cx);
            },
            cx,
        );
    }

    /// Stops adding: the sign-in's shell ends. A folder that has named an
    /// account by then is kept as added; else it goes.
    fn cancel_adding_claude(&mut self, cx: &mut Context<Self>) {
        let Some(mut adding) = self.claude.adding.take() else {
            return;
        };
        let terminal = adding.terminal.take();
        self.close_add_terminal(terminal);
        self.show_accounts(cx);
        // Still making it, the folder goes once made; named already, the
        // account is being kept.
        if *adding.flow.phase() != Phase::SigningIn {
            return;
        }
        let Some(folder) = adding.flow.folder().map(str::to_owned) else {
            return;
        };
        let binary = self.claude_binary();
        cx.spawn(async move |this, cx| {
            // A sign-in that was finishing has finished.
            cx.background_executor().timer(SETTLE_AFTER_CANCEL).await;
            let _ = this.update(cx, |this, cx| {
                this.account_step_when_free(
                    move |list| {
                        let config = profiles::profile_path(&folder)?.join(".claude.json");
                        Ok(match profiles::identity_in(&config) {
                            Ok(Some(_)) => store::keep_added(list, &folder, &binary).map(Some),
                            _ => profiles::discard_folder(&folder, &binary).map(|()| None),
                        })
                    },
                    |this, kept, cx| match kept {
                        Ok(_) => this.record_shown_limits(cx),
                        Err(error) => this.claude.error = Some(error),
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    /// Ends adding with the user's answer.
    fn finish_adding_claude(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let Some(mut adding) = self.claude.adding.take() else {
            return;
        };
        let terminal = adding.terminal.take();
        self.close_add_terminal(terminal);
        if let Some(target) = adding.flow.choose(choice, self.claude.signed_in.as_deref()) {
            self.switch_claude_account(target, Vec::new(), Why::AfterAdding, cx);
        }
        self.show_accounts(cx);
    }

    /// Writes `home` as the home of every Claude instance on the servers on
    /// this Mac that runs in the accounts' homes, so each session's next
    /// turn runs there, and notes it as the home in use until their
    /// settings show it.
    fn write_claude_home(&mut self, home: &Home) -> Result<(), AccountError> {
        let homes = Homes::here(self.claude.list.as_ref());
        let path = homes.home_path(home)?;
        let mut wrote = false;
        for (key, server) in self.servers.iter() {
            if !local_server::is_loopback(key.origin())
                || server.status != ConnectionStatus::Connected
            {
                continue;
            }
            let Some(config) = server.config.as_ref() else {
                continue;
            };
            for provider in config
                .providers
                .iter()
                .filter(|provider| provider.driver.as_deref() == Some(CLAUDE))
            {
                if !uses_shared_claude_sign_in(provider, config, &homes) {
                    continue;
                }
                let saved = config
                    .settings
                    .provider_instances
                    .get(&provider.instance_id);
                server.backend.save_provider_instance(
                    &provider.instance_id,
                    provider_settings::with_home_path(saved, CLAUDE, path.as_deref()),
                );
                wrote = true;
            }
        }
        if !wrote {
            return Err(AccountError::NoServer);
        }
        // Kept, so the folder in use is known at the next launch before a
        // server sends its settings.
        if let Some(list) = self.claude.list.as_mut() {
            list.home_in_use.clone_from(&path);
        }
        self.claude.home_written = Some((path.unwrap_or_default(), Timestamp::now()));
        Ok(())
    }

    /// Switches Claude to account `id`, and resumes `resume` once the
    /// servers run it there. Claude moves to the account's folder through
    /// the instances' home; each turn running finishes where it started, and
    /// the next one runs in the new folder.
    fn switch_claude_account(
        &mut self,
        id: String,
        mut resume: Vec<ClaudeRun>,
        why: Why,
        cx: &mut Context<Self>,
    ) {
        let target = id.clone();
        let active = self.claude.signed_in.clone();
        let default_dir = Homes::here(self.claude.list.as_ref()).default_dir();
        self.account_step(
            move |list| {
                let home = logic::switch_home(list, active.as_deref(), &target)?;
                if let Home::Profile { folder } = &home {
                    let path = profiles::profile_path(folder)?;
                    // A folder signed out outside tern needs a sign-in again.
                    let named = profiles::identity_in(&path.join(".claude.json"))?;
                    if named.is_none_or(|named| named.id != target) {
                        list.signed_out(&target);
                        store::save(list)?;
                        return Err(AccountError::NeedsSignIn);
                    }
                    profiles::share(&path, &default_dir)?;
                }
                Ok(home)
            },
            move |this, home, cx| {
                if let Err(error) = this.write_claude_home(&home) {
                    switch_log::write(&format!("switching failed: {error:?}"));
                    this.claude.error = Some(error);
                    return;
                }
                if let Some(list) = this.claude.list.clone() {
                    cx.background_spawn(async move {
                        if let Err(error) = store::save(&list) {
                            switch_log::write(&format!("saving the accounts failed: {error:?}"));
                        }
                    })
                    .detach();
                }
                let now = Timestamp::now();
                this.claude.auto.switched(now);
                if let Some(left) = this.claude.signed_in.clone() {
                    let running = this.manual_switch_runs(&mut Vec::new());
                    for run in running {
                        // One running since an earlier switch is still there.
                        this.claude
                            .left_running
                            .entry(run)
                            .or_insert_with(|| left.clone());
                    }
                }
                let manual = why == Why::Hand;
                let manual_running = manual.then(|| this.manual_switch_runs(&mut resume));
                this.claude.left_limit = (manual || why == Why::Limit).then_some(LimitSwitch {
                    at: now,
                    manual_running,
                });
                this.claude.hand_picked =
                    matches!(why, Why::Hand | Why::AfterAdding).then_some(now);
                switch_log::write(&format!("switched to {} ({why:?})", this.claude_name(&id)));
                this.claude.told_all_limited = None;
                this.claude.pending.clear();
                this.claude.restored = None;
                this.claude.signed_in = Some(id.clone());
                let name = this
                    .claude
                    .list
                    .as_ref()
                    .and_then(|list| list.get(&id))
                    .map(Account::shown_name)
                    .unwrap_or(ShownName {
                        text: id,
                        email: false,
                    });
                let at = &tern_providers_view::text::t(cx).accounts;
                this.claude.running_notice = None;
                let notice = if !resume.is_empty() {
                    Some((at.switched_resuming)(&name.text))
                } else {
                    match why {
                        Why::Limit => Some((at.switched)(&name.text)),
                        Why::Back => Some((at.went_back)(&name.text)),
                        Why::Ahead => Some((at.switched_ahead)(&name.text)),
                        // A turn under way finishes on the account it
                        // started with.
                        Why::Hand | Why::AfterAdding if this.claude_turn_running() => {
                            this.claude.running_notice = Some(name.clone());
                            Some((at.switched_while_running)(&name.text))
                        }
                        Why::Hand | Why::AfterAdding => None,
                    }
                };
                if let Some(notice) = notice {
                    this.notice = Some(notice.into());
                    // Masked in the notice until the cursor is over it.
                    this.notice_email = name.email().map(|email| email.to_owned().into());
                }
                this.claude_sign_in_changed(cx);
                this.resume_after_switch(resume, manual, cx);
            },
            cx,
        );
    }

    /// Collects held runs also when auto-switch is off or the shell arrived
    /// before the provider config. Records live run IDs for the late-stop window.
    fn manual_switch_runs(&self, stopped: &mut Vec<ClaudeRun>) -> HashSet<ClaudeRun> {
        let homes = Homes::here(self.claude.list.as_ref());
        let mut running = HashSet::new();
        for (key, server) in self.servers.iter() {
            if !local_server::is_loopback(key.origin())
                || server.status != ConnectionStatus::Connected
            {
                continue;
            }
            for thread in &server.shell.threads {
                if !shares_claude_sign_in(thread, server.config.as_ref(), &homes) {
                    continue;
                }
                if let Some(run) = LimitedRuns::stopped_run(thread) {
                    stopped.push((key.clone(), thread.id.clone(), run.clone()));
                } else if switching::turn_running([thread], |_| true)
                    && let Some(run) = &thread.latest_run_id
                {
                    running.insert((key.clone(), thread.id.clone(), run.clone()));
                }
            }
        }
        running
    }

    /// Resumes each run of `resume` still stopped by its limit, once the
    /// sessions have dropped the old credential.
    fn resume_after_switch(
        &mut self,
        resume: Vec<ClaudeRun>,
        manual: bool,
        cx: &mut Context<Self>,
    ) {
        self.claude._resume = (!resume.is_empty()).then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(logic::RESUME_AFTER).await;
                let _ = this.update(cx, |this, _| this.resume_claude_runs(resume, manual));
            })
        });
    }

    /// Resumes each run of `resume` still stopped by its limit at `at`, as
    /// a turn that stopped just after a switch away from a limit is.
    fn resume_late(
        &mut self,
        resume: Vec<ClaudeRun>,
        switched: Timestamp,
        at: Timestamp,
        cx: &mut Context<Self>,
    ) {
        let wait =
            std::time::Duration::try_from(at.duration_since(Timestamp::now())).unwrap_or_default();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, _| {
                if let Some(switch) = &this.claude.left_limit
                    && switch.at == switched
                {
                    this.resume_claude_runs(resume, switch.manual_running.is_some());
                }
            });
        })
        .detach();
    }

    /// Resumes each run of `resume` still stopped by its limit.
    fn resume_claude_runs(&self, resume: Vec<ClaudeRun>, manual: bool) {
        let homes = Homes::here(self.claude.list.as_ref());
        for (key, thread, run) in resume {
            let Some(server) = self.servers.get(&key) else {
                continue;
            };
            if server.status != ConnectionStatus::Connected {
                continue;
            }
            let held = if manual {
                server.shell.threads.iter().any(|row| {
                    row.id == thread
                        && LimitedRuns::stopped_run(row) == Some(&run)
                        && shares_claude_sign_in(row, server.config.as_ref(), &homes)
                })
            } else {
                server.limited_runs.still_limited(&thread, &run)
            };
            if held {
                server.backend.dispatch(command::continue_run(thread, run));
            }
        }
    }

    /// Takes back the wait tern was in when it closed, with every account
    /// at its limit: the runs a limit stopped on each server on this Mac,
    /// as its first look found them, wait for an account to reset again.
    fn restore_claude_wait(&mut self, cx: &mut Context<Self>) {
        if self.claude.list.is_none() {
            return;
        }
        let servers = std::mem::take(&mut self.claude.to_restore);
        let Some(since) = self.claude.restored else {
            return;
        };
        if !prefs::get(cx).auto_switch_claude {
            return;
        }
        for key in servers {
            let Some(server) = self.servers.get(&key) else {
                continue;
            };
            let stopped: Vec<_> = server
                .limited_runs
                .stopped()
                .map(|(thread, run)| (key.clone(), thread.clone(), run.clone()))
                .collect();
            self.claude.pending.restore(since, stopped);
        }
    }

    fn rename_claude_account(&mut self, id: String, label: String, cx: &mut Context<Self>) {
        self.account_step(
            move |list| store::rename(list, &id, &label),
            |_, (), _| {},
            cx,
        );
    }

    /// Whether a turn that was under way when Claude left account `id` still
    /// runs in its folder.
    fn claude_run_left_on(&self, id: &str) -> bool {
        self.claude
            .left_running
            .iter()
            .filter(|(_, account)| *account == id)
            .any(|((key, thread, run), _)| {
                self.servers.get(key).is_some_and(|server| {
                    server.shell.threads.iter().any(|row| {
                        row.id == *thread
                            && row.latest_run_id.as_ref() == Some(run)
                            && switching::turn_running([row], |_| true)
                    })
                })
            })
    }

    /// Forgets account `id`: signs its folder out with Claude Code, then
    /// removes the folder. Neither the account in use nor the default one
    /// can be removed.
    fn remove_claude_account(&mut self, id: String, cx: &mut Context<Self>) {
        if self.claude_run_left_on(&id) {
            self.claude.error = Some(AccountError::StillRunning);
            self.show_accounts(cx);
            return;
        }
        let active = self.claude.signed_in.clone();
        let binary = self.claude_binary();
        self.account_step(
            move |list| store::remove(list, active.as_deref(), &id, &binary).map(|()| id),
            |this, id, _| {
                switch_log::write(&format!("removed {id}"));
                this.claude.checks.forget(&id);
            },
            cx,
        );
    }

    /// Moves account `id` to `slot` in the user's order. The order applies
    /// from the next switch; moving never switches.
    fn move_claude_account(&mut self, id: String, slot: usize, cx: &mut Context<Self>) {
        self.account_step(
            move |list| {
                if switching::move_account(&mut list.accounts, &id, slot) {
                    store::save(list)
                } else {
                    Ok(())
                }
            },
            |this, (), _| {
                if let Some(list) = &this.claude.list {
                    this.claude
                        .back
                        .reordered(&list.switchable(), Timestamp::now());
                }
            },
            cx,
        );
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
        self.servers.iter().find_map(|(key, server)| {
            if !local_server::is_loopback(key.origin()) {
                return None;
            }
            let label = key.label();
            match server.status {
                ConnectionStatus::Connecting => Some(format!("{label} is connecting")),
                ConnectionStatus::Connected if !server.shell.synchronized => {
                    Some(format!("the threads of {label} have not all arrived"))
                }
                ConnectionStatus::Connected => {
                    let running: Vec<&str> = server
                        .shell
                        .threads
                        .iter()
                        .filter(|thread| {
                            switching::turn_running([*thread], |thread| {
                                is_claude(thread, server.config.as_ref())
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
                _ => None,
            }
        })
    }

    /// Why tern may not owe a switch away from a limit, if it may: the
    /// setting is off, the server runs elsewhere, or something else is on
    /// its way.
    fn not_alone(&self, from: &ServerKey, cx: &App) -> Option<&'static str> {
        if !prefs::get(cx).auto_switch_claude {
            Some("automatic switching is off")
        } else if !local_server::is_loopback(from.origin()) {
            Some("the server is not on this Mac")
        } else if self.claude.busy {
            Some("another account step is under way")
        } else if self.claude.list.is_none() {
            Some("the accounts have not been read yet")
        } else if !self.claude.auto.due(Timestamp::now()) {
            Some("tern switched under a minute ago")
        } else {
            None
        }
    }

    /// The account `id` as the switch log names it.
    fn claude_name(&self, id: &str) -> String {
        self.claude
            .list
            .as_ref()
            .and_then(|list| list.get(id))
            .map_or_else(|| id.to_owned(), |account| account.name().to_owned())
    }

    /// Writes `line` to the switch log as the state of `kind`, once until it
    /// changes. `None` ends the state, so the next one is written.
    fn log_state(&mut self, kind: &'static str, line: Option<String>) {
        match line {
            Some(line) if self.claude.logged.get(kind) != Some(&line) => {
                switch_log::write(&line);
                self.claude.logged.insert(kind, line);
            }
            Some(_) => {}
            None => {
                self.claude.logged.remove(kind);
            }
        }
    }

    /// Checks the limits of every account not in use, as the user asks with
    /// Claude Code's refresh: once each, with Claude Code in the account's
    /// folder on the active server. The one in use comes with the server's
    /// own check.
    fn check_claude_accounts(&mut self, cx: &mut Context<Self>) {
        // Until the sign-in watch looks, the account in use is not known.
        if !self.claude.watched {
            return;
        }
        let (Some(key), Some(server)) = (self.servers.active_key(), self.servers.active()) else {
            return;
        };
        let Some(config) = server.config.as_ref() else {
            return;
        };
        if !local_server::is_loopback(key.origin()) || server.status != ConnectionStatus::Connected
        {
            return;
        }
        let homes = Homes::here(self.claude.list.as_ref());
        let Some(instance) = checking_instance(config, &homes) else {
            return;
        };
        let backend = server.backend.clone();
        let claude = &mut self.claude;
        let Some(list) = claude.list.as_ref() else {
            return;
        };
        let Some(targets) = claude.checks.start(list, claude.signed_in.as_deref()) else {
            return;
        };
        let accounts: Vec<Account> = targets
            .iter()
            .filter_map(|id| list.get(id).cloned())
            .collect();
        if accounts.is_empty() {
            return;
        }
        self.show_accounts(cx);
        for account in accounts {
            let (backend, homes, instance) = (backend.clone(), homes.clone(), instance.clone());
            cx.spawn(async move |this, cx| {
                let id = account.id.clone();
                let result = cx
                    .background_spawn(check_claude_account(backend, homes, instance, account))
                    .await;
                let _ = this.update(cx, |this, cx| this.claude_account_checked(&id, result, cx));
            })
            .detach();
        }
    }

    /// A delayed write must not put an error on the next account's screen.
    fn save_account_update(
        signed_in: Option<String>,
        save: impl FnOnce() -> Result<(), AccountError> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let saving = cx.background_spawn(async move { save() });
        cx.spawn(async move |this, cx| {
            let failed = saving.await.is_err();
            let _ = this.update(cx, |this, cx| {
                if this.claude.busy || this.claude.signed_in != signed_in {
                    return;
                }
                match (&this.claude.error, failed) {
                    (None, true) => this.claude.error = Some(AccountError::SaveInterrupted),
                    (Some(AccountError::SaveInterrupted), false) => this.claude.error = None,
                    _ => return,
                }
                this.show_accounts(cx);
            });
        })
        .detach();
    }

    /// Takes in one account's check: records its limits, or notes why it
    /// failed, which leaves its last reading showing as old.
    fn claude_account_checked(
        &mut self,
        id: &str,
        result: Result<UsageLimits, CheckFailure>,
        cx: &mut Context<Self>,
    ) {
        let claude = &mut self.claude;
        let Some(list) = claude.list.as_mut() else {
            claude.checks.finished(id, None, result.err());
            return;
        };
        match result {
            Ok(limits) => {
                // `record` leaves out a reading older than the one kept.
                let mut changed = list.record(id, &limits);
                changed |= list.record_comparison(id, &limits);
                // One with windows for some models only says nothing new of
                // what the row shows.
                let measured = limits
                    .windows
                    .iter()
                    .any(|window| usage_limits::scope(window).is_none());
                let failure = (!measured).then_some(CheckFailure::Unavailable);
                claude.checks.finished(id, list.get(id), failure);
                if changed && let Some(reading) = list.get(id).cloned() {
                    Self::save_account_update(
                        claude.signed_in.clone(),
                        move || store::save_usage(&reading),
                        cx,
                    );
                }
            }
            // It became the one in use, which the server reads.
            Err(_) if claude.signed_in.as_deref() == Some(id) => {
                claude.checks.finished(id, list.get(id), None);
            }
            Err(failure) => {
                let name = list.get(id).map_or(id, Account::name).to_owned();
                claude.checks.finished(id, list.get(id), Some(failure));
                switch_log::write(&format!(
                    "checking the limits of {name} failed: {failure:?}"
                ));
            }
        }
        self.show_accounts(cx);
        // Another account's room may settle a switch owed. Every account's is
        // compared, so the last check decides it.
        if !self.claude.checks.running() {
            self.run_auto_switch(cx);
        }
    }

    /// Takes in the limits a server sent: notes them as the signed-in
    /// account's, and switches when Claude is at its limit and the setting
    /// says to.
    pub(super) fn claude_limits_arrived(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        if !local_server::is_loopback(from.origin()) {
            return;
        }
        let Some(config) = self
            .servers
            .get(from)
            .and_then(|server| server.config.as_ref())
        else {
            return;
        };
        let now = Timestamp::now();
        let comparison = self.servers.get(from).and_then(|server| {
            let provider = self.shared_claude_for_comparison(from, server, cx)?;
            server.usage_reports.get(&provider.instance_id).cloned()
        });
        let fresh: Vec<UsageLimits> = claude_limits(config)
            .filter_map(|provider| provider.usage_limits.clone())
            .filter(|limits| self.claude.auto.fresh(&limits.checked_at))
            .collect();
        // The plan the server reads for the account in use, which tern can
        // no longer read from a sign-in.
        let homes = Homes::here(self.claude.list.as_ref());
        let plan =
            provider_settings::provider(&config.providers, Service::Claude.default_instance())
                .filter(|provider| uses_shared_claude_sign_in(provider, config, &homes))
                .and_then(|provider| provider.auth.as_ref())
                .filter(|auth| auth.status == AuthStatus::Authenticated)
                .and_then(|auth| auth.kind.clone());
        if !self.claude.busy
            && let (Some(id), Some(list)) = (&self.claude.signed_in, self.claude.list.as_mut())
            && list.note_plan(id, plan.as_deref())
        {
            let list = list.clone();
            Self::save_account_update(
                self.claude.signed_in.clone(),
                move || store::save(&list),
                cx,
            );
        }
        if fresh.is_empty() {
            return;
        }
        if let (Some(id), Some(list)) = (self.claude.signed_in.clone(), self.claude.list.as_mut())
            && list.get(&id).is_some()
        {
            let mut changed = false;
            for limits in &fresh {
                changed |= list.record(&id, limits);
            }
            if let Some(comparison) = comparison {
                changed |= list.record_comparison(&id, &comparison);
            }
            if changed && let Some(reading) = list.get(&id).cloned() {
                Self::save_account_update(
                    self.claude.signed_in.clone(),
                    move || store::save_usage(&reading),
                    cx,
                );
                self.show_accounts(cx);
            }
        }
        let limited = fresh.iter().any(|limits| logic::at_limit(limits, now));
        let held = limited.then(|| self.not_alone(from, cx)).flatten();
        if limited && held.is_none() {
            self.claude.pending.limit_hit([]);
        }
        self.log_state(
            "limit",
            held.map(|why| format!("not switching away from Claude's limit: {why}")),
        );
        self.run_auto_switch(cx);
    }

    /// Takes in a server's threads: notes the Claude runs a usage limit
    /// stopped, and switches and resumes them when the setting says to.
    pub(super) fn claude_runs_changed(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        let config = server.config.as_ref();
        let first_look = !server.limited_runs.primed();
        let before = server.limited_runs.runs().count();
        let stopped = server
            .limited_runs
            .observe(&server.shell.threads, |thread| is_claude(thread, config));
        let after = server.limited_runs.runs().count();
        if self.servers.is_active(from) && (before != after || !stopped.is_empty()) {
            self.show_accounts(cx);
        }
        if !stopped.is_empty() {
            let mut resume: Vec<_> = stopped
                .into_iter()
                .map(|(thread, run)| (from.clone(), thread, run))
                .collect();
            let now = Timestamp::now();
            let auto = prefs::get(cx).auto_switch_claude;
            let late = self.claude.left_limit.as_mut().and_then(|switch| {
                if !local_server::is_loopback(from.origin())
                    || (!auto && switch.manual_running.is_none())
                {
                    return None;
                }
                let at = switching::late_stop_resume(Some(switch.at), now)?;
                if let Some(running) = &mut switch.manual_running {
                    resume.retain(|run| running.remove(run));
                }
                Some((switch.at, at))
            });
            // A run that outlived a switch by more than the minute above
            // stopped on the account it started on: it carries on with the
            // one in use, and owes no switch.
            let (left, mut resume): (Vec<_>, Vec<_>) = resume
                .into_iter()
                .partition(|run| self.claude.left_running.contains_key(run));
            for run in &left {
                self.claude.left_running.remove(run);
            }
            if late.is_some() {
                resume.extend(left);
            } else if !left.is_empty() {
                switch_log::write(&format!(
                    "{} Claude runs stopped on the limit of the account left; resuming them",
                    left.len()
                ));
                self.resume_claude_runs(left, true);
            }
            if !resume.is_empty() {
                match (self.not_alone(from, cx), late) {
                    (None, _) => self.claude.pending.limit_hit(resume),
                    // A turn that ran on through the switch away from the limit.
                    (Some(_), Some((switched, at))) => {
                        switch_log::write(&format!(
                            "{} Claude runs stopped on the limit just after the switch; resuming them at {at}",
                            resume.len()
                        ));
                        self.resume_late(resume, switched, at, cx);
                    }
                    (Some(why), None) => switch_log::write(&format!(
                        "not switching away from the limit that stopped {} Claude runs: {why}",
                        resume.len()
                    )),
                }
            }
        }
        if first_look && local_server::is_loopback(from.origin()) {
            self.claude.to_restore.push(from.clone());
            self.restore_claude_wait(cx);
        }
        self.run_auto_switch(cx);
    }

    /// Makes the automatic switch tern owes: away from a limit at once, by
    /// the user's mode, or back up to a higher account once its limit
    /// resets, or on from the account in use once it reaches its threshold
    /// before the warning, after the Claude turns running on a server on
    /// this Mac end or [`switching::WAIT_FOR_TURNS`] passes. When no account
    /// has room, the stopped runs wait for the soonest account to reset, and
    /// it says when they carry on. Each decision goes to the switch log.
    fn run_auto_switch(&mut self, cx: &mut Context<Self>) {
        let prefs = prefs::get(cx);
        let (on, mode) = (prefs.auto_switch_claude, prefs.claude_switch_mode);
        let return_to_higher = on && prefs.claude_return_to_higher;
        // Only "smart" moves on before the warning.
        let before_warning = on && mode == Mode::Smart;
        let holding = self.claude_turns_holding();
        let running = holding.is_some();
        let shown = (
            self.claude.pending.is_limited(),
            self.claude.pending.all_limited(),
            self.claude.running_notice.is_some(),
            self.claude.going_back.clone(),
        );
        if !running {
            self.claude.running_notice = None;
        }
        if !on {
            self.claude.pending.clear();
        }
        let now = Timestamp::now();
        let claude = &mut self.claude;
        let mut passed = None;
        // Where the account in use stands before the warning, for the log:
        // a state written once, without the use that keeps changing, and
        // the window past its threshold as a switch says it.
        let mut ahead_state = None;
        let mut past = None;
        let mut window = None;
        // Only an account signed in to a folder can be switched to.
        let switchable = claude.list.as_ref().map(Accounts::switchable);
        let decided = match switchable.as_deref() {
            Some(accounts) => {
                let active = claude.signed_in.as_deref();
                // Before the warning, going back to an account past its
                // threshold would only move on from it again.
                let eligible =
                    |account: &Account| !before_warning || warning::past(account, now).is_none();
                // Followed whether or not the setting is on, so turning it
                // on knows which account to go back to.
                let higher = claude.back.observe(accounts, active, now, eligible);
                let due = claude.auto.due(now);
                let back_to = higher.filter(|_| return_to_higher && due);
                passed = match higher {
                    _ if !on => None,
                    Some(higher) if !return_to_higher => Some(format!(
                        "not going back to {}: going back is off",
                        higher.name()
                    )),
                    Some(higher) if !due => Some(format!(
                        "not going back to {}: tern switched under a minute ago",
                        higher.name()
                    )),
                    Some(_) => None,
                    None if return_to_higher => claude
                        .back
                        .held_back(accounts, active, now, eligible)
                        .map(|above| {
                            format!(
                                "not going back to {}: it is past its threshold before the warning",
                                above.name()
                            )
                        })
                        .or_else(|| {
                            claude.back.passed_over(accounts, active, now).map(|above| {
                                format!(
                                    "not going back to {}: tern did not see it at its limit",
                                    above.name()
                                )
                            })
                        }),
                    None => None,
                };
                let from = active.map_or("no account", |id| {
                    accounts
                        .iter()
                        .find(|account| account.id == id)
                        .map_or(id, Account::name)
                });
                let moving_on = if before_warning {
                    switching::ahead(accounts, active, now)
                } else {
                    Ahead::Below
                };
                let ahead = match moving_on {
                    Ahead::To { to, past: over } => {
                        past = Some(over.to_string());
                        let reached = reached(&over);
                        window = Some(reached.clone());
                        let held = if switching::hand_picked(claude.hand_picked, now) {
                            Some("the user picked it under an hour ago")
                        } else if !due {
                            Some("tern switched under a minute ago")
                        } else {
                            None
                        };
                        ahead_state = held.map(|why| {
                            format!(
                                "not moving on from {from} before the warning ({reached}): {why}"
                            )
                        });
                        held.is_none().then_some(to)
                    }
                    Ahead::Stuck(over) => {
                        ahead_state = Some(format!(
                            "not moving on from {from} before the warning ({}): every other account is past its threshold, at its limit or holds too little to outlast it, so only the limit switches",
                            reached(&over)
                        ));
                        None
                    }
                    Ahead::Below => None,
                };
                // Until the sign-in watch looks, the account in use is
                // unknown and could be picked as another.
                if claude.busy || !claude.watched {
                    None
                } else {
                    let next = claude.pending.next(Situation {
                        accounts,
                        active,
                        now,
                        mode,
                        back_to,
                        ahead,
                        turn_running: running,
                    });
                    if !matches!(next, Next::Wait { .. }) {
                        claude.going_back = None;
                    }
                    match next {
                        Next::Switch {
                            to,
                            resume,
                            reason,
                            gave_up,
                        } => Some(Decided::Switch(to.id.clone(), resume, reason, gave_up)),
                        Next::Resume(resume) => Some(Decided::Resume(resume)),
                        Next::AllLimited(wake) => Some(Decided::Wait(wake)),
                        Next::Wait { to, until, reason } => {
                            Some(Decided::Hold(to.id.clone(), until, reason))
                        }
                        Next::Nothing => None,
                    }
                }
            }
            None => None,
        };
        let from = self
            .claude
            .signed_in
            .clone()
            .map_or_else(|| "no account".to_owned(), |id| self.claude_name(&id));
        let mut waiting = None;
        let mut all_limited = None;
        match decided {
            Some(Decided::Switch(id, resume, reason, gave_up)) => {
                let to = self.claude_name(&id);
                let past = past.as_deref().unwrap_or("it reached its threshold");
                let gave_up_after = || {
                    format!(
                        "gave up waiting after {} minutes with {}",
                        switching::WAIT_FOR_TURNS.as_mins(),
                        holding.as_deref().unwrap_or("turns running")
                    )
                };
                switch_log::write(&match (reason, gave_up) {
                    (Reason::Limit, _) => format!(
                        "switching from {from} to {to}: {from} is at its limit; resuming {} runs",
                        resume.len()
                    ),
                    (Reason::Back, false) => format!(
                        "switching from {from} back to {to}: its limit reset and no Claude turn is running"
                    ),
                    (Reason::Back, true) => format!(
                        "switching from {from} back to {to}: its limit reset; {}",
                        gave_up_after()
                    ),
                    (Reason::Ahead, false) => format!(
                        "switching from {from} to {to} before the warning ({past}): no Claude turn is running"
                    ),
                    (Reason::Ahead, true) => format!(
                        "switching from {from} to {to} before the warning ({past}): {}",
                        gave_up_after()
                    ),
                });
                self.switch_claude_account(id, resume, reason.into(), cx);
            }
            // The account in use reset first: its credential stays, so the
            // runs carry on at once.
            Some(Decided::Resume(resume)) => {
                switch_log::write(&format!(
                    "{from} reset first; resuming {} runs on it",
                    resume.len()
                ));
                self.claude.told_all_limited = None;
                self.claude.restored = None;
                self.notice = Some(
                    (tern_providers_view::text::t(cx).accounts.limit_reset)(!resume.is_empty())
                        .into(),
                );
                self.resume_claude_runs(resume, false);
                cx.notify();
            }
            Some(Decided::Wait(wake)) => {
                all_limited = Some(match wake {
                    Some(at) => format!("every account is at its limit; looking again at {at}"),
                    None => {
                        "every account is at its limit; looking again when limits arrive".to_owned()
                    }
                });
                // Said once for the same time.
                if self.claude.told_all_limited != Some(wake) {
                    self.claude.told_all_limited = Some(wake);
                    let when =
                        wake.map(|at| tern_core::timestamps::ahead_now(at, text::locale(cx)));
                    self.notice = Some(
                        (tern_providers_view::text::t(cx).accounts.all_limited)(when.as_deref())
                            .into(),
                    );
                    cx.notify();
                }
            }
            Some(Decided::Hold(id, until, reason)) => {
                let to = self.claude_name(&id);
                let holding = holding.as_deref().unwrap_or("turns running");
                waiting = Some(match reason {
                    Reason::Ahead => format!(
                        "waiting to move on from {from} to {to} before the warning ({}), until {until}: {holding}",
                        window.as_deref().unwrap_or("it reached its threshold")
                    ),
                    _ => {
                        format!("waiting to go back from {from} to {to}, until {until}: {holding}")
                    }
                });
                self.claude.going_back = Some((id, until, reason));
            }
            None => {}
        }
        self.log_state("back", waiting.or(passed));
        self.log_state("all-limited", all_limited);
        self.log_state("ahead", ahead_state);
        self.tell_going_back(cx);
        self.wake_claude_on_reset(cx);
        let now_shown = (
            self.claude.pending.is_limited(),
            self.claude.pending.all_limited(),
            self.claude.running_notice.is_some(),
            self.claude.going_back.clone(),
        );
        if now_shown != shown {
            self.show_accounts(cx);
        }
    }

    /// Says in the sidebar that going back up the order, or moving on
    /// before the warning, waits for the Claude turns running, once for each wait, and takes it away when the
    /// wait ends, unless another notice took its place.
    fn tell_going_back(&mut self, cx: &mut Context<Self>) {
        let Some((id, until, reason)) = self.claude.going_back.clone() else {
            if let Some(told) = self.claude.going_back_notice.take()
                && self.notice.as_ref() == Some(&told)
            {
                self.notice = None;
                self.notice_email = None;
                cx.notify();
            }
            return;
        };
        let name = self
            .claude
            .list
            .as_ref()
            .and_then(|list| list.get(&id))
            .map(Account::shown_name)
            .unwrap_or(ShownName {
                text: id,
                email: false,
            });
        let when = tern_core::timestamps::ahead_now(until, text::locale(cx));
        let at = &tern_providers_view::text::t(cx).accounts;
        let waiting = match reason {
            Reason::Ahead => at.waiting_to_move_on,
            _ => at.waiting_to_go_back,
        };
        let notice: SharedString = waiting(&name.text, &when).into();
        if self.claude.going_back_notice.as_ref() == Some(&notice) {
            return;
        }
        self.notice = Some(notice.clone());
        // Masked in the notice until the cursor is over it.
        self.notice_email = name.email().map(|email| email.to_owned().into());
        self.claude.going_back_notice = Some(notice);
        cx.notify();
    }

    /// With every account at its limit, looks again when the soonest one
    /// resets, and keeps tern out of App Nap until then, so the wait holds
    /// with tern in the background. With no reset known, the limits the
    /// servers read again bring the next look.
    fn wake_claude_on_reset(&mut self, cx: &mut Context<Self>) {
        let all_limited = self.claude.pending.all_limited();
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

fn workspace(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade())
}

/// Checks the limits of every Claude account not in use.
pub fn check_claude_accounts(cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.check_claude_accounts(cx));
    }
}

/// Switches Claude to account `id`.
pub fn switch_claude_account(id: String, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| {
            this.switch_claude_account(id, Vec::new(), Why::Hand, cx)
        });
    }
}

/// Adds a Claude account from the app.
pub fn add_claude_account(cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.add_claude_in_app(None, cx));
    }
}

/// Signs in again to account `id`, kept as signed out, in a new folder.
pub fn sign_in_claude_again(id: String, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.add_claude_in_app(Some(id), cx));
    }
}

/// Stops adding a Claude account.
pub fn cancel_adding_claude(cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.cancel_adding_claude(cx));
    }
}

/// Ends adding a Claude account with the user's answer.
pub fn finish_adding_claude(choice: Choice, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.finish_adding_claude(choice, cx));
    }
}

/// Moves account `id` to `slot` in the user's order.
pub fn move_claude_account(id: String, slot: usize, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.move_claude_account(id, slot, cx));
    }
}

/// Names account `id`.
pub fn rename_claude_account(id: String, label: String, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.rename_claude_account(id, label, cx));
    }
}

/// Forgets account `id`.
pub fn remove_claude_account(id: String, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.remove_claude_account(id, cx));
    }
}

/// Shows the Claude accounts in the settings.
pub fn open_claude_accounts(window: &mut Window, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.open_claude_accounts(window, cx));
    }
}
