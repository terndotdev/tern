//! Adding a Codex or Google account, each an instance of its own, as
//! upstream's `AddCodexAccountDialog.tsx`: a name, then for Codex the new
//! instance's setup run on its own until it is signed in. A Google account
//! signs in from its card, since Google's sign-in can ask for a code.
//!
//! What the instance is called and saved as is decided in
//! `tern_providers::accounts`, the setup's steps in
//! `tern_providers::account_setup`.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_backend::SetupCall;
use tern_protocol::provider_setup::{AuthPhase, AuthStartInput, InstallPhase, SetupInput};
use tern_protocol::server::AuthStatus;
use tern_providers::account_setup::{AccountSetup, CHATGPT_METHOD, Step};
use tern_providers::accounts;
use tern_providers::provider_settings::{self as settings, Service};

use super::{AccountServer, help_text, pt, server_text};
use crate::content::Changed;
use crate::host::AccountRequest;
use crate::text::t;
use tern_ui::look::{self, Lucide};

pub(super) mod shadow;

enum Stage {
    /// The account's name, before anything is saved.
    Name,
    /// The Codex instance is saved and sets itself up.
    Setup {
        instance: String,
        display_name: String,
        expected: Box<serde_json::Value>,
        created: bool,
        setup: AccountSetup,
        /// The sign-in page, once the flow has one, to open again.
        page: Option<String>,
        /// Why the setup stopped, in the server's words.
        failed: Option<String>,
    },
}

pub struct AddAccount {
    server: AccountServer,
    service: Service,
    name: Entity<InputState>,
    stage: Stage,
    shadow: shadow::Flow,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

/// Opens the dialog that adds an account of `service`.
pub(super) fn open(server: AccountServer, service: Service, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| AddAccount::new(server, service, window, cx));
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            form.read(cx).name.focus_handle(cx).focus(window, cx);
        }
        let pt = pt(cx);
        let state = form.read(cx);
        let title: SharedString = match (&state.stage, service) {
            (Stage::Setup { display_name, .. }, _) => display_name.clone().into(),
            (Stage::Name, _) if state.shadow.started() => {
                state.name.read(cx).value().to_string().into()
            }
            (Stage::Name, Service::Google) => pt.add_google_account_title.into(),
            (Stage::Name, _) => pt.add_codex_title.into(),
        };
        let footer = match &state.stage {
            Stage::Name if state.shadow.started() => state.shadow_footer(&form, cx),
            Stage::Name => {
                let blank = state.name.read(cx).value().trim().is_empty();
                let connected = state.server.current(cx).is_some();
                let save = form.clone();
                DialogFooter::new()
                    .child(tern_ui::surfaces::dialog_cancel(t(cx).cancel))
                    .child(
                        Button::new("add-account-continue")
                            .primary()
                            .label(pt.continue_label)
                            .disabled(blank || !connected)
                            .on_click(move |_, window, cx| {
                                save.update(cx, |form, cx| form.create(window, cx))
                            }),
                    )
            }
            Stage::Setup { .. } => DialogFooter::new().child(
                Button::new("add-account-later")
                    .outline()
                    .label(pt.finish_later)
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            ),
        };
        tern_ui::surfaces::dialog(dialog, title, form.clone(), cx)
            // The input handles Enter. The dialog must stay alive for the
            // save reply and the Codex setup that follows it.
            .on_ok(|_, _, _| false)
            .footer(footer)
    });
}

