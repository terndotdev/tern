//! The active server's providers and their setup, as the AI services
//! settings reach them.

use super::*;
use tern_backend::SetupCall;
use tern_protocol::usage_limits::RefreshProvidersInput;
use tern_providers::shell::Shell;
use tern_providers_view::host::{AccountRequest, AccountServer, Host, ProvidersState};
use tokio::sync::oneshot;

impl Workspace {
    /// Shows the active server's providers on the settings page.
    pub(super) fn show_providers(&self, cx: &mut Context<Self>) {
        let shown = self.providers_shown();
        let content = &self.stage.pages.providers;
        content.update(cx, |content, cx| content.show_providers(shown, cx));
    }

    /// `None` without a server.
    fn providers_shown(&self) -> Option<ProvidersState> {
        let (Some(key), Some(server), Some(run)) = (
            self.servers().active_key(),
            self.servers().active(),
            self.active_run(),
        ) else {
            return None;
        };
        let local = local_server::is_loopback(key.origin());
        let config = server.config();
        let saved = config
            .map(|config| config.settings.provider_instances.clone())
            .unwrap_or_default();
        let providers = config.map(|config| config.providers.clone());
        let server_name = (!local).then(|| self.state.server_name(key)).flatten();
        Some(ProvidersState {
            session: run.backend.session(),
            scope: Default::default(),
            origin: key.origin().to_owned(),
            connected: self.is_connected(),
            local,
            server_name,
            providers,
            saved,
            setup: server.provider_setup().clone(),
            refreshing: server.checked().cloned().collect(),
            registrations: server
                .registrations()
                .map(|(instance, registration)| (instance.clone(), registration))
                .collect(),
            // Anthropic's command, whatever a debug build runs in its place.
            claude_install_command: tern_providers::claude_install::command(
                config.and_then(|config| config.environment.as_ref()),
            )
            .to_owned(),
            shell: Shell::of(config.and_then(|config| config.environment.as_ref())),
        })
    }

    fn active_backend_clone(&self) -> Option<Backend> {
        self.backend().cloned()
    }

    /// Asks the active server to check `instance` with `input`, as its card's
    /// refresh does, and shows the card checking until the server answers.
    fn refresh_card(
        &mut self,
        instance: String,
        input: RefreshProvidersInput,
        cx: &mut Context<Self>,
    ) {
        self.take(Input::CheckProvider { instance, input }, cx);
    }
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
        agent_minutes: crate::settings_page::agent_minutes,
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
    let server = workspace.read(cx).servers().get(&key)?;
    let run = workspace.read(cx).runs.of(server)?;
    if !run.backend.session()?.same_connection(&session) {
        return None;
    }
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
        let before = workspace.read_with(cx, |workspace, _| workspace.settings_revision(&key));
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
                    if (settings_change && before == workspace.settings_revision(&key))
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

#[cfg(test)]
mod tests {
    use gpui_kit::{App, TestAppContext};

    // Not all of it, as GPUI's `test` would take the place of Rust's.
    use super::RefreshProvidersInput;
    use crate::workspace::test_support;

    #[test]
    fn a_card_shows_its_check_until_the_server_can_answer_no_more() {
        test_support::run_in_scratch(&format!("{}::card_in_scratch", module_path!()));
    }

    #[gpui_kit::test]
    #[ignore = "runs in the subprocess with a scratch home"]
    fn card_in_scratch(cx: &mut TestAppContext) {
        let (workspace, cx) = test_support::open_window(cx);
        let checked = |cx: &App| {
            let content = workspace.read(cx).stage.pages.providers.read(cx);
            let shown = content.providers().unwrap();
            shown.refreshing.iter().cloned().collect::<Vec<_>>()
        };
        cx.update(|_, cx| {
            let input = RefreshProvidersInput::default();
            workspace.update(cx, |this, cx| this.refresh_card("codex".into(), input, cx));
        });
        // The views hear of it as that update ends, before the server can answer.
        cx.update(|_, cx| assert_eq!(checked(cx), ["codex"]));
        // The fake server drops the question, as a connection that ends does.
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(checked(cx), Vec::<String>::new());
            assert!(workspace.read(cx).state.failure().is_none());
        });
    }
}
