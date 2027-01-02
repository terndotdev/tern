//! The providers section of Settings, with summaries that open the settings
//! and account controls for Codex, Claude Code and Antigravity.
//!
//! Ported from `ProviderSettingsPanel.tsx`, `ProviderInstanceCard.tsx`,
//! `ProviderAuthenticationSection.tsx`, `ProviderSetupSection.tsx`,
//! `ProviderModelsSection.tsx`, `CodexSetupSection.tsx` and
//! `ChatGptAccountPicker.tsx` in `upstream/apps/web/src/components/settings`,
//! laid out as the rest of tern's settings. What each card shows and offers
//! is decided in `tern_providers::provider_settings`.

#[cfg(test)]
mod account_dialog_tests;
mod account_usage;
pub mod accounts;
mod add_account;
mod claude_install;
mod local_acp;
mod login;
mod navigation;
mod order;
mod registrations;

pub use navigation::{AccountPageAsk, AccountPageChanged};

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{AlertDialog, DialogFooter};
use gpui_kit::component::input::{Input, InputContentType, InputEvent, InputState};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::Value;
use tern_core::Unique;
use tern_protocol::provider_setup::{
    AuthInteraction, AuthMethod, AuthRespondInput, AuthResponse, AuthStartInput, BrowserAction,
    CredentialField, FlowInput, InstallCancelInput, InstallPhase, SetupInput,
};
use tern_protocol::server::ServerProvider;
use tern_providers::accounts as provider_accounts;
use tern_providers::claude_shown::AccountAsk;
use tern_providers::provider_settings::{
    self as settings, AccountAction, AccountLine, AccountPage, AuthMethodLabel, CodexMode,
    GoogleMode, GoogleVia, InstallAction, InstallLine, KnownMessage, PathCheck, Service, Status,
    Tone,
};

use crate::content::{Changed, Content};
use crate::host::{
    AccountRequest, AccountServer, ProvidersState, ServerAsk, SetupAnswer, SetupState,
};
use crate::minutes_setting::{self, Item as Minutes};
use crate::prefs::Prefs;
use crate::text::{ProviderStrings, t};
use crate::usage::{codex_icon, provider_icon};
use tern_backend::SetupCall;
use tern_ui::Sends;
use tern_ui::look::{self, Lucide};

fn pt(cx: &App) -> &'static ProviderStrings {
    &t(cx).providers
}

/// The index of a service's field among [`ProvidersView::paths`].
fn slot(service: Service) -> usize {
    match service {
        Service::Codex => 0,
        Service::Claude => 1,
        Service::Google => 2,
    }
}

fn name(service: Service) -> &'static str {
    match service {
        Service::Codex => "Codex",
        Service::Claude => "Claude Code",
        Service::Google => "Antigravity",
    }
}

fn maker(service: Service, cx: &App) -> &'static str {
    let pt = pt(cx);
    match service {
        Service::Codex => pt.maker_codex,
        Service::Claude => pt.maker_claude,
        Service::Google => pt.maker_google,
    }
}

/// What the server on screen says of one of its agents' times.
type AgentMinutes = Rc<dyn Fn(Minutes, &App) -> minutes_setting::Shown>;

/// The providers, as the settings page shows them.
pub struct ProvidersView {
    content: Entity<Content>,
    minutes: AgentMinutes,
    /// Each service's binary path, as typed.
    paths: [Entity<InputState>; 3],
    /// The saved path each field was last filled from, so a path saved
    /// elsewhere replaces what it shows.
    filled: [Option<Option<String>>; 3],
    /// What checking each saved path found, and the path it checked.
    checks: [Option<(Option<String>, PathCheck)>; 3],
    /// The instances whose models are listed.
    models_open: HashSet<String>,
    /// The fields of the sign-in step that asks for them, by field name.
    credentials: HashMap<String, Entity<InputState>>,
    /// The step [`Self::credentials`] belong to.
    credentials_for: Option<String>,
    /// The external terminal found on this computer, if any.
    launcher: Option<login::Terminal>,
    /// A local terminal can outlive the connection that opened it.
    logins: HashMap<String, login::Attempt>,
    /// What the user types into a sign-in's terminal.
    terminal: Entity<InputState>,
    /// Instances with a step on its way, whose controls wait for it.
    busy: HashSet<String>,
    /// Why an instance's last step failed.
    errors: HashMap<String, SharedString>,
    /// The accounts Claude Code keeps on this computer.
    accounts: Entity<accounts::ClaudeAccountsView>,
    navigation: navigation::AccountNavigation,
    drop_marker: Option<order::DropMarker>,
    _subscriptions: Vec<Subscription>,
}

