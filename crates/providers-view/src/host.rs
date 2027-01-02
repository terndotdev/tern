//! What the providers views read from the app and ask of it: the active
//! server's providers and their setup, the Claude accounts and adding one.
//! The app keeps it in a [`Content`], with where what the user asks goes.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::{AnyView, App, Entity, WeakEntity};
use tern_backend::SetupCall;
use tern_core::Unique;
use tern_protocol::provider_setup::{AuthMethod, AuthSelectAccountInput, SavedAccount};
use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::RefreshProvidersInput;
use tern_providers::claude_shown::{AccountAsk, ShownAdding};
pub use tern_providers::setup::SetupState;
use tern_providers::shell::Shell;
use tern_ui::Sends;
use tokio::sync::oneshot;

use crate::content::Content;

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
    /// Which one each instance is, by its id: another once it was removed and
    /// made again, though it is the same in all.
    pub registrations: HashMap<String, Unique>,
    /// The command that installs Claude Code on the server's system.
    pub claude_install_command: String,
    /// What a command the user is told to run is written for.
    pub shell: Shell,
    /// What the user asks of this server.
    pub asks: Sends<ServerAsk>,
}

impl ProvidersState {
    /// Takes a step of setting a provider up on the server.
    pub(crate) fn set_up(&self, call: SetupCall, cx: &mut App) -> SetupAnswer {
        let (reply, answer) = oneshot::channel();
        self.asks.send(ServerAsk::Setup(call, reply), cx);
        answer
    }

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

/// A dialog may outlive Settings. Keep its connection and the incarnation
/// of the selected row, including across a removal followed by a re-add.
#[derive(Debug, Clone)]
pub struct AccountScope {
    /// Where the providers are as they are by now.
    content: WeakEntity<Content>,
    connection: Rc<()>,
    rows: HashMap<String, Rc<()>>,
}

impl Default for AccountScope {
    fn default() -> Self {
        Self {
            content: WeakEntity::new_invalid(),
            connection: Rc::default(),
            rows: HashMap::new(),
        }
    }
}

impl ProvidersState {
    /// These providers in place of those `before`, where `content` shows them: the connection
    /// and each row that are still the same go on.
    pub(crate) fn follow(mut self, before: Option<&Self>, content: WeakEntity<Content>) -> Self {
        self.scope = AccountScope {
            content,
            ..AccountScope::default()
        };
        let previous = before.filter(|old| {
            old.connected
                && self.connected
                && old.providers.is_some()
                && self.providers.is_some()
                && old.origin == self.origin
                && match (&old.session, &self.session) {
                    (Some(a), Some(b)) => a.same_connection(b),
                    (None, None) => true, // View examples without a backend.
                    _ => false,
                }
        });
        if let Some(old) = previous {
            self.scope.connection = old.scope.connection.clone();
        }
        let providers = self.providers.as_deref().unwrap_or_default();
        for id in self
            .saved
            .keys()
            .chain(providers.iter().map(|p| &p.instance_id))
        {
            let row = previous
                .filter(|old| {
                    old.registrations.get(id) == self.registrations.get(id)
                        && old.saved.get(id) == self.saved.get(id)
                        && driver(old, id) == driver(&self, id)
                })
                .and_then(|old| old.scope.rows.get(id))
                .cloned()
                .unwrap_or_default();
            self.scope.rows.insert(id.clone(), row);
        }
        self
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
    content: WeakEntity<Content>,
    /// What the user asks of it, also once another is on screen.
    pub(crate) asks: Sends<ServerAsk>,
    local_only: bool,
    connection: Rc<()>,
    row: Option<(String, Option<Rc<()>>)>,
    pub(crate) method: Option<AuthMethod>,
    pub(crate) sign_out: Option<tern_protocol::server::ProviderAuth>,
}

impl AccountServer {
    pub(crate) fn new(state: &ProvidersState, instance: Option<&str>) -> Self {
        Self {
            content: state.scope.content.clone(),
            asks: state.asks.clone(),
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

    /// Where the providers are that it is among, while the window is there.
    pub(crate) fn content(&self) -> Option<Entity<Content>> {
        self.content.upgrade()
    }

    pub fn current<'a>(&self, cx: &'a App) -> Option<&'a ProvidersState> {
        let state = self.content()?.read(cx).providers()?;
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
        let (reply, answer) = oneshot::channel();
        let ask = ServerAsk::Account(Box::new((self.clone(), action)), reply);
        self.asks.send(ask, cx);
        Some(answer)
    }
}

pub enum AccountRequest {
    Add(String, serde_json::Value),
    Update(String, serde_json::Value),
    Remove(String),
    Setup(SetupCall),
    Select(AuthSelectAccountInput, SavedAccount),
}

/// Adding a Claude account, as Claude Code's card shows it.
#[derive(Clone)]
pub struct AddShown {
    pub adding: ShownAdding,
    /// The terminal the sign-in runs in.
    pub terminal: Option<AnyView>,
}

/// Installing Claude Code, as its card shows it.
#[derive(Clone)]
pub struct InstallShown {
    pub phase: tern_providers::claude_install::Phase,
    /// The terminal the installer runs in.
    pub terminal: Option<AnyView>,
}

/// The server's answer to a setup step: done, or why it failed. It ends without one when
/// the step could not go out.
pub type SetupAnswer = oneshot::Receiver<Result<(), String>>;

/// Where that answer goes.
pub type SetupReply = oneshot::Sender<Result<(), String>>;

/// What the user asks of the window, whichever server is on screen.
#[derive(Clone, Default)]
pub struct Asks {
    pub(crate) accounts: Sends<AccountAsk>,
    /// To show the Claude accounts in the settings.
    pub(crate) show_accounts: Sends<()>,
}

impl Asks {
    pub fn new(accounts: Sends<AccountAsk>, show_accounts: Sends<()>) -> Self {
        Self {
            accounts,
            show_accounts,
        }
    }
}

/// What the user asks of the server whose providers are shown.
pub enum ServerAsk {
    /// To save one provider instance's settings, whole.
    SaveInstance {
        instance: String,
        settings: serde_json::Value,
    },
    /// To take a step of setting a provider up.
    Setup(SetupCall, SetupReply),
    /// To change an account over the connection that its dialog was opened on, and over no
    /// other.
    Account(Box<(AccountServer, AccountRequest)>, SetupReply),
    /// To check a provider instance again, which is in [`ProvidersState::refreshing`] until
    /// the server answers.
    Check {
        instance: String,
        input: RefreshProvidersInput,
    },
    InstallClaude(InstallAsk),
}

/// What the user asks of installing Claude Code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallAsk {
    /// To run Anthropic's installer in a terminal on the server, or again after it found
    /// nothing.
    Start,
    /// To have the server look for the installed Claude Code again.
    LookAgain,
    /// To stop, which closes the terminal.
    Stop,
}
