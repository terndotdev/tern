//! The providers' usage limits: reading them again, at a reset and when
//! the user asks, and the thread panel's limits section, which
//! [`tern_providers_view::limits`] draws over the workspace's state.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use std::rc::Rc;

use tern_protocol::server::{GET_SETTINGS, ServerProvider, UPDATE_SETTINGS, UpdateSettingsInput};
use tern_providers::provider_settings;
use tern_providers::usage_access::{self, Source, Subject};
use tern_providers_view::limits::{self as view, Section};
use tern_usage::limits::ResetStatus;

use super::*;
use crate::state::{AccessId, LimitsChange, LimitsRequest};

#[cfg(test)]
mod tests;

/// What the limits section asks of the workspace.
struct LimitsHost {
    server: ServerKey,
    workspace: WeakEntity<Workspace>,
}

impl view::Host for LimitsHost {
    fn section<'a>(&self, cx: &'a App) -> Option<Section<'a>> {
        self.workspace.upgrade()?.read(cx).limits_section(cx)
    }

    fn refresh(&self, cx: &mut App) {
        let _ = self
            .workspace
            .update(cx, |this, cx| this.refresh_limits(cx));
    }

    fn close_popover(&self, cx: &mut App) {
        let _ = self
            .workspace
            .update(cx, |this, cx| this.close_thread_popover(cx));
    }

    fn allow_access(
        &self,
        instance: &str,
        driver: &str,
        name: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        let _ = self.workspace.update(cx, |this, cx| {
            if this.servers().is_active(&self.server) {
                this.allow_access_dialog(
                    &self.server,
                    Subject {
                        source: Source::Thread,
                        instance: instance.to_owned(),
                        driver: driver.to_owned(),
                    },
                    name,
                    window,
                    cx,
                );
            }
        });
    }

    fn use_reset(&self, instance: &str, credit_id: Option<&str>, cx: &mut App) {
        let _ = self.workspace.update(cx, |this, cx| {
            this.redeem_reset_credit(instance.to_owned(), credit_id.map(str::to_owned), false, cx);
        });
    }

    fn show_provider(&self, instance: &str, visible: bool, cx: &mut App) {
        prefs::set_usage_provider(instance, visible, cx);
    }

    fn move_provider(&self, server: &str, from: &str, to: &str, cx: &mut App) {
        let _ = self.workspace.update(cx, |this, cx| {
            if this
                .servers()
                .active_key()
                .is_some_and(|key| key.0 == server)
                && let Some(config) = this.servers().active().and_then(|server| server.config())
            {
                if let Err(error) = prefs::move_usage_provider(&config.providers, from, to, cx) {
                    let message = tern_providers_view::text::t(cx).limits.order_save_failed;
                    this.fail(format!("{message} {error}"), cx);
                }
                cx.notify();
            }
        });
    }
}

impl Workspace {
    /// The limits section: every agent that reports limits and that the
    /// user did not hide. `None` with no active server, before it sends its
    /// providers, or when none reports limits.
    pub(super) fn render_limits(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let section = self.limits_section(cx)?;
        let host: Rc<dyn view::Host> = Rc::new(LimitsHost {
            server: ServerKey(section.server.to_owned()),
            workspace: cx.weak_entity(),
        });
        view::section(&section, &host, cx)
    }