impl ProvidersView {
    pub fn new(
        content: Entity<Content>,
        minutes: impl Fn(Minutes, &App) -> minutes_setting::Shown + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let automatic = t(cx).automatic;
        let paths =
            Service::ALL.map(|_| cx.new(|cx| InputState::new(window, cx).placeholder(automatic)));
        let mut subscriptions = Vec::new();
        for service in Service::ALL {
            subscriptions.push(cx.subscribe_in(
                &paths[slot(service)],
                window,
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        let typed = input.read(cx).value().to_string();
                        this.save_path(service, Some(typed), cx);
                    }
                },
            ));
        }
        let terminal =
            cx.new(|cx| InputState::new(window, cx).placeholder(pt(cx).terminal_placeholder));
        subscriptions.push(cx.subscribe_in(
            &terminal,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let typed = input.read(cx).value().to_string();
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                    this.type_into_terminal(typed, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &content,
            window,
            |this, _, changed: &Changed, window, cx| {
                if *changed == Changed::Providers {
                    this.fill_paths(window, cx);
                }
                cx.notify();
            },
        ));
        // Placeholders in the language the user picks.
        subscriptions.push(cx.observe_global_in::<Prefs>(window, |this, window, cx| {
            let automatic = t(cx).automatic;
            for path in &this.paths {
                path.update(cx, |input, cx| input.set_placeholder(automatic, window, cx));
            }
            let typing = pt(cx).terminal_placeholder;
            this.terminal
                .update(cx, |input, cx| input.set_placeholder(typing, window, cx));
        }));
        let terminal_search = cx.background_spawn(async { login::Terminal::find() });
        cx.spawn(async move |this, cx| {
            if let Some(launcher) = terminal_search.await {
                let _ = this.update(cx, |this, cx| {
                    this.launcher = Some(launcher);
                    cx.notify();
                });
            }
        })
        .detach();
        let accounts = accounts::ClaudeAccountsView::new;
        let accounts = cx.new(|cx| accounts(content.clone(), window, cx));
        let mut view = Self {
            content,
            minutes: Rc::new(minutes),
            launcher: None,
            logins: HashMap::new(),
            paths,
            filled: Default::default(),
            checks: Default::default(),
            models_open: HashSet::new(),
            credentials: HashMap::new(),
            credentials_for: None,
            terminal,
            busy: HashSet::new(),
            errors: HashMap::new(),
            accounts,
            navigation: navigation::AccountNavigation::new(cx),
            drop_marker: None,
            _subscriptions: subscriptions,
        };
        view.fill_paths(window, cx);
        view
    }

    /// The providers of the server on screen, once the window said.
    fn shown(&self, cx: &App) -> Option<ProvidersState> {
        self.content.read(cx).providers().cloned()
    }

    /// Fills each path field with its saved path, unless the user is typing
    /// in it.
    fn fill_paths(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.shown(cx) else {
            return;
        };
        for service in Service::ALL {
            let saved = saved_path(&state, service);
            let index = slot(service);
            if self.filled[index].as_ref() == Some(&saved) {
                continue;
            }
            let input = &self.paths[index];
            if input.focus_handle(cx).is_focused(window) {
                continue;
            }
            self.filled[index] = Some(saved.clone());
            input.update(cx, |input, cx| {
                input.set_value(saved.unwrap_or_default(), window, cx)
            });
        }
    }

    /// [`save_path_on`] of the server on screen.
    fn save_path(&mut self, service: Service, path: Option<String>, cx: &mut Context<Self>) {
        if let Some(state) = self.shown(cx) {
            save_path_on(&state, service, path, cx);
        }
    }

    /// Lets the user pick the service's binary, and saves it on the server that is on screen
    /// as the dialog opens.
    fn choose_path(&mut self, service: Service, window: &mut Window, cx: &mut Context<Self>) {
        let Some(opened) = self.shown(cx) else {
            return;
        };
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some((pt(cx).choose_binary)(name(service)).into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.first() else {
                return;
            };
            let path = path.to_string_lossy().into_owned();
            let _ = this.update_in(cx, |this, window, cx| {
                this.take_path(opened, service, path, window, cx);
            });
        })
        .detach();
    }

    /// Takes the binary that was picked in a dialog on the server of `opened`.
    fn take_path(
        &mut self,
        opened: ProvidersState,
        service: Service,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = self.shown(cx).filter(|now| now.origin == opened.origin);
        // The field is that of the server on screen.
        if now.is_some() {
            let field = &self.paths[slot(service)];
            field.update(cx, |input, cx| input.set_value(path.clone(), window, cx));
        }
        save_path_on(&now.unwrap_or(opened), service, Some(path), cx);
    }

    /// Sends a setup step for an instance and shows why it failed, if it
    /// did.
    fn run(&mut self, call: SetupCall, cx: &mut Context<Self>) {
        self.run_on(None, call, cx);
    }

    fn run_on(&mut self, server: Option<&AccountServer>, call: SetupCall, cx: &mut Context<Self>) {
        let instance = call.instance().to_owned();
        let answer = match server {
            Some(server) => server.send(AccountRequest::Setup(call), cx),
            None => self.shown(cx).map(|state| state.set_up(call, cx)),
        };
        self.follow_step(server.cloned(), instance, answer, cx);
    }

    fn follow_step(
        &mut self,
        server: Option<AccountServer>,
        instance: String,
        answer: Option<SetupAnswer>,
        cx: &mut Context<Self>,
    ) {
        let Some(answer) = answer else {
            return;
        };
        self.logins.remove(&instance);
        self.busy.insert(instance.clone());
        self.errors.remove(&instance);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.busy.remove(&instance);
                if server.is_some_and(|s| s.current(cx).is_none()) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        this.errors.insert(instance, server_text(&error, cx).into());
                    }
                    Err(_) => {
                        this.errors.insert(instance, pt(cx).setup_failed.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Sends what the user typed to the sign-in terminal that waits for it.
    fn type_into_terminal(&mut self, typed: String, cx: &mut Context<Self>) {
        let Some(state) = self.shown(cx) else {
            return;
        };
        let providers = state.providers.clone().unwrap_or_default();
        let instances = Service::ALL
            .into_iter()
            .flat_map(|service| provider_accounts::instances(service, &providers, &state.saved));
        for instance in instances.map(|instance| instance.id) {
            let Some(auth) = state
                .setup
                .get(&instance)
                .and_then(|setup| setup.auth.as_ref())
            else {
                continue;
            };
            if let (Some(flow), Some(AuthInteraction::Terminal { id, .. })) =
                (auth.flow_id.clone(), auth.interaction.as_ref())
            {
                let mut data = typed.clone();
                data.push('\r');
                let input = AuthRespondInput {
                    instance_id: instance.clone(),
                    flow_id: flow,
                    interaction_id: id.clone(),
                    response: AuthResponse::Terminal {
                        data: data.chars().take(4_096).collect(),
                    },
                };
                self.run(SetupCall::Respond(input), cx);
                return;
            }
        }
    }

    /// Opens the sign-in page, agreeing to it first when the provider asks.
    fn open_page(&mut self, instance: &str, url: String, copy: bool, cx: &mut Context<Self>) {
        if copy {
            cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
        }
        if let Some(state) = self.shown(cx)
            && let Some(auth) = state
                .setup
                .get(instance)
                .and_then(|setup| setup.auth.as_ref())
            && let (
                Some(flow),
                Some(AuthInteraction::Browser {
                    id,
                    requires_consent: true,
                    ..
                }),
            ) = (auth.flow_id.clone(), auth.interaction.as_ref())
        {
            let input = AuthRespondInput {
                instance_id: instance.to_owned(),
                flow_id: flow,
                interaction_id: id.clone(),
                response: AuthResponse::Browser {
                    action: BrowserAction::Accept,
                },
            };
            self.run(SetupCall::Respond(input), cx);
        }
        // Only web pages: the server supplies the address.
        if !copy && (url.starts_with("https://") || url.starts_with("http://")) {
            cx.open_url(&url);
        }
    }

    fn act(
        &mut self,
        service: Service,
        instance: String,
        action: AccountAction,
        local_server: Option<&AccountServer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let flow = self.shown(cx).and_then(|state| {
            state
                .setup
                .get(&instance)
                .and_then(|setup| setup.auth.as_ref())
                .and_then(|auth| auth.flow_id.clone())
        });
        match action {
            AccountAction::SignIn | AccountAction::RetrySignIn | AccountAction::ChangeAccount => {
                let input = AuthStartInput {
                    instance_id: instance,
                    method_id: None,
                };
                self.run(SetupCall::SignIn(input), cx);
            }
            AccountAction::ChooseAccount => self.open_picker(instance, window, cx),
            AccountAction::OpenPage(url) => self.open_page(&instance, url, false, cx),
            AccountAction::CopyLink(url) => self.open_page(&instance, url, true, cx),
            AccountAction::Cancel => {
                if let Some(flow_id) = flow {
                    let input = FlowInput {
                        instance_id: instance,
                        flow_id,
                    };
                    self.run(SetupCall::CancelSignIn(input), cx);
                }
            }
            AccountAction::SignOut => self.confirm_sign_out(service, instance, window, cx),
            AccountAction::RunLogin => {
                if let Some(server) = local_server {
                    self.run_login(server, service, &instance, cx);
                }
            }
            AccountAction::OpenDocs(url) => {
                if url.starts_with("https://") || url.starts_with("http://") {
                    cx.open_url(&url);
                }
            }
        }
    }

    fn confirm_sign_out(
        &mut self,
        service: Service,
        instance: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.shown(cx) else { return };
        let mut server = AccountServer::new(&state, Some(&instance));
        server.sign_out =
            settings::provider(state.providers.as_deref().unwrap_or_default(), &instance)
                .and_then(|p| p.auth.clone());
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let server = server.clone();
            let (view, instance, pt) = (view.clone(), instance.clone(), pt(cx));
            tern_ui::surfaces::alert(alert, cx)
                .title((pt.sign_out_title)(name(service)))
                .description(pt.sign_out_body)
                .ok_text(pt.sign_out)
                .cancel_text(t(cx).cancel)
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let input = SetupInput {
                        instance_id: instance.clone(),
                    };
                    let _ = view.update(cx, |view, cx| {
                        view.run_on(Some(&server), SetupCall::SignOut(input), cx)
                    });
                    true
                })
        });
    }

    fn install_action(
        &mut self,
        service: Service,
        instance: String,
        action: InstallAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = SetupInput {
            instance_id: instance.clone(),
        };
        match action {
            InstallAction::Install
            | InstallAction::Update
            | InstallAction::Reinstall
            | InstallAction::RetryInstall
            | InstallAction::InstallManaged => self.run(SetupCall::Install(input), cx),
            InstallAction::Cancel => {
                let operation = self.shown(cx).and_then(|state| {
                    state
                        .setup
                        .get(&instance)
                        .and_then(|setup| setup.install.as_ref())
                        .and_then(|install| install.operation_id.clone())
                });
                if let Some(operation_id) = operation {
                    let input = InstallCancelInput {
                        instance_id: instance,
                        operation_id,
                    };
                    self.run(SetupCall::CancelInstall(input), cx);
                }
            }
            InstallAction::Remove => {
                let Some(state) = self.shown(cx) else { return };
                let server = AccountServer::new(&state, Some(&instance));
                let view = cx.weak_entity();
                window.open_alert_dialog(cx, move |alert, _, cx| {
                    let server = server.clone();
                    let (view, instance, pt) = (view.clone(), instance.clone(), pt(cx));
                    let (title, body) = if service == Service::Claude {
                        (pt.claude_sdk_remove_title, pt.claude_sdk_remove_body)
                    } else {
                        (pt.remove_runtime_title, pt.remove_runtime_body)
                    };
                    tern_ui::surfaces::alert(alert, cx)
                        .title(title)
                        .description(body)
                        .ok_text(t(cx).remove)
                        .cancel_text(t(cx).cancel)
                        .ok_variant(ButtonVariant::Danger)
                        .show_cancel(true)
                        .on_ok(move |_, _, cx| {
                            let input = SetupInput {
                                instance_id: instance.clone(),
                            };
                            let _ = view.update(cx, |view, cx| {
                                view.run_on(Some(&server), SetupCall::RemoveInstall(input), cx)
                            });
                            true
                        })
                });
            }
        }
    }

    /// Asks before adding the default Antigravity instance:
    /// local `agy` CLI mode on this Mac, or the server-managed runtime remotely.
    fn confirm_add_google(server: AccountServer, local: bool, window: &mut Window, cx: &mut App) {
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let pt = pt(cx);
            let server = server.clone();
            tern_ui::surfaces::alert(alert, cx)
                .title(pt.add_google_title)
                .description(pt.add_google_body)
                .ok_text(pt.add)
                .cancel_text(t(cx).cancel)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let mode = if local {
                        GoogleMode::Existing
                    } else {
                        GoogleMode::Managed
                    };
                    let (id, instance) = settings::google_to_add_in(mode);
                    server.send(AccountRequest::Add(id.into(), instance), cx);
                    true
                })
        });
    }

    /// Confirms removal from the primary Antigravity card.
    fn confirm_remove_google(
        server: AccountServer,
        instance: String,
        window: &mut Window,
        cx: &mut App,
    ) {
        Self::confirm_remove_instance(server, instance, None, window, cx);
    }

    /// Opens the ChatGPT account picker for Codex.
    fn open_picker(&mut self, instance: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.shown(cx) else { return };
        let server = AccountServer::new(&state, Some(&instance));
        let methods = state
            .setup
            .get(&instance)
            .and_then(|setup| setup.auth.as_ref())
            .and_then(|auth| auth.methods.clone())
            .unwrap_or_default();
        let picker = cx.new(|_| AccountPicker {
            chosen: settings::picked_account(&methods, None),
            methods,
        });
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let pt = pt(cx);
            let state = picker.read(cx);
            let chosen = state.chosen.clone();
            let removable = state
                .methods
                .iter()
                .any(|method| method.id == chosen && method.can_remove == Some(true));
            let (start, remove) = (view.clone(), view.clone());
            let mut start_server = server.clone();
            // The last option ("another account") is also offered by
            // older servers that do not list it among their profiles.
            start_server.method = state.methods.iter().find(|m| m.id == chosen).cloned();
            let remove_server = start_server.clone();
            let (start_instance, remove_instance) = (instance.clone(), instance.clone());
            let (start_chosen, remove_chosen) = (chosen.clone(), chosen.clone());
            let remove_picker = picker.clone();
            tern_ui::surfaces::dialog(dialog, pt.picker_title, picker.clone(), cx).footer(
                DialogFooter::new()
                    .when(removable, |footer| {
                        footer.child(
                            Button::new("picker-remove")
                                .ghost()
                                .label(pt.picker_remove)
                                .on_click(move |_, _, cx| {
                                    if remove_server.current(cx).is_none() {
                                        return;
                                    }
                                    let input =
                                        tern_protocol::provider_setup::AuthRemoveMethodInput {
                                            instance_id: remove_instance.clone(),
                                            method_id: remove_chosen.clone(),
                                        };
                                    let _ = remove.update(cx, |view, cx| {
                                        view.run_on(
                                            Some(&remove_server),
                                            SetupCall::RemoveAccount(input),
                                            cx,
                                        )
                                    });
                                    remove_picker.update(cx, |picker, cx| {
                                        picker.methods.retain(|method| method.id != remove_chosen);
                                        picker.chosen =
                                            settings::picked_account(&picker.methods, None);
                                        cx.notify();
                                    });
                                }),
                        )
                    })
                    .child(tern_ui::surfaces::dialog_cancel(t(cx).cancel))
                    .child(
                        Button::new("picker-continue")
                            .primary()
                            .icon(codex_icon(14., cx))
                            .label(pt.picker_continue)
                            .on_click(move |_, window, cx| {
                                if start_server.current(cx).is_none() {
                                    return;
                                }
                                let input = AuthStartInput {
                                    instance_id: start_instance.clone(),
                                    method_id: Some(start_chosen.clone()),
                                };
                                let _ = start.update(cx, |view, cx| {
                                    view.run_on(Some(&start_server), SetupCall::SignIn(input), cx)
                                });
                                window.close_dialog(cx);
                            }),
                    ),
            )
        });
    }

    /// The card of one of `service`'s instances. `primary` is the original first,
    /// which holds the settings the service's instances share; the others
    /// are accounts added beside it.
    fn card(
        &mut self,
        service: Service,
        card: provider_accounts::order::Card,
        reorder: Option<order::Row>,
        state: &ProvidersState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let providers = state.providers.as_deref().unwrap_or_default();
        let provider_accounts::order::Card { instance, primary } = card;
        let id = instance.id.clone();
        let saved = state.saved.get(&id);
        let provider = settings::provider(providers, &id);
        let shadow = service == Service::Codex
            && add_account::shadow::issued(&id)
            && saved.is_some_and(|row| {
                row["driver"] == "codex" && row["config"]["setupMode"] == "shadow"
            });
        let title: SharedString = if primary {
            name(service).into()
        } else {
            provider_accounts::name(saved, provider)
                .unwrap_or_else(|| id.clone())
                .into()
        };
        let driver = driver_of(state, &id, service);
        let enabled = settings::is_enabled(saved, &driver);
        let setup = state.setup.get(&id).cloned().unwrap_or_default();
        if provider.and_then(account_usage::signed_in).is_some() {
            self.logins.remove(&id);
        }
        let busy = self.busy.contains(&id)
            || self.logins.get(&id).is_some_and(login::Attempt::pending)
            || !state.connected;
        let handle = reorder.as_ref().map(|row| row.handle(&title, cx));
        let theme = cx.theme();
        let pt = pt(cx);

        let status = settings::status(provider, enabled);
        let tone = settings::tone(provider, enabled);
        let antigravity = driver == Service::Google.driver();
        let method = (!antigravity)
            .then(|| settings::auth_method(provider))
            .flatten()
            .map(|method| match method {
                AuthMethodLabel::CustomEndpoint => pt.custom_endpoint.to_owned(),
                AuthMethodLabel::Named(name) => name,
            });
        let headline = navigation::status_text(status, pt);
        let version =
            settings::version_label(provider.and_then(|provider| provider.version.as_deref()));
        // What the server said is wrong, under the header.
        let detail = provider
            .filter(|_| {
                !shadow
                    && enabled
                    && !matches!(
                        status,
                        Status::SignedIn
                            | Status::Available
                            // The account row says how to sign in, in the user's language.
                            | Status::SignedOut
                    )
            })
            .and_then(|provider| provider.message.as_deref())
            .map(|message| {
                match (
                    settings::known_message(message),
                    settings::binary_path(saved),
                ) {
                    (Some(KnownMessage::ClaudeCliMissing), Some(path)) => {
                        (pt.claude_cli_missing_at)(&path)
                    }
                    _ => server_text(message, cx),
                }
            })
            .or_else(|| {
                // Upstream's words when the server gives none.
                if shadow {
                    return None;
                }
                let fallback = match status {
                    Status::NotInstalled => pt.not_installed_detail,
                    Status::NeedsAttention => pt.attention_detail,
                    Status::Unavailable => pt.unavailable_detail,
                    Status::Checking if enabled => pt.checking_detail,
                    _ => return None,
                };
                Some(fallback.to_owned())
            });
        let detail_color = match tone {
            Tone::Error => theme.danger,
            Tone::Warning => theme.warning,
            _ => theme.muted_foreground,
        };

        let google_mode = settings::google_mode(saved, provider);
        let show_via_acp = instance.via.is_some()
            && !(service == Service::Google && settings::runs_own_agy(saved, provider));
        // With the Claude Agent SDK's row out of the card, its removal sits by
        // the refresh, as Antigravity's does.
        let sdk_removal = provider
            .filter(|provider| {
                service == Service::Claude
                    && primary
                    && settings::shows_runtime(
                        service,
                        settings::codex_mode(saved),
                        google_mode,
                        provider,
                    )
            })
            .is_some_and(|provider| {
                let custom = settings::binary_path(saved).is_some();
                let install =
                    settings::install(service, provider, setup.install.as_ref(), custom, enabled);
                settings::claude_sdk_removal_in_header(&install)
            });
        let (switch_saved, switch_asks) = (saved.cloned(), state.asks.clone());
        let switch_id = id.clone();
        let switch_driver = driver.clone();
        // The accounts' folders are on this Mac, so only a server here reads
        // them, and their rows are under the original card.
        let shown_accounts = (service == Service::Claude && primary)
            .then(|| self.content.read(cx).accounts().clone());
        let checks_accounts = enabled
            && shown_accounts
                .as_ref()
                .is_some_and(|shown| shown.local && !shown.accounts.is_empty());
        // One check at a time: the server's answer and, on Claude Code's
        // card, the other accounts' checks.
        let refreshing = state.refreshing.contains(&id)
            || shown_accounts.is_some_and(|shown| shown.checks.running());
        let existing_account = (!shadow
            && (service == Service::Google
                || (service == Service::Codex
                    && settings::codex_mode(saved) == CodexMode::Existing)))
            .then_some(provider)
            .flatten()
            .filter(|provider| account_usage::signed_in(provider).is_some());
        let (header_handle, account_handle) = if existing_account.is_some() {
            (None, handle)
        } else {
            (handle, None)
        };
        let header = h_flex()
            .w_full()
            .gap_3()
            .pr_4()
            .when(header_handle.is_none(), |header| header.pl_4())
            .children(header_handle)
            .py_3()
            .child(mark(service, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_baseline()
                            .child(div().text_sm().font_semibold().child(title.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(maker(service, cx)),
                            )
                            .children(version.map(|version| {
                                div()
                                    .text_xs()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.muted_foreground)
                                    .child(version)
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(navigation::status_dot(tone, cx))
                            .child(div().min_w_0().truncate().child(headline))
                            // How it signs in, as a muted label of its own.
                            .when_some(
                                method.filter(|_| {
                                    matches!(status, Status::SignedIn | Status::SignedOut)
                                }),
                                |this, method| {
                                    this.child(
                                        div()
                                            .min_w_0()
                                            .ml_1p5()
                                            .truncate()
                                            .text_color(theme.muted_foreground.opacity(0.8))
                                            .child(method),
                                    )
                                },
                            )
                            // How Antigravity connects, as a detail beside its status.
                            .when(show_via_acp, |this| {
                                this.child(
                                    div()
                                        .flex_none()
                                        .ml_1p5()
                                        .text_color(theme.muted_foreground.opacity(0.8))
                                        .child(pt.via_acp),
                                )
                            }),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .child(
                        look::icon_button(
                            SharedString::from(format!("refresh-{}", id)),
                            Lucide::RefreshCw,
                            pt.refresh,
                        )
                        .loading(refreshing)
                        .disabled(!state.connected || refreshing)
                        .on_click({
                            let (id, asks) = (id.clone(), state.asks.clone());
                            let accounts = self.content.read(cx).asks().accounts.clone();
                            move |_, _, cx| {
                                let input = settings::card_refresh(service, id.clone());
                                let instance = id.clone();
                                asks.send(ServerAsk::Check { instance, input }, cx);
                                if checks_accounts {
                                    accounts.send(AccountAsk::Check, cx);
                                }
                            }
                        }),
                    )
                    .when(sdk_removal, |this| {
                        let id = id.clone();
                        this.child(
                            look::icon_button(
                                SharedString::from(format!("remove-sdk-{id}")),
                                Lucide::Trash,
                                pt.claude_sdk_remove,
                            )
                            .disabled(busy)
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.install_action(
                                        service,
                                        id.clone(),
                                        InstallAction::Remove,
                                        window,
                                        cx,
                                    )
                                },
                            )),
                        )
                    })
                    .when(service == Service::Google && primary, |this| {
                        let id = id.clone();
                        let server = AccountServer::new(state, Some(&id));
                        this.child(
                            look::icon_button("remove-google", Lucide::Trash, pt.remove_google)
                                .disabled(!state.connected)
                                .on_click(move |_, window, cx| {
                                    Self::confirm_remove_google(
                                        server.clone(),
                                        id.clone(),
                                        window,
                                        cx,
                                    )
                                }),
                        )
                    })
                    .when(!primary, |this| {
                        let (id, title) = (id.clone(), title.clone());
                        let server = AccountServer::new(state, Some(&id));
                        this.child(
                            look::icon_button(
                                SharedString::from(format!("remove-{id}")),
                                Lucide::Trash,
                                pt.remove_account,
                            )
                            .disabled(!state.connected)
                            .on_click(move |_, window, cx| {
                                Self::confirm_remove_account(
                                    server.clone(),
                                    id.clone(),
                                    title.clone(),
                                    window,
                                    cx,
                                )
                            }),
                        )
                    })
                    .when(!shadow, |this| {
                        this.child(
                            Switch::new(SharedString::from(format!("enabled-{}", id)))
                                .checked(enabled)
                                .disabled(!state.connected)
                                .tooltip(pt.enabled)
                                .on_change(move |on, _, cx| {
                                    let value = settings::with_enabled(
                                        switch_saved.as_ref(),
                                        &switch_driver,
                                        *on,
                                    );
                                    save(&switch_asks, &switch_id, value, cx);
                                }),
                        )
                    }),
            );

        let mut rows: Vec<AnyElement> = Vec::new();
        // The accounts follow Claude's sign-in, or stand in for it.
        let mut accounts =
            (service == Service::Claude).then(|| self.accounts.clone().into_any_element());
        let offers_extra_instances = primary
            && provider_accounts::adds_instances(service)
            && (service != Service::Google || google_mode == GoogleMode::Managed);
        if shadow {
            if status != Status::SignedIn {
                rows.push(
                    div()
                        .px_4()
                        .pb_3()
                        .child(add_account::shadow::instructions(&id, state.local, cx))
                        .into_any_element(),
                );
            }
            if let Some(provider) = provider {
                rows.push(self.models_row(&id, provider, cx));
            }
            if offers_extra_instances {
                rows.push(self.accounts_row(service, state, true, None, cx));
            }
        } else if let Some(provider) = provider {
            let codex_mode = settings::codex_mode(saved);
            if service == Service::Codex && primary {
                rows.push(self.codex_mode_row(&id, state, codex_mode, busy, cx));
            }
            if service == Service::Google
                && primary
                && state.local
                && instance.via == Some(GoogleVia::Antigravity)
            {
                rows.push(self.google_mode_row(&id, state, google_mode, busy, cx));
            }
            if settings::shows_runtime(service, codex_mode, google_mode, provider) {
                rows.extend(
                    self.runtime_row(service, &id, provider, &setup, saved, enabled, busy, cx),
                );
            }
            rows.push(self.account_row(
                service, &id, provider, &setup, enabled, state, busy, window, cx,
            ));
            let registrations = (service == Service::Codex)
                .then(|| registrations::saved(state, &id))
                .flatten();
            let list = if let Some((auth, saved)) = registrations {
                Some(if saved.is_empty() {
                    help_text(t(cx).accounts.empty, cx)
                } else {
                    self.registrations(
                        state,
                        AccountServer::new(state, Some(&id)),
                        &id,
                        saved,
                        busy || !enabled || auth.phase.is_active(),
                        cx,
                    )
                })
            } else {
                existing_account.and_then(|provider| {
                    account_usage::instance_account(service, provider, account_handle, cx)
                })
            };
            if offers_extra_instances || list.is_some() {
                accounts =
                    Some(self.accounts_row(service, state, offers_extra_instances, list, cx));
            }
            rows.extend(accounts.take());
            rows.push(self.models_row(&id, provider, cx));
        } else if offers_extra_instances {
            rows.push(self.accounts_row(service, state, true, None, cx));
        }
        rows.extend(accounts);
        if primary {
            rows.extend(stop_row(service, &instance, state, &self.minutes, cx));
            rows.push(self.path_row(service, provider, google_mode, enabled, state.local, cx));
        }

        let error = self
            .errors
            .get(&id)
            .cloned()
            .or_else(|| self.logins.get(&id)?.error.clone());
        let theme = cx.theme();
        let card = v_flex()
            .w_full()
            .rounded(px(look::RADIUS_XL))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .overflow_hidden()
            .child(header)
            .children(detail.map(|detail| {
                div()
                    .px_4()
                    .pb_3()
                    .text_xs()
                    .text_color(detail_color)
                    .child(look::with_code(&detail, cx))
            }))
            .children(error.map(|error| {
                div()
                    .px_4()
                    .pb_3()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(error)
            }))
            .children(rows);
        match reorder {
            Some(row) => row
                .target(div().w_full().child(card), self.drop_marker.as_ref(), cx)
                .into_any_element(),
            None => card.into_any_element(),
        }
    }

    fn accounts_row(
        &self,
        service: Service,
        state: &ProvidersState,
        offers_extra_instances: bool,
        list: Option<AnyElement>,
        cx: &App,
    ) -> AnyElement {
        let pt = pt(cx);
        let help = offers_extra_instances.then(|| {
            help_text(
                match service {
                    Service::Google => pt.other_accounts_google,
                    _ => pt.other_accounts_codex,
                },
                cx,
            )
        });
        let add = offers_extra_instances.then(|| {
            let server = AccountServer::new(state, None);
            Button::new(SharedString::from(format!(
                "add-account-{}",
                service.driver()
            )))
            .outline()
            .small()
            .icon(Lucide::UserPlus)
            .label(pt.add_account)
            .disabled(!state.connected)
            .on_click(move |_, window, cx| add_account::open(server.clone(), service, window, cx))
            .into_any_element()
        });
        settings_row(t(cx).accounts.row, help, add, list, cx)
    }

    /// Confirms removal from an additional account card.
    fn confirm_remove_account(
        server: AccountServer,
        instance: String,
        title: SharedString,
        window: &mut Window,
        cx: &mut App,
    ) {
        Self::confirm_remove_instance(server, instance, Some(title), window, cx);
    }

    fn confirm_remove_instance(
        server: AccountServer,
        instance: String,
        name: Option<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut server = server;
        let removes_profile = server
            .current(cx)
            .is_some_and(|state| state.removes_google_profile(&instance));
        if removes_profile {
            server.sign_out = server
                .current(cx)
                .and_then(|state| settings::provider(state.providers.as_deref()?, &instance))
                .and_then(|provider| provider.auth.clone());
        }
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (pt, instance) = (pt(cx), instance.clone());
            let server = server.clone();
            let (title, body) = match &name {
                Some(name) => ((pt.remove_account_title)(name), pt.remove_account_body),
                None => (pt.remove_google_title.to_owned(), pt.remove_google_body),
            };
            tern_ui::surfaces::alert(alert, cx)
                .title(title)
                .description(if removes_profile {
                    pt.remove_google_account_body
                } else {
                    body
                })
                .ok_text(t(cx).remove)
                .cancel_text(t(cx).cancel)
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    if server.current(cx).is_some_and(|state| {
                        state.removes_google_profile(&instance) == removes_profile
                    }) {
                        server.send(AccountRequest::Remove(instance.clone()), cx);
                    }
                    true
                })
        });
    }

    /// Antigravity's card before it was added.
    fn google_to_add(&self, state: &ProvidersState, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let pt = pt(cx);
        h_flex()
            .w_full()
            .gap_3()
            .px_4()
            .py_3()
            .rounded(px(look::RADIUS_XL))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                div()
                    .flex_none()
                    .size(px(32.))
                    .rounded(px(look::RADIUS_LG))
                    .bg(theme.muted)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(provider_icon(Some("antigravity"), 18., cx)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_baseline()
                            .child(div().text_sm().font_semibold().child(name(Service::Google)))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(pt.maker_google),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(pt.google_not_added),
                    ),
            )
            .child(
                Button::new("add-google")
                    .outline()
                    .small()
                    .icon(Lucide::Plus)
                    .label(pt.add_google)
                    .disabled(!state.connected)
                    .on_click({
                        let local = state.local;
                        let server = AccountServer::new(state, Some(Service::Google.driver()));
                        move |_, window, cx| {
                            Self::confirm_add_google(server.clone(), local, window, cx)
                        }
                    }),
            )
            .into_any_element()
    }

    fn codex_mode_row(
        &self,
        instance: &str,
        state: &ProvidersState,
        mode: CodexMode,
        busy: bool,
        cx: &App,
    ) -> AnyElement {
        let pt = pt(cx);
        let theme = cx.theme();
        let options = [
            (CodexMode::Existing, pt.codex_mode_existing),
            (CodexMode::Managed, pt.codex_mode_managed),
        ];
        let segmented = h_flex()
            .p_0p5()
            .gap_0p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background.opacity(0.5))
            .children(options.into_iter().map(|(value, label)| {
                let chosen = value == mode;
                let saved = state.saved.get(instance).cloned();
                let (instance, asks) = (instance.to_owned(), state.asks.clone());
                div()
                    .id(SharedString::from(format!("codex-mode-{value:?}")))
                    .px_2p5()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .map(|this| {
                        if chosen {
                            this.bg(theme.accent)
                                .font_medium()
                                .text_color(theme.accent_foreground)
                        } else {
                            this.text_color(theme.muted_foreground)
                                .hover(|this| this.text_color(theme.foreground))
                        }
                    })
                    .when(!chosen && !busy, |this| {
                        this.on_click(move |_, _, cx| {
                            let value = settings::with_codex_mode(saved.as_ref(), value);
                            save(&asks, &instance, value, cx);
                        })
                    })
                    .child(label)
            }));
        row(
            pt.codex_mode,
            help_text(pt.codex_mode_help, cx),
            segmented.into_any_element(),
            None,
            cx,
        )
    }

    fn google_mode_row(
        &self,
        instance: &str,
        state: &ProvidersState,
        mode: GoogleMode,
        busy: bool,
        cx: &App,
    ) -> AnyElement {
        let pt = pt(cx);
        let theme = cx.theme();
        let options = [
            (GoogleMode::Existing, pt.google_mode_existing),
            (GoogleMode::Managed, pt.google_mode_managed),
        ];
        let segmented = h_flex()
            .p_0p5()
            .gap_0p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background.opacity(0.5))
            .children(options.into_iter().map(|(value, label)| {
                let chosen = value == mode;
                let saved = state.saved.get(instance).cloned();
                let (instance, asks) = (instance.to_owned(), state.asks.clone());
                div()
                    .id(SharedString::from(format!("google-mode-{value:?}")))
                    .px_2p5()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .map(|this| {
                        if chosen {
                            this.bg(theme.accent)
                                .font_medium()
                                .text_color(theme.accent_foreground)
                        } else {
                            this.text_color(theme.muted_foreground)
                                .hover(|this| this.text_color(theme.foreground))
                        }
                    })
                    .when(!chosen && !busy, |this| {
                        this.on_click(move |_, _, cx| {
                            let value = settings::with_google_mode(saved.as_ref(), value);
                            save(&asks, &instance, value, cx);
                        })
                    })
                    .child(label)
            }));
        row(
            pt.google_mode,
            help_text(pt.google_mode_help, cx),
            segmented.into_any_element(),
            None,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn runtime_row(
        &self,
        service: Service,
        instance: &str,
        provider: &ServerProvider,
        setup: &SetupState,
        saved: Option<&Value>,
        enabled: bool,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pt = pt(cx);
        let custom = settings::binary_path(saved).is_some();
        let install = settings::install(service, provider, setup.install.as_ref(), custom, enabled);
        let old_server = provider.setup.is_none();
        // Claude Code's row is the Claude Agent SDK, which the server
        // installs for its adapter; Claude Code itself is the user's own.
        let sdk = service == Service::Claude;
        if sdk && settings::claude_sdk_settled(&install) {
            return None;
        }
        let line: SharedString = if old_server {
            pt.old_server.into()
        } else {
            match &install.line {
                InstallLine::Checking if sdk => pt.claude_sdk_checking.into(),
                InstallLine::UsingLocal(version) if sdk => {
                    (pt.claude_sdk_local)(version.as_deref()).into()
                }
                InstallLine::Managed(version) if sdk => {
                    (pt.claude_sdk_installed)(version.as_deref()).into()
                }
                InstallLine::Checking => pt.runtime_checking.into(),
                InstallLine::Downloading(done, total) => (pt.downloading)(*done, *total).into(),
                InstallLine::Extracting => pt.extracting.into(),
                InstallLine::Verifying => pt.verifying_download.into(),
                InstallLine::Installed => pt.installed.into(),
                InstallLine::UsingLocal(version) => (pt.using_local)(version.as_deref()).into(),
                InstallLine::Managed(version) => (pt.managed_copy)(version.as_deref()).into(),
                InstallLine::CustomUnavailable => pt.custom_unavailable.into(),
                InstallLine::CustomUnchecked => pt.custom_unchecked.into(),
                InstallLine::Download(size) => (pt.download_size)(*size).into(),
                InstallLine::NotInstalled => pt.not_installed.into(),
            }
        };
        let download = match (&install.line, setup.install.as_ref()) {
            (InstallLine::Downloading(_, Some(_)), Some(state)) => state
                .total_bytes
                .filter(|total| *total > 0)
                .map(|total| state.downloaded_bytes as f32 / total as f32),
            _ => None,
        }
        .map(|share| {
            let id = SharedString::from(format!("download-{instance}"));
            look::DownloadArc::new(id, share, line.clone())
        });
        let theme = cx.theme();
        let mut notes: Vec<AnyElement> = Vec::new();
        if let Some(message) = &install.message {
            // A failed install's reason is an error; any other word from
            // the server is a note.
            let failed = setup
                .install
                .as_ref()
                .is_some_and(|install| install.phase == InstallPhase::Failed);
            notes.push(
                div()
                    .text_xs()
                    .text_color(if failed {
                        theme.danger
                    } else {
                        theme.muted_foreground
                    })
                    .child(server_text(message, cx))
                    .into_any_element(),
            );
        }
        let offers_install = install
            .actions
            .iter()
            .any(|action| matches!(action, InstallAction::Install | InstallAction::RetryInstall));
        if sdk && offers_install && !old_server {
            let version = settings::version_label(
                setup
                    .install
                    .as_ref()
                    .and_then(|install| install.version.as_deref()),
            );
            let providers = self.content.read(cx).providers();
            let server = providers.and_then(|state| state.server_name.as_deref());
            notes.push(claude_sdk_consent(version.as_deref(), server, cx));
        }
        if install.cannot_install && !old_server {
            notes.push(
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child(pt.cannot_install)
                    .into_any_element(),
            );
        }
        let actions = if old_server {
            Vec::new()
        } else {
            install.actions
        };
        let controls = h_flex()
            .gap_1p5()
            .children(actions.into_iter().map(|action| {
                let instance = instance.to_owned();
                let id = SharedString::from(format!("install-{}-{action:?}", instance));
                let button = match action {
                    InstallAction::Remove => look::icon_button(
                        id,
                        Lucide::Trash,
                        if sdk {
                            pt.claude_sdk_remove
                        } else {
                            pt.remove_runtime
                        },
                    ),
                    _ => {
                        let label = match action {
                            InstallAction::Install => pt.install,
                            InstallAction::Update => pt.update,
                            InstallAction::Reinstall => pt.reinstall,
                            InstallAction::RetryInstall => pt.retry_install,
                            InstallAction::InstallManaged => pt.install_managed,
                            InstallAction::Cancel | InstallAction::Remove => t(cx).cancel,
                        };
                        Button::new(id).outline().small().label(label)
                    }
                };
                button
                    .disabled(busy && action != InstallAction::Cancel)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.install_action(service, instance.clone(), action, window, cx)
                    }))
            }));
        let (label, help) = if sdk {
            (pt.claude_sdk, pt.claude_sdk_help)
        } else {
            (pt.runtime, pt.runtime_help)
        };
        Some(row(
            label,
            v_flex()
                .gap_0p5()
                .child(help_text(help, cx))
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_xs()
                        .text_color(theme.foreground)
                        .children(download)
                        .child(div().min_w_0().child(line)),
                )
                .into_any_element(),
            controls.into_any_element(),
            (!notes.is_empty()).then(|| v_flex().gap_1p5().children(notes).into_any_element()),
            cx,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn account_row(
        &mut self,
        service: Service,
        instance: &str,
        provider: &ServerProvider,
        setup: &SetupState,
        enabled: bool,
        state: &ProvidersState,
        busy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pt = pt(cx);
        let cli_login = login::offered(state, service, provider, self.launcher.is_some());
        let account = settings::account(service, provider, setup.auth.as_ref(), enabled, cli_login);
        // Claude's sign-in waits while an account is being added, which runs it.
        let busy = busy || (service == Service::Claude && self.content.read(cx).adding().is_some());
        let saved_binary = settings::binary_path(state.saved.get(instance));
        if service == Service::Claude
            && tern_providers::claude_install::offered(provider, enabled, saved_binary.as_deref())
        {
            return claude_install::account_row(state, self.content.read(cx).installing(), cx);
        }
        let registrations = (service == Service::Codex)
            .then(|| registrations::saved(state, instance))
            .flatten()
            .filter(|(_, accounts)| !accounts.is_empty());
        let identity_in_list = match service {
            Service::Google => true,
            Service::Codex => {
                registrations.is_some_and(|(_, saved)| saved.iter().any(|account| account.active))
                    || (account_usage::signed_in(provider).is_some()
                        && settings::codex_mode(state.saved.get(instance)) == CodexMode::Existing)
            }
            Service::Claude => false,
        };
        let line: AnyElement = match &account.line {
            AccountLine::SignedIn(_) if identity_in_list => help_text(pt.signed_in, cx),
            AccountLine::SignedIn(Some(name)) if service == Service::Codex => div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .overflow_hidden()
                .child(crate::email::text_with(
                    &(pt.signed_in_as)(name),
                    registrations::email(name),
                ))
                .into_any_element(),
            AccountLine::SignedIn(Some(name)) => help_text(&(pt.signed_in_as)(name), cx),
            AccountLine::SignedIn(None) => help_text(pt.signed_in, cx),
            AccountLine::Starting => help_text(pt.starting, cx),
            AccountLine::Verifying => help_text(pt.verifying, cx),
            AccountLine::FinishInBrowser => help_text(pt.finish_in_browser, cx),
            AccountLine::EnterCode(code) => h_flex()
                .gap_1p5()
                .child(help_text(pt.enter_code, cx))
                .child(
                    div()
                        .px_1p5()
                        .rounded_sm()
                        .bg(cx.theme().muted)
                        .text_sm()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(cx.theme().foreground)
                        .child(code.clone()),
                )
                .into_any_element(),
            AccountLine::FinishInTerminal => help_text(pt.finish_in_terminal, cx),
            // A page to open first gives the code to paste, as Antigravity's does.
            AccountLine::EnterCredentials
                if account
                    .actions
                    .iter()
                    .any(|action| matches!(action, AccountAction::OpenPage(_))) =>
            {
                help_text(pt.paste_code, cx)
            }
            AccountLine::EnterCredentials => help_text(pt.enter_credentials, cx),
            AccountLine::SignIn
                if service == Service::Google
                    && settings::runs_own_agy(state.saved.get(instance), Some(provider)) =>
            {
                help_text(pt.sign_in_own_agy, cx)
            }
            AccountLine::SignIn => help_text(pt.sign_in_here, cx),
            AccountLine::SignInWithCli
                if service == Service::Claude
                    && account.actions.contains(&AccountAction::RunLogin) =>
            {
                help_text(pt.sign_in_in_app, cx)
            }
            AccountLine::SignInWithCli => {
                let shell = state.shell;
                let binary = settings::run_binary(state.saved.get(instance), Some(provider));
                let command =
                    settings::login_command(service, binary.as_deref(), shell).unwrap_or_default();
                help_text(&(pt.sign_in_with_cli)(&command), cx)
            }
            // Without a path the user set, the install's row shows instead.
            AccountLine::NeedsClaudeCode => help_text(pt.claude_cli_fix_path, cx),
            AccountLine::Unknown => help_text(pt.sign_in_unknown, cx),
            AccountLine::ExternalSetup => help_text(pt.external_setup, cx),
        };
        let signed_in = matches!(account.line, AccountLine::SignedIn(_));
        let controls = h_flex()
            .gap_1p5()
            .children(account.actions.iter().map(|action| {
                let id = SharedString::from(format!("account-{}-{}", instance, action_key(action)));
                let instance = instance.to_owned();
                let act = cx.listener({
                    let action = action.clone();
                    let server = (action == AccountAction::RunLogin)
                        .then(|| AccountServer::local_agent(state, Some(&instance)));
                    move |this, _, window, cx| {
                        this.act(
                            service,
                            instance.clone(),
                            action.clone(),
                            server.as_ref(),
                            window,
                            cx,
                        )
                    }
                });
                let button = match action {
                    AccountAction::CopyLink(_) => {
                        return tern_ui::copy_feedback::CopyButton::with_action(
                            id,
                            pt.copy_link,
                            act,
                        )
                        .into_any_element();
                    }
                    AccountAction::OpenPage(_) => Button::new(id)
                        .outline()
                        .small()
                        .icon(Lucide::ExternalLink)
                        .label(pt.open_browser),
                    AccountAction::SignOut => Button::new(id).ghost().small().label(pt.sign_out),
                    AccountAction::Cancel => Button::new(id).ghost().small().label(t(cx).cancel),
                    AccountAction::RunLogin if service == Service::Claude => {
                        Button::new(id).outline().small().label(pt.sign_in)
                    }
                    AccountAction::RunLogin => Button::new(id)
                        .outline()
                        .small()
                        .icon(Lucide::SquareTerminal)
                        .label(pt.run_login),
                    AccountAction::OpenDocs(_) => {
                        Button::new(id).outline().small().label(pt.open_guide)
                    }
                    // Codex signs in with ChatGPT, as upstream's ChatGPT button.
                    AccountAction::SignIn if service == Service::Codex => Button::new(id)
                        .outline()
                        .small()
                        .icon(codex_icon(14., cx))
                        .label(pt.picker_continue),
                    AccountAction::SignIn => Button::new(id).outline().small().label(pt.sign_in),
                    AccountAction::RetrySignIn => {
                        Button::new(id).outline().small().label(pt.retry_sign_in)
                    }
                    // With saved accounts below, distinguish interactive sign-in
                    // from using an existing grant for the next turn.
                    AccountAction::ChangeAccount | AccountAction::ChooseAccount
                        if signed_in && registrations.is_some() =>
                    {
                        Button::new(id).outline().small().label(pt.retry_sign_in)
                    }
                    AccountAction::ChangeAccount => {
                        Button::new(id).outline().small().label(pt.change_account)
                    }
                    AccountAction::ChooseAccount => Button::new(id)
                        .outline()
                        .small()
                        .icon(codex_icon(14., cx))
                        .label(if signed_in {
                            pt.change_account
                        } else {
                            pt.sign_in
                        }),
                };
                let waits = !matches!(action, AccountAction::Cancel | AccountAction::OpenDocs(_));
                button
                    .disabled(busy && waits)
                    .on_click(act)
                    .into_any_element()
            }));
        let mut extra: Vec<AnyElement> = Vec::new();
        if state.local
            && service == Service::Google
            && self.launcher.is_none()
            && enabled
            && provider.installed
            && matches!(account.line, AccountLine::SignIn)
            && settings::runs_own_agy(state.saved.get(instance), Some(provider))
        {
            let binary = settings::run_binary(state.saved.get(instance), Some(provider));
            if let Some(command) = settings::login_command(service, binary.as_deref(), state.shell)
            {
                extra.push(help_text(&(pt.sign_in_with_cli)(&command), cx));
            }
        }
        if let Some(AuthInteraction::Credentials { id, fields }) = &account.step {
            extra.push(self.credentials_form(service, instance, id, fields, busy, window, cx));
        }
        let theme = cx.theme();
        if let Some(AuthInteraction::Terminal { output, .. }) = &account.step {
            // The end of the output, as a terminal shows its last screen.
            let lines: Vec<&str> = output.lines().collect();
            let shown = lines[lines.len().saturating_sub(24)..].join("\n");
            extra.push(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .id(SharedString::from(format!("auth-terminal-{}", instance)))
                            .max_h(px(220.))
                            .overflow_y_scroll()
                            .p_2()
                            .rounded(px(look::RADIUS_LG))
                            .border_1()
                            .border_color(theme.border)
                            .bg(look::code_surface(cx))
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .whitespace_normal()
                            .child(shown),
                    )
                    .child(Input::new(&self.terminal).small())
                    .into_any_element(),
            );
        }
        if let Some(failure) = account.failure {
            extra.push(
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(server_text(&failure, cx))
                    .into_any_element(),
            );
        }
        row(
            pt.sign_in_status,
            line,
            controls.into_any_element(),
            (!extra.is_empty()).then(|| v_flex().gap_2().children(extra).into_any_element()),
            cx,
        )
    }

    /// The fields a sign-in asks for, such as the code Google's page shows,
    /// and the button that sends them.
    #[allow(clippy::too_many_arguments)]
    fn credentials_form(
        &mut self,
        service: Service,
        instance: &str,
        interaction: &str,
        fields: &[CredentialField],
        busy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.credentials_for.as_deref() != Some(interaction) {
            self.credentials.clear();
            self.credentials_for = Some(interaction.to_owned());
        }
        let mut inputs = Vec::new();
        for field in fields {
            let input = self
                .credentials
                .entry(field.name.clone())
                .or_insert_with(|| cx.new(|cx| InputState::new(window, cx).masked(field.secret)))
                .clone();
            inputs.push((field.clone(), input));
        }
        let theme = cx.theme();
        let google_code = pt(cx).google_code;
        let fields_shown = inputs.iter().map(|(field, input)| {
            let label = if service == Service::Google && field.name == "code" {
                google_code.to_owned()
            } else {
                field.label.clone()
            };
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(Input::new(input).small().when(field.secret, |input| {
                    input.content_type(InputContentType::Password)
                }))
        });
        let (instance, interaction) = (instance.to_owned(), interaction.to_owned());
        let sent = inputs.clone();
        let send = Button::new(SharedString::from(format!("credentials-{}", instance)))
            .outline()
            .small()
            .label(pt(cx).submit_credentials)
            .disabled(busy)
            .on_click(cx.listener(move |this, _, _, cx| {
                let Some(flow_id) = this.shown(cx).and_then(|state| {
                    state
                        .setup
                        .get(&instance)
                        .and_then(|setup| setup.auth.as_ref())
                        .and_then(|auth| auth.flow_id.clone())
                }) else {
                    return;
                };
                let values = sent
                    .iter()
                    .map(|(field, input)| {
                        let value = input.read(cx).value().trim().to_owned();
                        (field.name.clone(), Value::String(value))
                    })
                    .collect();
                let input = AuthRespondInput {
                    instance_id: instance.clone(),
                    flow_id,
                    interaction_id: interaction.clone(),
                    response: AuthResponse::Credentials { values },
                };
                this.run(SetupCall::Respond(input), cx);
            }));
        if service == Service::Google && fields.len() == 1 {
            return h_flex()
                .items_end()
                .gap_2()
                .child(div().flex_1().min_w_0().children(fields_shown))
                .child(div().flex_none().child(send))
                .into_any_element();
        }
        v_flex()
            .gap_2()
            .children(fields_shown)
            .child(h_flex().child(send))
            .into_any_element()
    }

    fn models_row(
        &self,
        instance: &str,
        provider: &ServerProvider,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pt = pt(cx);
        let count = provider.models.len();
        let open = self.models_open.contains(instance) && count > 0;
        let help = if count == 0 {
            pt.no_models.to_owned()
        } else {
            (pt.model_count)(count)
        };
        let instance = instance.to_owned();
        let toggle = Button::new(SharedString::from(format!("models-{instance}")))
            .ghost()
            .small()
            .label(if open { pt.hide_models } else { pt.show_models })
            .disabled(count == 0)
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.models_open.remove(&instance) {
                    this.models_open.insert(instance.clone());
                }
                cx.notify();
            }));
        let theme = cx.theme();
        let list = open.then(|| {
            v_flex()
                .gap_0p5()
                .children(provider.models.iter().map(|model| {
                    h_flex()
                        .gap_2()
                        .py_0p5()
                        .text_xs()
                        .child(div().text_color(theme.foreground).child(model.name.clone()))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .child(model.slug.clone()),
                        )
                        .when(model.is_default == Some(true), |this| {
                            this.child(
                                div()
                                    .px_1p5()
                                    .rounded_full()
                                    .bg(theme.muted)
                                    .text_color(theme.muted_foreground)
                                    .child(pt.default_model),
                            )
                        })
                }))
                .into_any_element()
        });
        row(
            pt.models,
            help_text(&help, cx),
            toggle.into_any_element(),
            list,
            cx,
        )
    }

    fn path_row(
        &mut self,
        service: Service,
        provider: Option<&ServerProvider>,
        google_mode: GoogleMode,
        enabled: bool,
        local: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pt = pt(cx);
        let saved = self.shown(cx).and_then(|state| saved_path(&state, service));
        let index = slot(service);
        if self.checks[index]
            .as_ref()
            .is_none_or(|(path, _)| path != &saved)
        {
            let home = tern_core::dirs::home();
            let check = settings::check_path(
                saved.as_deref().unwrap_or_default(),
                home.as_deref(),
                settings::probe,
            );
            self.checks[index] = Some((saved.clone(), check));
        }
        let check = self.checks[index]
            .as_ref()
            .map(|(_, check)| check.clone())
            .unwrap_or(PathCheck::Automatic);
        let installed = provider.is_some_and(|provider| provider.installed);
        let version =
            settings::version_label(provider.and_then(|provider| provider.version.as_deref()));
        let reason = provider
            .and_then(|provider| provider.message.clone())
            .filter(|_| enabled && !installed);
        let theme = cx.theme();
        let shown_path = |path: &std::path::Path| path.display().to_string();
        let (status, color): (String, Hsla) = match (&check, local) {
            // The server checks it only while it is on.
            _ if !enabled => (pt.path_unchecked.to_owned(), theme.muted_foreground),
            (PathCheck::NotAbsolute, true) => (pt.path_not_absolute.to_owned(), theme.danger),
            (PathCheck::Missing(path), true) => {
                ((pt.path_missing)(&shown_path(path)), theme.danger)
            }
            (PathCheck::Folder(path), true) => ((pt.path_folder)(&shown_path(path)), theme.danger),
            (PathCheck::NotExecutable(path), true) => {
                ((pt.path_not_executable)(&shown_path(path)), theme.danger)
            }
            // What the server found where the path leads.
            (_, _) if installed => match &check {
                PathCheck::Runs(path) => (
                    (pt.path_runs)(&shown_path(path), version.as_deref()),
                    theme.muted_foreground,
                ),
                PathCheck::Command(name) => (
                    (pt.path_runs)(name, version.as_deref()),
                    theme.muted_foreground,
                ),
                _ => (
                    (pt.path_found_auto)(version.as_deref()),
                    theme.muted_foreground,
                ),
            },
            (_, _) => match (&check, &reason) {
                (PathCheck::Automatic, _) => (pt.path_not_found_auto.to_owned(), theme.warning),
                (_, Some(reason)) => (
                    (pt.path_server_failed)(&server_text(reason, cx)),
                    theme.danger,
                ),
                (PathCheck::Runs(path), None) => (
                    (pt.path_runs)(&shown_path(path), None),
                    theme.muted_foreground,
                ),
                (PathCheck::Command(name), None) => {
                    ((pt.path_runs)(name, None), theme.muted_foreground)
                }
                (_, None) => (pt.path_not_found_auto.to_owned(), theme.warning),
            },
        };
        let help = if service == Service::Google && google_mode == GoogleMode::Managed {
            pt.runtime_path_help.to_owned()
        } else {
            match service.default_binary() {
                Some(binary) => (pt.binary_path_help)(binary),
                None => pt.runtime_path_help.to_owned(),
            }
        };
        let chosen = saved.is_some();
        let field = v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.paths[index]).small()),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "choose-path-{}",
                            service.driver()
                        )))
                        .outline()
                        .small()
                        .label(t(cx).choose_ellipsis)
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.choose_path(service, window, cx),
                        )),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "reset-path-{}",
                            service.driver()
                        )))
                        .ghost()
                        .small()
                        .label(t(cx).reset_to_automatic)
                        .disabled(!chosen)
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.paths[slot(service)]
                                    .update(cx, |input, cx| input.set_value("", window, cx));
                                this.save_path(service, None, cx);
                            },
                        )),
                    ),
            )
            .child(div().text_xs().text_color(color).child(status));
        v_flex()
            .w_full()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .gap_0p5()
                    .child(div().text_sm().font_medium().child(pt.binary_path))
                    .child(help_text(&help, cx)),
            )
            .child(field)
            .into_any_element()
    }
}

