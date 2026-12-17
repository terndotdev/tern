//! The Source Control settings section for the active server: the Git and
//! GitHub CLIs it found, the GitHub hosts with their accounts, tokens and
//! app sign-in, and how commits and pull requests are written. The settings
//! page shows it and puts its functions in a [`Host`].

mod accounts;
mod text;
mod writing;

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::{Value, json};
use tern_backend::Backend;
use tern_protocol::server::{ServerProvider, ServerSettings, UPDATE_SETTINGS};
use tern_protocol::source_control::{
    DISCOVER, Discovery, SIGN_IN_CANCEL, SIGN_IN_START, SIGN_IN_WAIT, SignInInput, SignInPrompt,
    Tool,
};
use tern_ui::look;

pub use text::{Text, text};

/// What the section reads from the app: the active server, its settings and
/// its providers.
pub trait Host {
    /// The active server's key, its origin, and its backend, while it can
    /// hold source control settings.
    fn backend(&self, cx: &App) -> Option<(String, Backend)>;
    /// The active server's settings, once read.
    fn settings<'a>(&self, cx: &'a App) -> Option<&'a ServerSettings>;
    /// The active server's providers, once listed, whose models can write
    /// commits and pull requests.
    fn providers<'a>(&self, cx: &'a App) -> Option<&'a [ServerProvider]>;
    /// Draws the section again whenever the settings or the providers change.
    fn observe(&self, cx: &mut Context<SourceControlView>) -> Vec<Subscription>;
}

const PUBLIC: &str = "github.com";

enum Scan {
    Waiting,
    Ready(Discovery),
    Failed,
}

enum SignIn {
    Idle,
    Starting,
    Waiting(String),
    Cancelling(String),
}

/// The Source Control section, which the settings page shows.
pub struct SourceControlView {
    /// What the section reads from the app.
    app: Rc<dyn Host>,
    server: Option<String>,
    generation: u64,
    host: String,
    new_host: Entity<InputState>,
    token: Entity<InputState>,
    instructions: Entity<TextareaState>,
    saved_instructions: Option<String>,
    scan: Scan,
    native_host_patches: bool,
    sign_in: SignIn,
    saving: bool,
    error: Option<fn(&text::Text) -> &'static str>,
    _observe: Vec<Subscription>,
}

impl SourceControlView {
    pub fn new(app: Rc<dyn Host>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observe = app.observe(cx);
        Self {
            app,
            server: None,
            generation: 0,
            host: PUBLIC.into(),
            new_host: cx.new(|cx| InputState::new(window, cx).placeholder("github.example.com")),
            token: new_token(window, cx),
            instructions: cx.new(|cx| TextareaState::new(window, cx).rows(3)),
            saved_instructions: None,
            scan: Scan::Waiting,
            native_host_patches: false,
            sign_in: SignIn::Idle,
            saving: false,
            error: None,
            _observe: observe,
        }
    }