impl AddAccount {
    fn new(
        server: AccountServer,
        service: Service,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let pt = pt(cx);
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(pt.account_name_placeholder)
                .default_value(pt.account_name_default)
        });
        let mut subscriptions =
            vec![
                cx.subscribe_in(&name, window, |this, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::PressEnter { .. } => this.create(window, cx),
                        // The footer's button follows whether a name is typed.
                        InputEvent::Change => cx.notify(),
                        _ => {}
                    }
                }),
            ];
        let content = server.content();
        subscriptions.extend(content.map(|content| {
            cx.subscribe_in(
                &content,
                window,
                |this, _, changed: &Changed, window, cx| {
                    if *changed == Changed::Providers {
                        this.bind_shadow(cx);
                        this.advance(window, cx);
                        cx.notify();
                    }
                },
            )
        }));
        if service == Service::Codex {
            Self::check_support(&server, cx);
        }
        Self {
            server,
            service,
            name,
            stage: Stage::Name,
            shadow: shadow::Flow::default(),
            error: None,
            _subscriptions: subscriptions,
        }
    }

    /// Saves the new instance. A Codex account then sets itself up; a
    /// Google account is done.
    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.stage, Stage::Name) {
            return;
        }
        let Some(state) = self.server.current(cx) else {
            return;
        };
        let name = self.name.read(cx).value().to_string();
        if self.shadow.selected {
            self.create_shadow(&name, cx);
            return;
        }
        let Some(mut account) = accounts::new_account(self.service, &name, &state.saved) else {
            return;
        };
        // The server folds config.enabled into enabled. Send the canonical
        // entry so the echo can be compared before acting on the new ID.
        if let Some(config) = account
            .settings
            .get_mut("config")
            .and_then(|v| v.as_object_mut())
        {
            config.remove("enabled");
        }
        let Some(answer) = self.server.send(
            AccountRequest::Add(account.id.clone(), account.settings.clone()),
            cx,
        ) else {
            return;
        };
        if self.service != Service::Codex {
            window.close_dialog(cx);
            return;
        }
        self.stage = Stage::Setup {
            instance: account.id,
            display_name: account.display_name,
            expected: Box::new(account.settings),
            created: false,
            setup: AccountSetup::default(),
            page: None,
            failed: None,
        };
        // A settings notification can arrive before the create reply.
        // Only a successful create authorizes installing or signing in.
        cx.spawn_in(window, async move |this, cx| {
            let result = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.server.current(cx).is_none() {
                    return;
                }
                match result {
                    Ok(Ok(())) => {
                        if let Stage::Setup { created, .. } = &mut this.stage {
                            *created = true;
                        }
                        this.advance(window, cx);
                    }
                    Ok(Err(error)) => this.error = Some(server_text(&error, cx).into()),
                    Err(_) => this.error = Some(pt(cx).setup_failed.into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Takes the setup's next step from what the server says now.
    fn advance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::Setup {
            instance,
            expected,
            created: true,
            setup,
            page,
            failed,
            ..
        } = &mut self.stage
        else {
            return;
        };
        let Some(state) = self.server.current(cx) else {
            return;
        };
        let providers = state.providers.as_deref().unwrap_or_default();
        let provider = settings::provider(providers, instance);
        if state.saved.get(instance.as_str()) != Some(expected.as_ref()) || provider.is_none() {
            return;
        }
        self.server = AccountServer::new(state, Some(instance));
        let progress = state.setup.get(instance.as_str());
        let install = progress.and_then(|setup| setup.install.as_ref());
        let auth = progress.and_then(|setup| setup.auth.as_ref());
        let step = setup.next(provider, install, auth);
        let instance = instance.clone();
        match step {
            Step::Wait => {}
            Step::Install => self.run(
                SetupCall::Install(SetupInput {
                    instance_id: instance,
                }),
                cx,
            ),
            Step::SignIn => self.run(
                SetupCall::SignIn(AuthStartInput {
                    instance_id: instance,
                    method_id: Some(CHATGPT_METHOD.to_owned()),
                }),
                cx,
            ),
            Step::OpenPage(url) => {
                *page = Some(url.clone());
                open_external(&url, cx);
            }
            Step::Done => window.close_dialog(cx),
            Step::Failed(message) => *failed = Some(message.unwrap_or_default()),
        }
    }

    fn run(&mut self, call: SetupCall, cx: &mut Context<Self>) {
        let Some(answer) = self.server.send(AccountRequest::Setup(call), cx) else {
            return;
        };

        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| {
                if this.server.current(cx).is_none() {
                    return;
                }
                this.error = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(error)) => Some(server_text(&error, cx).into()),
                    Err(_) => Some(pt(cx).setup_failed.into()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Where the setup is, in a line, with its progress when it downloads.
    fn render_setup(&self, instance: &str, cx: &App) -> AnyElement {
        let pt = pt(cx);
        let theme = cx.theme();
        let state = self.server.current(cx);
        let progress = state
            .as_ref()
            .and_then(|state| state.setup.get(instance).cloned())
            .unwrap_or_default();
        let signed_in = state
            .as_ref()
            .and_then(|state| {
                settings::provider(state.providers.as_deref().unwrap_or_default(), instance)
            })
            .and_then(|provider| provider.auth.as_ref())
            .is_some_and(|auth| auth.status == AuthStatus::Authenticated);
        let install = progress.install.as_ref();
        let auth = progress.auth.as_ref();
        let downloading = install.filter(|install| install.phase == InstallPhase::Downloading);
        let line: SharedString = match (install, auth) {
            _ if signed_in => pt.signed_in.into(),
            (Some(install), _) if install.phase == InstallPhase::Downloading => (pt.downloading)(
                install.downloaded_bytes as f64 / 1_000_000.,
                install.total_bytes.map(|total| total as f64 / 1_000_000.),
            )
            .into(),
            (Some(install), _) if install.phase == InstallPhase::Extracting => pt.extracting.into(),
            (Some(install), _) if install.phase == InstallPhase::Verifying => {
                pt.verifying_download.into()
            }
            (_, Some(auth)) if auth.phase == AuthPhase::Starting => pt.starting.into(),
            (_, Some(auth)) if auth.phase == AuthPhase::Verifying => pt.verifying.into(),
            (_, Some(auth)) if auth.phase == AuthPhase::Waiting => pt.finish_in_browser.into(),
            _ if self.error.is_some()
                && matches!(self.stage, Stage::Setup { created: false, .. }) =>
            {
                return Empty.into_any_element();
            }
            _ => pt.preparing_account.into(),
        };
        let download = downloading.and_then(|install| {
            install
                .total_bytes
                .filter(|total| *total > 0)
                .map(|total| install.downloaded_bytes as f32 / total as f32)
        });
        let download = download
            .map(|share| look::DownloadArc::new("add-account-download", share, line.clone()));
        let (page, failed) = match &self.stage {
            Stage::Setup { page, failed, .. } => (page.clone(), failed.clone()),
            Stage::Name => (None, None),
        };
        let server = self.server.clone();
        let waiting = auth.is_some_and(|auth| auth.phase == AuthPhase::Waiting);
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1p5()
                            .text_sm()
                            .children(download)
                            .child(div().min_w_0().child(line)),
                    )
                    .when_some(page.filter(|_| waiting), |this, url| {
                        this.child(
                            Button::new("add-account-open")
                                .outline()
                                .small()
                                .icon(Lucide::ExternalLink)
                                .label(pt.open_browser)
                                .on_click(move |_, _, cx| {
                                    if server.current(cx).is_some() {
                                        open_external(&url, cx)
                                    }
                                }),
                        )
                    }),
            )
            .children(failed.map(|failed| {
                let text = if failed.trim().is_empty() {
                    pt.setup_failed.to_owned()
                } else {
                    server_text(&failed, cx)
                };
                div().text_xs().text_color(theme.danger).child(text)
            }))
            .into_any_element()
    }
}

/// Opens a page the server gave in the browser: web pages only. A debug
/// build with `TERN_NO_BROWSER` set prints it instead, so a test run does
/// not take the screen.
fn open_external(url: &str, cx: &mut App) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    #[cfg(debug_assertions)]
    if std::env::var_os("TERN_NO_BROWSER").is_some() {
        eprintln!("tern: would open {url}");
        return;
    }
    cx.open_url(url);
}

impl Render for AddAccount {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pt = pt(cx);
        let theme = cx.theme();
        if self.shadow.started() {
            return self.shadow_progress(cx);
        }
        let body = match self.service {
            Service::Codex if self.shadow.selected => pt.shadow_intro,
            Service::Google => pt.add_google_account_body,
            _ => pt.add_codex_body,
        };
        let content = match &self.stage {
            Stage::Setup { instance, .. } => self.render_setup(instance, cx),
            Stage::Name => {
                // Upstream's note, when the agent already has an account signed in.
                let signed_in = self.server.current(cx).is_some_and(|state| {
                    state
                        .providers
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .any(|provider| {
                            provider.driver.as_deref() == Some(self.service.driver())
                                && provider
                                    .auth
                                    .as_ref()
                                    .is_some_and(|auth| auth.status == AuthStatus::Authenticated)
                        })
                });
                let agent = super::name(self.service);
                v_flex()
                    .gap_3()
                    // A settings row, as upstream's: the label on the left, the
                    // field on the right.
                    .child(
                        h_flex()
                            .gap_4()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(div().text_sm().font_medium().child(pt.account_name))
                                    .child(help_text(pt.account_name_help, cx)),
                            )
                            .child(div().flex_none().w(px(200.)).child(Input::new(&self.name))),
                    )
                    .when(signed_in, |this| {
                        this.child(
                            h_flex()
                                .gap_2()
                                .items_start()
                                .p_3()
                                .rounded(px(look::RADIUS_LG))
                                .border_1()
                                .border_color(theme.border)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(Lucide::Info).size_3p5().flex_none().mt_0p5())
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .child((pt.several_accounts_note)(agent)),
                                ),
                        )
                    })
                    .into_any_element()
            }
        };
        v_flex()
            .gap_4()
            .when(self.shadow.supported, |this| {
                this.child(self.shadow_choice(cx))
            })
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(body),
            )
            .child(content)
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_xs().text_color(theme.danger).child(error)),
            )
            .into_any_element()
    }
}