impl ProvidersView {
    /// Claude Code's detail card while the providers are not known yet.
    fn accounts_card(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        v_flex()
            .w_full()
            .rounded(px(look::RADIUS_XL))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .px_4()
                    .py_3()
                    .child(mark(Service::Claude, cx))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_baseline()
                            .child(div().text_sm().font_semibold().child(name(Service::Claude)))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(maker(Service::Claude, cx)),
                            ),
                    ),
            )
            .child(self.accounts.clone())
            .into_any_element()
    }
}

/// A service's mark, in a tile at the start of its card.
fn mark(service: Service, cx: &App) -> AnyElement {
    driver_mark(service.driver(), cx)
}

fn driver_mark(driver: &str, cx: &App) -> AnyElement {
    div()
        .flex_none()
        .size(px(32.))
        .rounded(px(look::RADIUS_LG))
        .bg(cx.theme().muted)
        .flex()
        .items_center()
        .justify_center()
        .child(provider_icon(Some(driver), 18., cx))
        .into_any_element()
}

impl Render for ProvidersView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.logins
            .retain(|_, attempt| attempt.server.current(cx).is_some());
        let state = self.shown(cx);
        self.render_navigation(state.as_ref(), window, cx)
    }
}

/// The ChatGPT accounts to sign Codex in with, as upstream's account picker.
struct AccountPicker {
    methods: Vec<AuthMethod>,
    /// The method the sign-in starts with.
    chosen: String,
}

