//! The active server's providers and their setup, as the AI services
//! settings reach them.

use super::*;
use tern_backend::SetupCall;
use tern_protocol::provider_setup::{AuthState, InstallState};
use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::RefreshProvidersInput;
use tern_providers::provider_settings::{self, Service};
use tern_providers_view::host::{Host, ProvidersShown, ProvidersState};
use tokio::sync::oneshot;

impl Workspace {
    /// Shows the active server's providers on the settings page, and follows
    /// the setup of those the server sets up itself.
    pub(super) fn show_providers(&mut self, cx: &mut Context<Self>) {
        // Whether the active server is on this Mac decides what the
        // accounts offer too.
        self.show_accounts(cx);
        let connected = self.status() == Some(&ConnectionStatus::Connected);
        let (Some(key), Some(server)) = (self.servers.active_key(), self.servers.active()) else {
            cx.set_global(ProvidersShown(None));
            return;
        };
        let local = local_server::is_loopback(key.origin());
        let config = server.config.as_ref();
        let saved = config
            .map(|config| config.settings.provider_instances.clone())
            .unwrap_or_default();
        let providers = config.map(|config| config.providers.clone());
        let watched = providers
            .as_deref()
            .map(|providers| set_up_by_server(providers, &saved))
            .unwrap_or_default();
        if server.setup_watched != watched {
            server.backend.watch_provider_setup(watched.clone());
        }
        let server_name = (!local).then(|| self.server_name(key)).flatten();
        let state = ProvidersState {
            origin: key.origin().to_owned(),
            connected,
            local,
            server_name,
            providers,
            saved,
            setup: server.provider_setup.clone(),
            refreshing: server.card_refreshing.clone(),
        };
        if let Some(server) = self.servers.active_mut() {
            server.setup_watched = watched;
        }
        cx.set_global(ProvidersShown(Some(state)));
    }

    /// Takes in a provider instance's sign-in or install state.
    pub(super) fn receive_setup(
        &mut self,
        from: &ServerKey,
        instance: String,
        auth: Option<AuthState>,
        install: Option<InstallState>,
        cx: &mut Context<Self>,
    ) {
        let active = self.servers.is_active(from);
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        let state = server.provider_setup.entry(instance.clone()).or_default();
        let signed_in = auth
            .as_ref()
            .is_some_and(|auth| auth.phase == tern_protocol::provider_setup::AuthPhase::Succeeded)
            && state.auth.as_ref().is_none_or(|before| {
                before.phase != tern_protocol::provider_setup::AuthPhase::Succeeded
            });
        let installed = install.as_ref().is_some_and(|install| {
            install.phase == tern_protocol::provider_setup::InstallPhase::Succeeded
        }) && state.install.as_ref().is_none_or(|before| {
            before.phase != tern_protocol::provider_setup::InstallPhase::Succeeded
        });
        if auth.is_some() {
            state.auth = auth;
        }
        if install.is_some() {
            state.install = install;
        }
        // The server does not check a provider again when a sign-in or an
        // install ends, as upstream's Codex setup notes, so ask.
        if signed_in || installed {
            server.backend.refresh_providers(Some(instance.clone()));
        }
        if active {
            self.show_providers(cx);
        }
        self.settle_claude_sdk_waits(from, &instance, cx);
    }

    fn active_backend_clone(&self) -> Option<Backend> {
        self.backend().cloned()
    }

    /// Asks the active server to check `instance` with `input`, as its
    /// card's refresh does, and shows the card checking until the server
    /// answers. A second press while it checks asks nothing.
    fn refresh_card(
        &mut self,
        instance: String,
        input: RefreshProvidersInput,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.servers.active_key().cloned() else {
            return;
        };
        let Some(server) = self.servers.get_mut(&key) else {
            return;
        };
        if !server.card_refreshing.insert(instance.clone()) {
            return;
        }
        let answer = server.backend.refresh_provider(input);
        self.show_providers(cx);
        cx.spawn(async move |this, cx| {
            // A connection that ends first drops the answer: the check is
            // over all the same.
            let result = answer.await.unwrap_or(Ok(()));
            let _ = this.update(cx, |this, cx| {
                if let Some(server) = this.servers.get_mut(&key) {
                    server.card_refreshing.remove(&instance);
                }
                if let Err(error) = result {
                    this.error = Some(error.into());
                }
                if this.servers.is_active(&key) {
                    this.show_providers(cx);
                }
            });
        })
        .detach();
    }
}

/// The instances of the three services, each account of them, that the
/// server signs in or installs itself, whose setup tern follows.
fn set_up_by_server(
    providers: &[ServerProvider],
    saved: &serde_json::Map<String, serde_json::Value>,
) -> Vec<String> {
    Service::ALL
        .into_iter()
        .flat_map(|service| tern_providers::accounts::instances(service, providers, saved))
        .filter(|instance| {
            provider_settings::provider(providers, &instance.id).is_some_and(|provider| {
                provider
                    .setup
                    .as_ref()
                    .is_some_and(|setup| setup.can_authenticate || setup.can_install)
            })
        })
        .map(|instance| instance.id)
        .collect()
}

/// Puts the workspace's functions where the providers views reach them.
pub fn install_providers(cx: &mut App) {
    cx.set_global(Host {
        save_provider_instance,
        remove_provider_instance,
        provider_setup,
        refresh_provider,
        check_claude_accounts: super::accounts::check_claude_accounts,
        switch_claude_account: super::accounts::switch_claude_account,
        add_claude_account: super::accounts::add_claude_account,
        cancel_adding_claude: super::accounts::cancel_adding_claude,
        finish_adding_claude: super::accounts::finish_adding_claude,
        move_claude_account: super::accounts::move_claude_account,
        rename_claude_account: super::accounts::rename_claude_account,
        remove_claude_account: super::accounts::remove_claude_account,
        open_claude_accounts: super::accounts::open_claude_accounts,
        sign_in_claude_again: super::accounts::sign_in_claude_again,
    });
}

fn workspace(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade())
}

fn backend(cx: &App) -> Option<Backend> {
    workspace(cx)?.read(cx).active_backend_clone()
}

/// Saves one provider instance's settings, whole, on the active server.
fn save_provider_instance(instance: &str, settings: serde_json::Value, cx: &App) {
    if let Some(backend) = backend(cx) {
        backend.save_provider_instance(instance, settings);
    }
}

/// Forgets one provider instance's settings on the active server.
fn remove_provider_instance(instance: &str, cx: &App) {
    if let Some(backend) = backend(cx) {
        backend.remove_provider_instance(instance);
    }
}

/// Takes a step of setting a provider up on the active server. `None` when
/// there is no server to send it to.
fn provider_setup(call: SetupCall, cx: &App) -> Option<oneshot::Receiver<Result<(), String>>> {
    Some(backend(cx)?.provider_setup(call))
}

/// Asks the active server to check a provider instance again, as its card's
/// refresh does.
fn refresh_provider(instance: String, input: RefreshProvidersInput, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.refresh_card(instance, input, cx));
    }
}
