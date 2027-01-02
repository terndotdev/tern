//! The active server's providers and their setup, as the AI services
//! settings reach them.

use super::*;
use tern_backend::SetupCall;
use tern_providers::shell::Shell;
use tern_providers_view::host::{
    AccountRequest, AccountServer, Asks, ProvidersState, ServerAsk, SetupReply,
};
use tern_ui::Sends;

impl Workspace {
    /// Shows the active server's providers on the settings page.
    pub(super) fn show_providers(&self, cx: &mut Context<Self>) {
        let shown = self.providers_shown(cx);
        let content = &self.stage.pages.providers;
        content.update(cx, |content, cx| content.show_providers(shown, cx));
    }

    /// `None` without a server.
    fn providers_shown(&self, cx: &Context<Self>) -> Option<ProvidersState> {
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
            asks: self.asks_of_provider(server.id(), cx),
        })
    }

    /// What the user asks of `server` in the providers views.
    fn asks_of_provider(&self, server: ServerId, cx: &Context<Self>) -> Sends<ServerAsk> {
        let named = move |ask| (server, ask);
        self.door.telling(named, Self::take_server_ask, cx)
    }

    fn take_server_ask(&mut self, (server, ask): (ServerId, ServerAsk), cx: &mut Context<Self>) {
        let on_screen = self.servers().active().map(state::Server::id) == Some(server);
        match ask {
            ServerAsk::SaveInstance { instance, settings } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.save_provider_instance(&instance, settings);
                }
            }
            ServerAsk::Setup(call, reply) => {
                let Some(backend) = self.runs.backend(server) else {
                    return;
                };
                let answer = backend.provider_setup(call);
                cx.background_spawn(async move {
                    if let Ok(answer) = answer.await {
                        let _ = reply.send(answer);
                    }
                })
                .detach();
            }
            ServerAsk::Account(change, reply) => {
                let (target, request) = *change;
                self.change_account(target, request, reply, cx);
            }
            // These are of the server on screen, so once it is another the card was left.
            ServerAsk::Check { .. } | ServerAsk::InstallClaude(_) if !on_screen => {}
            ServerAsk::Check { instance, input } => {
                self.take(Input::CheckProvider { instance, input }, cx);
            }
            ServerAsk::InstallClaude(ask) => self.ask_claude_install(ask, cx),
        }
    }

    /// Whether what goes to the server at `key` still goes over `session`.
    fn goes_over(&self, key: &ServerKey, session: &tern_backend::Session) -> bool {
        self.run(key)
            .and_then(|run| run.backend.session())
            .is_some_and(|now| now.same_connection(session))
    }

    /// The ordinary backend queue follows reconnects. A confirmation must
    /// reach only the socket that supplied the dialog's settings.
    fn change_account(
        &mut self,
        target: AccountServer,
        request: AccountRequest,
        reply: SetupReply,
        cx: &mut Context<Self>,
    ) {
        use tern_protocol::server::{GET_SETTINGS, ServerSettings};
        let Some(shown) = target.current(cx) else {
            return;
        };
        let Some(session) = shown.session.clone() else {
            return;
        };
        let key = ServerKey(shown.origin.clone());
        if !self.goes_over(&key, &session) {
            return;
        }
        let instance = match &request {
            AccountRequest::Add(id, _)
            | AccountRequest::Update(id, _)
            | AccountRequest::Remove(id) => id.as_str(),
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
        cx.spawn(async move |this, cx| {
            let saved: Result<ServerSettings, _> =
                session.call(GET_SETTINGS, serde_json::json!({})).await;
            let before = this.read_with(cx, |this, _| this.settings_revision(&key));
            let Ok(before) = before else {
                return;
            };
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
            let _ = this.update(cx, |this, cx| {
                if !this.goes_over(&key, &session) {
                    return;
                }
                match result {
                    Ok(event) => {
                        if (settings_change && before == this.settings_revision(&key))
                            || (!settings_change && target.current(cx).is_some())
                        {
                            this.receive(&key, event, cx);
                        }
                        let _ = reply.send(Ok(()));
                    }
                    Err(error) => {
                        if settings_change && target.current(cx).is_some() {
                            this.receive(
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
                        let _ = reply
                            .send(Err(detail.map_or_else(|| error.to_string(), str::to_owned)));
                    }
                }
            });
        })
        .detach();
    }
}

/// What the user asks in the providers views, whichever server is on screen.
pub(super) fn asks(door: &Door, cx: &Context<Workspace>) -> Asks {
    Asks {
        accounts: door.telling(|ask| ask, Workspace::ask_accounts, cx),
        show_accounts: door.sending(
            |()| (),
            |this, (), window, cx| this.open_claude_accounts(window, cx),
            cx,
        ),
    }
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

#[cfg(test)]
mod tests {
    use gpui_kit::{App, TestAppContext};

    // Not all of it, as GPUI's `test` would take the place of Rust's.
    use crate::workspace::{ServerKey, test_support};
    use tern_backend::{Backend, Recorded};
    use tern_core::Shell;
    use tern_protocol::usage_limits::RefreshProvidersInput;
    use tern_providers_view::host::ServerAsk;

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
            let content = workspace.read(cx).stage.pages.providers.read(cx);
            let asks = content.providers().unwrap().asks.clone();
            let instance = "codex".into();
            asks.send(ServerAsk::Check { instance, input }, cx);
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

    #[test]
    fn what_is_saved_goes_to_the_server_it_was_drawn_for() {
        test_support::run_in_scratch(&format!("{}::saved_in_scratch", module_path!()));
    }

    #[gpui_kit::test]
    #[ignore = "runs in the subprocess with a scratch home"]
    fn saved_in_scratch(cx: &mut TestAppContext) {
        let (workspace, cx) = test_support::open_window(cx);
        let [(one, mut of_one), (two, mut of_two)] = [3775, 3776].map(|port| {
            let key = ServerKey(format!("ws://127.0.0.1:{port}"));
            let (backend, requests) = Backend::record_requests();
            workspace.update(cx, |this, cx| {
                this.add_server(&key, backend, Shell::default(), cx);
            });
            (key, requests)
        });
        let refreshing = |cx: &App| {
            let content = workspace.read(cx).stage.pages.providers.read(cx);
            content.providers().unwrap().refreshing.len()
        };
        workspace.update(cx, |this, cx| this.switch_to(&one, cx));
        let asks = workspace.read_with(cx, |this, cx| {
            let content = this.stage.pages.providers.read(cx);
            content.providers().unwrap().asks.clone()
        });
        workspace.update(cx, |this, cx| this.switch_to(&two, cx));
        let _ = (of_one(), of_two());

        let (instance, settings) = ("codex".to_owned(), serde_json::json!({}));
        cx.update(|_, cx| {
            let check = ServerAsk::Check {
                instance: instance.clone(),
                input: RefreshProvidersInput::default(),
            };
            asks.send(check, cx);
            asks.send(ServerAsk::SaveInstance { instance, settings }, cx);
        });
        // What a card shows is of the server on screen, so the other's is not checked.
        cx.update(|_, cx| assert_eq!(refreshing(cx), 0));
        cx.run_until_parked();
        assert!(matches!(of_one()[..], [Recorded::Settings(_)]));
        assert!(of_two().is_empty());
    }
}