impl Render for AccountPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pt = pt(cx);
        let theme = cx.theme();
        let mut options: Vec<(String, String)> = settings::chatgpt_profiles(&self.methods)
            .into_iter()
            .map(|method| (method.id.clone(), method.name.clone()))
            .collect();
        options.push((
            settings::CHATGPT_OTHER_ACCOUNT.to_owned(),
            pt.picker_other.to_owned(),
        ));
        v_flex()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(pt.picker_body),
            )
            .child(
                v_flex()
                    .gap_2()
                    .children(options.into_iter().enumerate().map(|(index, (id, label))| {
                        let chosen = id == self.chosen;
                        h_flex()
                            .id(("account", index))
                            .gap_3()
                            .px_3()
                            .py_3()
                            .rounded(px(look::RADIUS_LG))
                            .border_1()
                            .border_color(if chosen { theme.ring } else { theme.border })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.chosen = id.clone();
                                cx.notify();
                            }))
                            .child(Radio::new(("account-radio", index)).checked(chosen))
                            .child(div().min_w_0().text_sm().font_medium().child(label))
                    })),
            )
    }
}

/// Saves `path` as the service's binary on the server of `state`, or automatic for `None`
/// or an empty one, unless it is saved already.
fn save_path_on(state: &ProvidersState, service: Service, path: Option<String>, cx: &mut App) {
    let Some(instance) = card_instance(state, service) else {
        return;
    };
    let path = path
        .map(|path| path.trim().to_owned())
        .filter(|path| !path.is_empty());
    if path == saved_path(state, service) {
        return;
    }
    let saved = state.saved.get(&instance);
    let value = settings::with_binary_path(
        saved,
        &driver_of(state, &instance, service),
        path.as_deref(),
    );
    save(&state.asks, &instance, value, cx);
}