    fn sync_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let available = self.app.backend(cx).map(|(key, _)| key);
        if self.server == available {
            return;
        }
        self.server = available;
        self.generation += 1;
        self.select_host(PUBLIC.into(), window, cx);
        self.new_host
            .update(cx, |input, cx| input.clean(window, cx));
        self.saved_instructions = None;
        self.native_host_patches = false;
        self.sign_in = SignIn::Idle;
        self.saving = false;
        self.error = None;
        self.refresh(cx);
    }

    fn backend(&self, cx: &App) -> Option<Backend> {
        let (key, backend) = self.app.backend(cx)?;
        (self.server.as_ref() == Some(&key)).then_some(backend)
    }

    fn select_host(&mut self, host: String, window: &mut Window, cx: &mut Context<Self>) {
        self.host = host;
        self.token = new_token(window, cx);
        self.error = None;
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = self.backend(cx) else {
            return;
        };
        self.scan = Scan::Waiting;
        let generation = self.generation;
        let reply = backend.call::<_, Discovery>(DISCOVER, json!({}));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let reply = reply.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.scan = match reply {
                        Ok(Ok(discovery)) => {
                            this.native_host_patches = discovery.merge_host_choices;
                            Scan::Ready(discovery)
                        }
                        _ => Scan::Failed,
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn save(
        &mut self,
        patch: Value,
        select: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.backend(cx).filter(|_| !self.saving) else {
            return;
        };
        self.error = None;
        self.saving = true;
        let generation = self.generation;
        let reply = backend.call::<_, ServerSettings>(UPDATE_SETTINGS, json!({"patch": patch}));
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let reply = reply.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.saving = false;
                if reply.is_ok_and(|result| result.is_ok()) {
                    if let Some(host) = select {
                        this.select_host(host, window, cx);
                        this.new_host
                            .update(cx, |input, cx| input.clean(window, cx));
                    }
                } else {
                    this.error = Some(|t| t.save_failed);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn change_host(
        &mut self,
        host: String,
        change: Value,
        select: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hosts = if self.native_host_patches {
            json!({(&host): change})
        } else {
            // The upstream server replaces the whole host map. Keep the other choices.
            let mut hosts = self
                .app
                .settings(cx)
                .map(|settings| settings.source_control_hosts.github.hosts.clone())
                .unwrap_or_default();
            let choice = hosts.entry(host.clone()).or_default();
            if let Some(enabled) = change["enabled"].as_bool() {
                choice.enabled = enabled;
            }
            if let Some(account) = change.get("account") {
                choice.account = account.as_str().map(str::to_owned);
            }
            json!(hosts)
        };
        self.save(
            github_patch("hosts", hosts),
            select.then_some(host),
            window,
            cx,
        );
    }

    fn add_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.new_host.read(cx).value();
        let host = value.trim().to_ascii_lowercase();
        if host.is_empty()
            || host.len() > 259
            || !host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b':'))
        {
            self.error = Some(|t| t.invalid_host);
            cx.notify();
            return;
        }
        self.change_host(host, json!({"enabled": true}), true, window, cx);
    }

    fn save_token(&mut self, remove: bool, window: &mut Window, cx: &mut Context<Self>) {
        let typed = if remove {
            SharedString::default()
        } else {
            self.token.read(cx).value()
        };
        if !remove && typed.trim().is_empty() {
            return;
        }
        // Drop the field, including its editing history, after submitting it.
        self.token = new_token(window, cx);
        self.save(
            github_patch("tokens", json!({(&self.host): typed.trim()})),
            None,
            window,
            cx,
        );
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = self.backend(cx) else {
            return;
        };
        self.sign_in = SignIn::Starting;
        self.error = None;
        cx.notify();
        let generation = self.generation;
        let start = backend.call::<_, SignInPrompt>(SIGN_IN_START, SignInInput::GITHUB);
        cx.spawn(async move |this, cx| {
            let start = start.await;
            let wait = this
                .update(cx, |this, cx| {
                    if this.generation != generation {
                        return None;
                    }
                    match start {
                        Ok(Ok(prompt)) => {
                            this.sign_in = SignIn::Waiting(prompt.user_code);
                            cx.notify();
                            Some(backend.call::<_, Value>(SIGN_IN_WAIT, SignInInput::GITHUB))
                        }
                        _ => {
                            this.sign_in = SignIn::Idle;
                            this.error = Some(|t| t.app_failed);
                            cx.notify();
                            None
                        }
                    }
                })
                .ok()
                .flatten();
            let Some(wait) = wait else { return };
            let result = wait.await.is_ok_and(|result| result.is_ok());
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation && matches!(this.sign_in, SignIn::Waiting(_)) {
                    this.sign_in = SignIn::Idle;
                    this.error = (!result).then_some(|t: &text::Text| t.app_failed);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        let (Some(backend), SignIn::Waiting(code)) = (self.backend(cx), &self.sign_in) else {
            return;
        };
        self.sign_in = SignIn::Cancelling(code.clone());
        let generation = self.generation;
        let reply = backend.call::<_, Value>(SIGN_IN_CANCEL, SignInInput::GITHUB);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let cancelled = reply.await.is_ok_and(|result| result.is_ok());
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                if let SignIn::Cancelling(code) = &this.sign_in {
                    this.sign_in = if cancelled {
                        SignIn::Idle
                    } else {
                        SignIn::Waiting(code.clone())
                    };
                    this.error = (!cancelled).then_some(|t: &text::Text| t.app_cancel_failed);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl Render for SourceControlView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_server(window, cx);
        let t = text(cx);
        let Some(settings) = self
            .app
            .settings(cx)
            .cloned()
            .filter(|_| self.server.is_some())
        else {
            return v_flex().pt_2().child(muted(t.connect, cx));
        };
        self.sync_instructions(&settings, window, cx);
        v_flex()
            .pt_3()
            .gap_4()
            .children(self.error.map(|error| {
                div()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(error(t))
            }))
            .child(self.tools(cx))
            .map(|view| {
                let gh = self.discovered().1;
                let github = &settings.source_control_hosts.github;
                view.child(self.hosts(github, gh, cx)).child(self.app_row(
                    github.sign_ins.contains(PUBLIC),
                    gh.is_some_and(|gh| gh.app_sign_in),
                    cx,
                ))
            })
            .child(self.writing(&settings, cx))
    }
}

fn new_token(window: &mut Window, cx: &mut Context<SourceControlView>) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder(text(cx).token_placeholder)
    })
}

fn github_patch(field: &str, value: Value) -> Value {
    json!({"sourceControlHosts": {"github": {(field): value}}})
}

/// One setting: its label and what it does, with its control on the right,
/// as the settings page's own rows.
fn row(
    label: &'static str,
    help: Option<&'static str>,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    look::setting_row(
        label,
        help.map(|help| look::with_code(help, cx)),
        control,
        cx,
    )
}

fn heading(title: &'static str) -> Div {
    div().text_sm().font_semibold().child(title)
}

fn muted(label: &'static str, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(look::with_code(label, cx))
}

fn button(id: &'static str, label: &'static str) -> Button {
    Button::new(id).outline().small().label(label)
}

fn dropdown<T: Clone + 'static>(
    id: &'static str,
    label: String,
    choices: Vec<(T, String, bool)>,
    disabled: bool,
    cx: &Context<SourceControlView>,
    choose: fn(&mut SourceControlView, T, &mut Window, &mut Context<SourceControlView>),
) -> AnyElement {
    let page = cx.weak_entity();
    Button::new(id)
        .outline()
        .small()
        .label(label)
        .dropdown_caret(true)
        .disabled(disabled)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            choices.iter().fold(menu, |menu, (value, label, checked)| {
                let (page, value) = (page.clone(), value.clone());
                menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(*checked)
                        .on_click(move |_, window, cx| {
                            let _ =
                                page.update(cx, |this, cx| choose(this, value.clone(), window, cx));
                        }),
                )
            })
        })
        .into_any_element()
}