    /// What the limits section shows of the active server.
    fn limits_section(&self, cx: &App) -> Option<Section<'_>> {
        let key = self.servers().active_key()?;
        let server = self.servers().active()?;
        let config = server.config()?;
        Some(Section {
            server: &key.0,
            providers: &config.providers,
            choices: prefs::get(cx).usage_providers,
            connected: server.is_connected(),
            refreshing: server.reads_limits(),
        })
    }

    /// Redeems a reset credit the user agreed to. One redeemed from the
    /// Usage page shows there while it is out and once it is answered.
    pub(super) fn redeem_reset_credit(
        &mut self,
        instance: String,
        credit_id: Option<String>,
        from_page: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(backend) = self.backend() {
            backend.consume_reset_credit(instance.clone(), credit_id);
            if from_page {
                self.usage_reset = Some(ResetStatus {
                    instance,
                    outcome: None,
                });
                cx.notify();
            }
        }
    }

    /// Whether a provider's limits were checked under a minute ago, while
    /// their details count the seconds since.
    pub(super) fn limits_checked_lately(&self) -> bool {
        let Some(config) = self.servers().active().and_then(|server| server.config()) else {
            return false;
        };
        usage_limits::checked_lately(&config.providers, Timestamp::now())
    }

    /// Has the state look at the limits that the server at `from` sent, once the Claude
    /// accounts have what it says of theirs: it shows the windows that reset as empty.
    pub(super) fn limits_arrived(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        self.claude_limits_arrived(from, cx);
        if let Some(server) = self.servers().get(from).map(state::Server::id) {
            let time = Timestamp::now();
            self.take(Input::Limits(LimitsChange::Came { server, time }), cx);
        }
    }

    /// Does what is left of the old code as a window of `server`'s limits resets.
    pub(super) fn limits_reset(&mut self, server: ServerId, cx: &mut Context<Self>) {
        if let Some(from) = self.state.key_of(server).cloned() {
            self.limits_arrived(&from, cx);
        }
    }

    pub(super) fn ask_limits(
        &mut self,
        server: ServerId,
        request: LimitsRequest,
        cx: &mut Context<Self>,
    ) {
        match request {
            LimitsRequest::Refresh => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.refresh_limits();
                }
            }
            LimitsRequest::Allow { question, input } => {
                self.allow_access(server, question, *input, cx);
            }
        }
    }

    /// Claude on this Mac signed in or out, or moved to another account's
    /// folder: the servers on this Mac check their Claude providers again,
    /// past the sign-in they cached, which reads the limits too, instead of
    /// waiting for their own next check.
    pub(super) fn claude_sign_in_changed(&mut self, cx: &mut Context<Self>) {
        for (key, server) in self.servers().iter() {
            let Some(backend) = self
                .connected_backend(key)
                .filter(|_| local_server::is_loopback(key.origin()))
            else {
                continue;
            };
            let providers = server
                .config()
                .into_iter()
                .flat_map(|config| &config.providers);
            for provider in providers.filter(|provider| provider.driver.as_deref() == Some(CLAUDE))
            {
                backend.recheck_sign_in(provider.instance_id.clone());
            }
        }
        cx.notify();
    }

    /// Older servers leave existing-CLI sign-in to the desktop. Servers
    /// that sign agy in themselves watch their own store and profile.
    fn local_google(&self) -> impl Iterator<Item = (&Backend, &ServerProvider)> {
        self.servers()
            .iter()
            .filter(|(key, _)| local_server::is_loopback(key.origin()))
            .filter_map(|(key, server)| Some((self.connected_backend(key)?, server.config()?)))
            .flat_map(|(backend, config)| {
                provider_settings::local_google(config)
                    .filter(|provider| !provider_settings::signs_in_through_server(provider))
                    .map(move |provider| (backend, provider))
            })
    }

    /// The `agy` CLI on this Mac signed in or out, or to another Google
    /// account: recheck each enabled local-CLI Google instance on this Mac so
    /// its status and models update at once.
    fn google_sign_in_changed(&mut self, cx: &mut Context<Self>) {
        for (backend, provider) in self.local_google() {
            backend.recheck_sign_in(provider.instance_id.clone());
        }
        cx.notify();
    }

    /// Asks the active server to read every provider's limits again.
    pub(super) fn refresh_limits(&mut self, cx: &mut Context<Self>) {
        self.take(Input::Limits(LimitsChange::Refresh), cx);
    }

    /// Takes in what redeeming a reset credit did.
    pub(super) fn reset_credit_used(
        &mut self,
        result: Result<tern_protocol::usage_limits::ConsumeResetCreditResult, String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(result) => {
                let notice = view::reset_notice(&result, cx);
                self.answer_page_reset(&notice);
                self.say(notice, cx);
                // The windows it emptied show once read again.
                self.refresh_limits(cx);
            }
            Err(error) => {
                self.answer_page_reset(&error);
                self.fail(error, cx);
            }
        }
        cx.notify();
    }

    /// Shows on the Usage page what the reset it asked for did.
    fn answer_page_reset(&mut self, outcome: &str) {
        if let Some(status) = self
            .usage_reset
            .as_mut()
            .filter(|status| status.outcome.is_none())
        {
            status.outcome = Some(outcome.to_owned());
        }
    }
}

/// The driver of Claude Code providers.
const CLAUDE: &str = "claudeAgent";

/// Looks every couple of seconds, off the UI thread, at the account the
/// folder Claude runs with is signed in to, and at the default home's, and
/// tells the workspace. Waits until the workspace knows which folder that
/// is.
pub(super) fn watch_claude_sign_in(cx: &mut Context<Workspace>) -> Task<()> {
    use tern_providers::claude_sign_in::{self, SignInWatch};
    cx.spawn(async move |this, cx| {
        let mut watched: Option<tern_providers::claude_homes::Watched> = None;
        let mut watch = SignInWatch::default();
        // The default home's account, read again when its file changes, and
        // `None` until it reads.
        let mut default: (
            Option<std::time::SystemTime>,
            Option<Option<tern_providers::claude_accounts::Identity>>,
        ) = (None, None);
        loop {
            cx.background_executor().timer(claude_sign_in::POLL).await;
            let Ok(now) = this.update(cx, |this, _| this.claude_watched()) else {
                break;
            };
            let Some(now) = now else {
                continue;
            };
            if watched.as_ref() != Some(&now) {
                // Another folder: its first look only remembers.
                watch = SignInWatch::default();
                default = (None, None);
                watched = Some(now.clone());
            }
            let checked_at = Timestamp::now();
            let (back, changed, read) = cx
                .background_spawn(async move {
                    let modified = |file: &std::path::Path| {
                        std::fs::metadata(file).and_then(|m| m.modified()).ok()
                    };
                    let changed = watch.changed(modified(&now.in_use), || {
                        let text = std::fs::read_to_string(&now.in_use).ok()?;
                        claude_sign_in::account(&text)
                    });
                    let at = modified(&now.default);
                    // A file being written may not read whole; the account
                    // stays as last read and is read again next time.
                    if (at != default.0 || default.1.is_none())
                        && let Ok(identity) =
                            tern_providers::claude_profiles::identity_read(&now.default)
                    {
                        default = (at, Some(identity));
                    }
                    (watch, changed, default)
                })
                .await;
            watch = back;
            default = read;
            let signed_in = watch.signed_in().map(str::to_owned);
            let default_account = default.1.clone();
            let alive = this.update(cx, |this, cx| {
                this.claude_signed_in(signed_in, default_account, checked_at, cx);
                if changed {
                    this.claude_sign_in_changed(cx);
                }
            });
            if alive.is_err() {
                break;
            }
        }
    })
}