/// Saves one provider instance's settings, whole, on the server that `asks` is of.
fn save(asks: &Sends<ServerAsk>, instance: &str, settings: Value, cx: &mut App) {
    let instance = instance.to_owned();
    asks.send(ServerAsk::SaveInstance { instance, settings }, cx);
}

/// The instance `service`'s card shows.
fn card_instance(state: &ProvidersState, service: Service) -> Option<String> {
    let providers = state.providers.as_deref().unwrap_or_default();
    settings::instance(service, providers, &state.saved).map(|instance| instance.id)
}

/// The driver of a card's instance: its saved one, else the server's, else
/// the service's own.
fn driver_of(state: &ProvidersState, instance: &str, service: Service) -> String {
    state
        .saved
        .get(instance)
        .and_then(|saved| saved.get("driver"))
        .and_then(Value::as_str)
        .or_else(|| {
            state
                .providers
                .as_deref()
                .and_then(|providers| settings::provider(providers, instance))
                .and_then(|provider| provider.driver.as_deref())
        })
        .unwrap_or(service.driver())
        .to_owned()
}

fn saved_path(state: &ProvidersState, service: Service) -> Option<String> {
    let instance = card_instance(state, service)?;
    settings::binary_path(state.saved.get(&instance))
}

fn action_key(action: &AccountAction) -> &'static str {
    match action {
        AccountAction::SignIn => "sign-in",
        AccountAction::RetrySignIn => "retry",
        AccountAction::ChangeAccount => "change",
        AccountAction::ChooseAccount => "choose",
        AccountAction::OpenPage(_) => "open",
        AccountAction::CopyLink(_) => "copy",
        AccountAction::Cancel => "cancel",
        AccountAction::SignOut => "sign-out",
        AccountAction::RunLogin => "login",
        AccountAction::OpenDocs(_) => "docs",
    }
}

