//! The active server's providers and their setup, as the AI services
//! settings reach them.

use super::*;
use tern_backend::SetupCall;
use tern_protocol::provider_setup::{AuthState, InstallState};
use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::RefreshProvidersInput;
use tern_providers::provider_settings::{self, Service};
use tern_providers::shell::Shell;
use tern_providers_view::host::{
    AccountRequest, AccountServer, Host, ProvidersShown, ProvidersState,
};
use tokio::sync::oneshot;

impl Workspace {
    /// Shows the active server's providers on the settings page, and follows
    /// the setup of those the server sets up itself.
    pub(super) fn show_providers(&mut self, cx: &mut Context<Self>) {
        // Whether the active server is on this Mac decides what the
        // accounts offer too.
        self.show_accounts(cx);
        self.settle_claude_install(cx);
        self.show_claude_install(cx);
        let connected = self.status() == Some(&ConnectionStatus::Connected);
        let (Some(key), Some(server), Some(run)) = (
            self.servers.active_key(),
            self.servers.active(),
            self.active_run(),
        ) else {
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
        if run.old.setup_watched != watched {
            run.backend.watch_provider_setup(watched.clone());
        }
        let server_name = (!local).then(|| self.server_name(key)).flatten();
        let state = ProvidersState {
            session: run.backend.session(),
            scope: Default::default(),
            origin: key.origin().to_owned(),
            connected,
            local,
            server_name,
            providers,
            saved,
            setup: run.old.provider_setup.clone(),
            refreshing: run.old.card_refreshing.clone(),
            // Anthropic's command, whatever a debug build runs in its place.
            claude_install_command: tern_providers::claude_install::command(
                config.and_then(|config| config.environment.as_ref()),
            )
            .to_owned(),
            shell: Shell::of(config.and_then(|config| config.environment.as_ref())),
        };
        if let Some(run) = self.active_run_mut() {
            run.old.setup_watched = watched;
        }
        ProvidersShown::publish(state, cx);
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
        let Some(run) = self.run_mut(from) else {
            return;
        };
        let state = run.old.provider_setup.entry(instance.clone()).or_default();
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
            run.backend.refresh_providers(Some(instance.clone()));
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
        let Some(run) = self.run_mut(&key) else {
            return;
        };
        if !run.old.card_refreshing.insert(instance.clone()) {
            return;
        }
        let answer = run.backend.refresh_provider(input);
        self.show_providers(cx);
        cx.spawn(async move |this, cx| {
            // A connection that ends first drops the answer: the check is
            // over all the same.
            let result = answer.await.unwrap_or(Ok(()));
            let _ = this.update(cx, |this, cx| {
                if let Some(run) = this.run_mut(&key) {
                    run.old.card_refreshing.remove(&instance);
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
        account_request,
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
        install_claude_code: super::claude_install::install_claude_code,
        check_claude_install: super::claude_install::check_claude_install,
        cancel_claude_install: super::claude_install::cancel_claude_install,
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

/// The ordinary backend queue follows reconnects. A confirmation must
/// reach only the socket that supplied the dialog's settings.
fn account_request(
    target: AccountServer,
    request: AccountRequest,
    cx: &mut App,
) -> Option<tern_providers_view::host::SetupAnswer> {
    use tern_protocol::server::{GET_SETTINGS, ServerSettings};
    let shown = target.current(cx)?;
    let session = shown.session.clone()?;
    let key = ServerKey(shown.origin.clone());
    let workspace = workspace(cx)?;
    let server = workspace.read(cx).servers.get(&key)?;
    let run = workspace.read(cx).runs.of(server)?;
    if !run.backend.session()?.same_connection(&session) {
        return None;
    }
    let revision = server.settings_revision.clone();
    let instance = match &request {
        AccountRequest::Add(id, _) | AccountRequest::Update(id, _) | AccountRequest::Remove(id) => {
            id.as_str()
        }
        AccountRequest::Setup(call) => call.instance(),
        AccountRequest::Select(input, _) => &input.instance_id,
    }
    .to_owned();
    let expected = shown.saved.get(&instance).cloned();
    let remove_profile = shown.removes_google_profile(&instance);
    let settings_change = matches!(
        request,
        AccountRequest::Add(..) | AccountRequest::Update(..) | AccountRequest::Remove(_)
    );
    let (reply, answer) = oneshot::channel();
    cx.spawn(async move |cx| {
        let saved: Result<ServerSettings, _> =
            session.call(GET_SETTINGS, serde_json::json!({})).await;
        let before = revision.get();
        let result = match saved {
            Ok(settings)
                if settings.provider_instances.get(&instance) == expected.as_ref()
                    && cx.update(|cx| target.permits(&request, cx)) =>
            {
                send_account_request(&session, request, expected, remove_profile).await
            }
            Ok(_) => Err(tern_core::RpcError::Interrupted),
            Err(error) => Err(error),
        };
        workspace.update(cx, |workspace, cx| {
            if !workspace
                .run(&key)
                .and_then(|run| run.backend.session())
                .is_some_and(|s| s.same_connection(&session))
            {
                return;
            }
            match result {
                Ok(event) => {
                    if (settings_change && before == revision.get())
                        || (!settings_change && target.current(cx).is_some())
                    {
                        workspace.receive(&key, event, cx);
                    }
                    let _ = reply.send(Ok(()));
                }
                Err(error) => {
                    if settings_change && target.current(cx).is_some() {
                        workspace.receive(
                            &key,
                            Event::CommandFailed(
                                Refused::request(Attempt::Change, None),
                                error.to_string(),
                            ),
                            cx,
                        );
                    }
                    let detail = match &error {
                        tern_core::RpcError::Failed(value) => value
                            .get("detail")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.trim().is_empty()),
                        _ => None,
                    };
                    let _ =
                        reply.send(Err(detail.map_or_else(|| error.to_string(), str::to_owned)));
                }
            }
        });
    })
    .detach();
    Some(answer)
}

async fn send_account_request(
    session: &tern_backend::Session,
    request: AccountRequest,
    expected: Option<serde_json::Value>,
    remove_profile: bool,
) -> Result<Event, tern_core::RpcError> {
    use tern_protocol::provider_setup::{
        AUTH_LOGOUT, AUTH_REMOVE_METHOD, AUTH_START, INSTALL_REMOVE, INSTALL_START,
    };
    use tern_protocol::server::{UPDATE_SETTINGS, UpdateSettingsInput};
    let settings = match request {
        // The server rejects a concurrent creation of the same Google slug.
        AccountRequest::Add(id, value) => UpdateSettingsInput {
            patch: Default::default(),
            provider_instance_mutation: Some(serde_json::json!({
                "operation":"create","instanceId":id,"instance":value
            })),
        },
        AccountRequest::Update(id, value) => UpdateSettingsInput::upsert_instance(&id, value),
        // A distinct operation makes older servers reject profile removal
        // rather than silently forgetting the settings without signing out.
        AccountRequest::Remove(id) if remove_profile => UpdateSettingsInput {
            patch: Default::default(),
            provider_instance_mutation: Some(serde_json::json!({
                "operation":"removeManagedGoogle","instanceId":id,"expected":expected
            })),
        },
        AccountRequest::Remove(id) => UpdateSettingsInput::remove_instance(&id),
        AccountRequest::Select(input, _) => {
            let instance = input.instance_id.clone();
            let auth = session
                .call(tern_protocol::provider_setup::AUTH_SELECT_ACCOUNT, input)
                .await?;
            return Ok(Event::ProviderAuth(instance, auth));
        }
        AccountRequest::Setup(call) => {
            let id = call.instance().to_owned();
            let auth = match call {
                SetupCall::SignIn(input) => session.call(AUTH_START, input).await?,
                SetupCall::RemoveAccount(input) => session.call(AUTH_REMOVE_METHOD, input).await?,
                SetupCall::SignOut(input) => session.call(AUTH_LOGOUT, input).await?,
                SetupCall::Install(input) => {
                    return session
                        .call(INSTALL_START, input)
                        .await
                        .map(|s| Event::ProviderInstall(id, s));
                }
                SetupCall::RemoveInstall(input) => {
                    return session
                        .call(INSTALL_REMOVE, input)
                        .await
                        .map(|s| Event::ProviderInstall(id, s));
                }
                _ => return Err(tern_core::RpcError::Interrupted),
            };
            return Ok(Event::ProviderAuth(id, auth));
        }
    };
    session
        .call(UPDATE_SETTINGS, settings)
        .await
        .map(Event::Settings)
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