/// Compatibility for older local servers with no existing-CLI sign-in support.
pub(super) fn watch_google_sign_in(cx: &mut Context<Workspace>) -> Task<()> {
    use tern_providers::google_accounts::{self, Cli, SignInWatch};
    cx.spawn(async move |this, cx| {
        let Some(cli) = Cli::here() else {
            return;
        };
        let mut watch = SignInWatch::default();
        loop {
            cx.background_executor().timer(google_accounts::POLL).await;
            let active = this
                .read_with(cx, |this, _| this.local_google().next().is_some())
                .unwrap_or(false);
            if !active {
                continue;
            }
            let cli = cli.clone();
            let (back, changed) = cx
                .background_spawn(async move {
                    let account = cli.identity().map(|identity| identity.id);
                    let changed = watch.changed(account);
                    (watch, changed)
                })
                .await;
            watch = back;
            let alive = this.update(cx, |this, cx| {
                if changed {
                    this.google_sign_in_changed(cx);
                }
            });
            if alive.is_err() {
                break;
            }
        }
    })
}

impl Workspace {
    /// Another one each time the server at `key` sent its settings, also the same
    /// ones again.
    pub(super) fn settings_revision(&self, key: &ServerKey) -> Option<tern_core::Unique> {
        let server = self.servers().get(key)?;
        Some(server.settings_revision())
    }

    /// Asks whether the server at `key` may read the usage of `subject`, called `name`, if
    /// there is anything to allow.
    pub(super) fn allow_access_dialog(
        &mut self,
        key: &ServerKey,
        subject: Subject,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.servers().get(key).map(state::Server::id) else {
            return;
        };
        let session = self.runs.backend(server).and_then(Backend::session);
        let Some(session) = session else {
            return;
        };
        let question = AccessId::fresh();
        let ask = LimitsChange::AskAccess {
            server,
            question,
            subject,
        };
        self.take(Input::Limits(ask), cx);
        if !self.state.asks_access(server, question) {
            return;
        }
        self.runs.ask_on(server, question, session);
        let agrees = self.sending(
            move |()| LimitsChange::Allowed { server, question },
            |this, allowed, _, cx| this.take(Input::Limits(allowed), cx),
            cx,
        );
        view::allow_access_dialog(name, move |cx| agrees.send((), cx), window, cx);
    }

    /// Has `server` save `input`, on the connection that the user was asked `question`
    /// for: another one may be up that the state has not heard of yet.
    fn allow_access(
        &mut self,
        server: ServerId,
        question: AccessId,
        input: UpdateSettingsInput,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.runs.asked_on(server, question) else {
            return;
        };
        let door = self.door.clone();
        cx.spawn(async move |this, cx| {
            let revision = || {
                let revision = this.read_with(cx, |this, _| {
                    let key = this.state.key_of(server)?;
                    this.settings_revision(key)
                });
                revision.ok().flatten()
            };
            let (settings, notice) = usage_access::grant(
                revision,
                session.call(UPDATE_SETTINGS, input),
                session.call(GET_SETTINGS, serde_json::json!({})),
            )
            .await;
            door.enter(&this, cx, |this, cx| {
                let current = this.runs.backend(server).and_then(Backend::session);
                if !current.is_some_and(|current| current.same_connection(&session)) {
                    return;
                }
                if let Some(settings) = settings {
                    let settings = Incoming::Backend(Box::new(Event::Settings(settings)));
                    this.take_in(server, settings, cx);
                }
                if let Some(notice) = notice {
                    this.show_access_notice(notice, cx);
                }
            })
            .await;
        })
        .detach();
    }

    fn show_access_notice(&self, notice: usage_access::Notice, cx: &mut Context<Self>) {
        let window = self.door.window();
        // The window is under update here.
        cx.defer(move |cx| {
            // It may have closed meanwhile.
            let _ = window.update(cx, |_, window, cx| {
                view::show_access_notice(notice, window, cx);
            });
        });
    }
}