/// What the server said, in tern's words when tern knows it, such as
/// Antigravity's ACP messages, else as the server said it.
pub fn server_text(message: &str, cx: &App) -> String {
    let pt = pt(cx);
    match settings::known_message(message) {
        Some(KnownMessage::CodexChanged) => pt.codex_changed.to_owned(),
        Some(KnownMessage::CodexIdentity) => pt.codex_identity_unverified.to_owned(),
        Some(KnownMessage::CodexWorkspace) => pt.codex_workspace_unavailable.to_owned(),
        Some(KnownMessage::AcpRuntimeMissing) => pt.acp_runtime_missing.to_owned(),
        Some(KnownMessage::AcpAuthFailed) => pt.acp_auth_failed.to_owned(),
        Some(KnownMessage::GoogleUnchecked) => pt.google_unchecked.to_owned(),
        Some(KnownMessage::GoogleVersionRequired) => pt.google_version_required.to_owned(),
        Some(KnownMessage::GoogleProfileMissing) => pt.google_profile_missing.to_owned(),
        Some(KnownMessage::GoogleSignInExpired) => pt.google_sign_in_expired.to_owned(),
        Some(KnownMessage::GoogleSignInFailed) => pt.google_sign_in_failed.to_owned(),
        Some(KnownMessage::GoogleSignInNotFound) => pt.google_sign_in_not_found.to_owned(),
        Some(KnownMessage::GoogleSignInCancelled) => pt.google_sign_in_cancelled.to_owned(),
        Some(KnownMessage::ClaudeCliMissing) => pt.claude_cli_missing.to_owned(),
        Some(KnownMessage::ClaudeSdkMissing) => pt.claude_sdk_missing.to_owned(),
        Some(KnownMessage::ClaudeSdkUnreachable) => pt.claude_sdk_unreachable.to_owned(),
        Some(KnownMessage::ClaudeSdkChecksum) => pt.claude_sdk_checksum.to_owned(),
        Some(KnownMessage::ClaudeSdkDiskFull) => pt.claude_sdk_disk_full.to_owned(),
        None => message.to_owned(),
    }
}

/// Asks whether to install the Claude Agent SDK `version` onto `server`,
/// or this Mac when `None`, before a message to Claude Code that waits for
/// it: why Claude Code needs it, then the consent of the SDK's row. The
/// caller adds what the answers do.
pub fn claude_sdk_install_alert(
    alert: AlertDialog,
    version: Option<&str>,
    server: Option<&str>,
    cx: &App,
) -> AlertDialog {
    let pt = pt(cx);
    tern_ui::surfaces::alert(alert, cx)
        .title(pt.claude_sdk_install_title)
        .description(
            v_flex()
                .gap_2()
                .child(div().text_sm().child(pt.claude_sdk_install_then_send))
                .child(claude_sdk_consent(version, server, cx)),
        )
        .ok_text(pt.install)
        .cancel_text(t(cx).cancel)
        .show_cancel(true)
}

/// Anthropic's Commercial Terms, which govern the Claude Agent SDK.
const ANTHROPIC_COMMERCIAL_TERMS: &str = "https://www.anthropic.com/legal/commercial-terms";

/// What installing the Claude Agent SDK `version` downloads and onto which
/// computer, `server` or this Mac when `None`, and whose terms govern it,
/// with a link to them: the consent the SDK's row and the dialog before a
/// first Claude turn both show.
pub fn claude_sdk_consent(version: Option<&str>, server: Option<&str>, cx: &App) -> AnyElement {
    let pt = pt(cx);
    let theme = cx.theme();
    v_flex()
        .gap_0p5()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child((pt.claude_sdk_consent)(version, server))
        .child(pt.claude_sdk_terms)
        // In a row, so only the words take the click.
        .child(
            h_flex().child(
                div()
                    .id("claude-sdk-terms")
                    .text_color(theme.link)
                    .cursor_pointer()
                    .hover(|this| this.underline())
                    .child(pt.claude_sdk_terms_link)
                    .on_click(|_, _, cx| cx.open_url(ANTHROPIC_COMMERCIAL_TERMS)),
            ),
        )
        .into_any_element()
}

/// Muted help under a row's label, with commands as code.
fn help_text(text: &str, cx: &App) -> AnyElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(look::with_code(text, cx))
        .into_any_element()
}

/// A row of a card: its label and what it says on the left, its controls on
/// the right, and anything it shows under them.
fn row(
    label: &'static str,
    help: AnyElement,
    controls: AnyElement,
    under: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    settings_row(label, Some(help), Some(controls), under, cx)
}

/// When the server stops a turn of `service` that gets nowhere, if it has such a limit for it. It is
/// one for all of its instances, so it stands on the card that has what they share.
fn stop_row(
    service: Service,
    instance: &settings::Instance,
    state: &ProvidersState,
    minutes: &AgentMinutes,
    cx: &App,
) -> Option<AnyElement> {
    let item = match service {
        Service::Codex => return None,
        Service::Claude => Minutes::StopFailingClaude,
        // Its agent from the registry is as any other there.
        Service::Google if instance.via == Some(GoogleVia::AcpRegistry) => return None,
        Service::Google => Minutes::StopSilentAntigravity,
    };
    let providers = state.providers.as_deref().unwrap_or_default();
    let instances = provider_accounts::instances(service, providers, &state.saved);
    let shared = (instances.len() > 1).then(|| help_text(t(cx).holds_for_every_account, cx));
    let shown = minutes(item, cx);
    Some(match shown.minutes {
        Ok(minutes) => item
            .setting(shown, minutes, cx)
            .laid_out(move |parts, cx| {
                let help = div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(parts.help)
                    .children(shared);
                let (help, control) = (help.into_any_element(), Some(parts.control));
                settings_row(parts.title, Some(help), control, None, cx)
            })
            .into_any_element(),
        Err(why) => {
            let [label, ..] = item.texts(cx);
            settings_row(label, Some(help_text(why, cx)), None, None, cx)
        }
    })
}

fn settings_row(
    label: impl IntoElement,
    help: Option<AnyElement>,
    controls: Option<AnyElement>,
    under: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .gap_2()
        .px_4()
        .py_3()
        .border_t_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .w_full()
                .gap_6()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_sm().font_medium().child(label))
                        .children(help),
                )
                .children(controls.map(|controls| div().flex_none().child(controls))),
        )
        .children(under)
        .into_any_element()
}

fn saved_account_list(cx: &App) -> Div {
    v_flex()
        .w_full()
        .rounded(px(look::RADIUS_XL))
        .border_1()
        .border_color(cx.theme().border)
}

fn saved_account_row(index: usize, grip: Option<Stateful<Div>>, content: Div, cx: &App) -> Div {
    let content = content.when(grip.is_none(), |content| content.pl_4());
    h_flex()
        .w_full()
        .flex_none()
        .items_stretch()
        .when(index > 0, |row| {
            row.border_t_1().border_color(cx.theme().border)
        })
        .children(grip)
        .child(content)
}
