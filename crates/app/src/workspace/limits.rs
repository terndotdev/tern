//! The providers' usage limits: reading them again, at a reset and when
//! the user asks, and the thread panel's limits section, which
//! [`tern_providers_view::limits`] draws over the workspace's state.

use std::rc::Rc;
use std::time::Duration;

use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::ResetOutcome;
use tern_providers::usage_limits;
use tern_providers_view::limits::{self as view, Section};
use tern_usage::limits::ResetStatus;

use super::*;

impl Server {
    pub(super) fn remember_usage(&mut self, providers: &[ServerProvider]) {
        self.usage_reports = providers
            .iter()
            .filter_map(|provider| {
                Some((provider.instance_id.clone(), provider.usage_limits.clone()?))
            })
            .collect();
    }
}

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
            if this.servers.is_active(&self.server) {
                this.allow_access_dialog(
                    AccessSource::Thread(self.server.clone()),
                    instance.to_owned(),
                    driver.to_owned(),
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
            if this.servers.active_key().is_some_and(|key| key.0 == server)
                && let Some(config) = this
                    .servers
                    .active()
                    .and_then(|server| server.config.as_ref())
            {
                if let Err(error) = prefs::move_usage_provider(&config.providers, from, to, cx) {
                    let message = tern_providers_view::text::t(cx).limits.order_save_failed;
                    this.error = Some(format!("{message} {error}").into());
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
        let key = self.servers.active_key()?;
        let server = self.servers.active()?;
        let config = server.config.as_ref()?;
        Some(Section {
            server: &key.0,
            providers: &config.providers,
            choices: prefs::get(cx).usage_providers,
            connected: server.status == ConnectionStatus::Connected,
            refreshing: server.limits_refresh.is_shown(),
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
        let Some(config) = self
            .servers
            .active()
            .and_then(|server| server.config.as_ref())
        else {
            return false;
        };
        let now = Timestamp::now().as_second();
        config
            .providers
            .iter()
            .filter_map(|provider| provider.usage_limits.as_ref())
            .filter_map(|limits| limits.checked_at.parse::<Timestamp>().ok())
            .any(|at| now - at.as_second() < 60)
    }

    /// Reads the limits again as their details come up, unless that was done
    /// a short while ago, as upstream's usage page does when it opens.
    pub(super) fn limits_shown(&mut self, cx: &App) {
        if let Some(server) = self.servers.active_mut()
            && server.status == ConnectionStatus::Connected
            && server
                .limits_refresh
                .start_automatic(cx.background_executor().now())
        {
            server.backend.refresh_limits();
        }
    }

    /// Takes in the providers a server sent: shows the windows whose reset
    /// time has passed as reset, since the numbers they carry are no longer
    /// true, and readies a refresh for the moment the next one resets.
    pub(super) fn limits_arrived(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        self.claude_limits_arrived(from, cx);
        self.schedule_limits_refresh(from, cx);
        let now = Timestamp::now();
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        let Some(config) = &mut server.config else {
            return;
        };
        usage_limits::clear_passed_resets(&mut config.providers, now);
        let next = usage_limits::scheduled_reset(&config.providers, now, server.reset_at);
        if server.reset_at == next {
            return;
        }
        server.reset_at = next;
        server._reset_timer = next.map(|at| {
            let wait = Duration::try_from(at.duration_since(now)).unwrap_or_default()
                + usage_limits::AFTER_RESET;
            let key = from.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| this.window_reset(&key, cx));
            })
        });
    }

    /// A window of `from`'s limits reset: shows it so and reads the limits
    /// again, without waiting out the interval automatic refreshes keep.
    fn window_reset(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        server.reset_at = None;
        server._reset_timer = None;
        server.limits_refresh.note_reset();
        self.limits_arrived(from, cx);
        cx.notify();
    }

    /// Reads after a reset as soon as the connection and any earlier read allow.
    /// Otherwise arms this server's periodic refresh, even while it is off screen.
    fn schedule_limits_refresh(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        if server.status != ConnectionStatus::Connected {
            return;
        }
        if server.limits_refresh.start_at_reset() {
            server.limits_timer = None;
            server.backend.refresh_limits();
        } else if server.config.is_some()
            && server.limits_timer.is_none()
            && let Some(wait) = server
                .limits_refresh
                .automatic_wait(cx.background_executor().now())
        {
            let from = from.clone();
            server.limits_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| this.periodic_limits_refresh(&from, cx));
            }));
        }
    }

    fn periodic_limits_refresh(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        server.limits_timer = None;
        if server.status == ConnectionStatus::Connected
            && server
                .limits_refresh
                .start_automatic(cx.background_executor().now())
        {
            server.backend.refresh_limits();
        }
        self.schedule_limits_refresh(from, cx);
    }

    /// Claude on this Mac signed in or out, or moved to another account's
    /// folder: the servers on this Mac check their Claude providers again,
    /// past the sign-in they cached, which reads the limits too, instead of
    /// waiting for their own next check.
    pub(super) fn claude_sign_in_changed(&mut self, cx: &mut Context<Self>) {
        for (key, server) in self.servers.iter() {
            if !local_server::is_loopback(key.origin())
                || server.status != ConnectionStatus::Connected
            {
                continue;
            }
            let providers = server.config.iter().flat_map(|config| &config.providers);
            for provider in providers.filter(|provider| provider.driver.as_deref() == Some(CLAUDE))
            {
                server.backend.recheck_sign_in(provider.instance_id.clone());
            }
        }
        cx.notify();
    }

    /// Whether any connected server on this Mac runs Google through the local
    /// `agy` CLI, so the Keychain sign-in watch needs to poll.
    pub(super) fn has_local_google_cli(&self) -> bool {
        use tern_providers::provider_settings::{GoogleMode, google_mode};
        self.servers.iter().any(|(key, server)| {
            if !local_server::is_loopback(key.origin())
                || server.status != ConnectionStatus::Connected
            {
                return false;
            }
            let Some(config) = server.config.as_ref() else {
                return false;
            };
            config.providers.iter().any(|provider| {
                provider.driver.as_deref() == Some(ANTIGRAVITY)
                    && provider.enabled
                    && google_mode(
                        config
                            .settings
                            .provider_instances
                            .get(&provider.instance_id),
                        Some(provider),
                    ) == GoogleMode::Existing
            })
        })
    }

    /// The `agy` CLI on this Mac signed in or out, or to another Google
    /// account: recheck each enabled local-CLI Google instance on this Mac so
    /// its status and models update at once.
    fn google_sign_in_changed(&mut self, cx: &mut Context<Self>) {
        use tern_providers::provider_settings::{GoogleMode, google_mode};
        for (key, server) in self.servers.iter() {
            if !local_server::is_loopback(key.origin())
                || server.status != ConnectionStatus::Connected
            {
                continue;
            }
            let Some(config) = server.config.as_ref() else {
                continue;
            };
            for provider in config.providers.iter().filter(|provider| {
                provider.driver.as_deref() == Some(ANTIGRAVITY)
                    && provider.enabled
                    && google_mode(
                        config
                            .settings
                            .provider_instances
                            .get(&provider.instance_id),
                        Some(provider),
                    ) == GoogleMode::Existing
            }) {
                server.backend.recheck_sign_in(provider.instance_id.clone());
            }
        }
        cx.notify();
    }

    /// Asks the active server to read every provider's limits again.
    pub(super) fn refresh_limits(&mut self, cx: &mut Context<Self>) {
        if let Some(server) = self.servers.active_mut()
            && server.status == ConnectionStatus::Connected
        {
            if server.limits_refresh.start() {
                server.backend.refresh_limits();
            }
            cx.notify();
        }
    }

    /// Takes in how a refresh of the limits ended. Only a failure of one the
    /// user asked for shows.
    pub(super) fn limits_refreshed(
        &mut self,
        from: &ServerKey,
        result: Result<(), String>,
        active: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        let asked = server.limits_refresh.finish(cx.background_executor().now());
        server.limits_timer = None;
        self.schedule_limits_refresh(from, cx);
        if let Err(error) = result
            && asked
            && active
        {
            self.error = Some(error.into());
        }
        if asked && active {
            cx.notify();
        }
    }

    /// Takes in what redeeming a reset credit did.
    pub(super) fn reset_credit_used(
        &mut self,
        result: Result<tern_protocol::usage_limits::ConsumeResetCreditResult, String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(result) => {
                let t = t(cx);
                let outcome = match result.outcome {
                    ResetOutcome::Reset => t.reset_done,
                    ResetOutcome::NothingToReset => t.reset_nothing,
                    ResetOutcome::NoCredit => t.reset_no_credit,
                    ResetOutcome::AlreadyRedeemed => t.reset_already_used,
                    ResetOutcome::Other => t.reset_answered,
                };
                let notice = match result.warning {
                    Some(warning) => format!("{outcome} {warning}"),
                    None => outcome.to_owned(),
                };
                self.answer_page_reset(&notice);
                self.notice = Some(notice.into());
                // The windows it emptied show once read again.
                self.refresh_limits(cx);
            }
            Err(error) => {
                self.answer_page_reset(&error);
                self.error = Some(error.into());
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

/// For `TERN_DEBUG_USAGE_RESET_IN`: when the made-up Codex session resets,
/// that many seconds after tern started.
#[cfg(debug_assertions)]
fn debug_reset() -> Option<String> {
    static AT: std::sync::LazyLock<Option<String>> = std::sync::LazyLock::new(|| {
        let seconds: i64 = std::env::var("TERN_DEBUG_USAGE_RESET_IN")
            .ok()?
            .parse()
            .ok()?;
        let at = Timestamp::now().checked_add(jiff::SignedDuration::from_secs(seconds));
        at.ok().map(|at| at.to_string())
    });
    AT.clone()
}

/// The driver of Claude Code providers.
const CLAUDE: &str = "claudeAgent";
/// The driver of Google (Antigravity) providers.
const ANTIGRAVITY: &str = "antigravity";

/// Looks every couple of seconds, off the UI thread, at the account the
/// folder Claude runs with is signed in to, and at the default home's, and
/// tells the workspace. Waits until the workspace knows which folder that
/// is.
pub(super) fn watch_claude_sign_in(cx: &mut Context<Workspace>) -> Task<()> {
    use tern_providers::claude_sign_in::{self, SignInWatch};
    cx.spawn(async move |this, cx| {
        let mut watched: Option<super::accounts::Watched> = None;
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
                        && let Ok(identity) = crate::claude_profiles::identity_read(&now.default)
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

/// Looks every couple of seconds at `agy`'s Keychain sign-in on this Mac
/// while a connected local server has Google on in local CLI mode, and tells
/// the workspace when the signed-in Google account changes.
pub(super) fn watch_google_sign_in(cx: &mut Context<Workspace>) -> Task<()> {
    use tern_providers::google_accounts::{self, SignInWatch};
    cx.spawn(async move |this, cx| {
        let Some(cli) = crate::google_accounts::Cli::here() else {
            return;
        };
        let mut watch = SignInWatch::default();
        loop {
            cx.background_executor().timer(google_accounts::POLL).await;
            let active = this
                .read_with(cx, |this, _| this.has_local_google_cli())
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

/// For a debug build run with `TERN_DEBUG_USAGE_LIMITS` set: providers with
/// made-up limits, so the bar can be seen without reading a real account.
/// Each takes the place of the server's provider of its driver, if there is
/// one, so no provider shows twice. Their instance ids name nothing on the
/// server, so a refresh or a reset of them changes nothing there. Set to
/// `several`, Claude and Codex each have a second account, with emails and
/// plans, for the Usage page's pools, and Antigravity waits for the user to
/// allow usage access instead of showing its model groups. With
/// `TERN_DEBUG_USAGE_RESET_IN` set to a number of seconds, Codex's session
/// resets that long after tern started, to see the bar refresh at a reset.
#[cfg(debug_assertions)]
pub(super) fn add_debug_limits(providers: &mut Vec<ServerProvider>) {
    let Some(mode) = std::env::var_os("TERN_DEBUG_USAGE_LIMITS") else {
        return;
    };
    let several = mode == "several";
    let now = Timestamp::now();
    let at = |minutes: i64| {
        now.checked_add(jiff::SignedDuration::from_mins(minutes))
            .unwrap_or(now)
            .to_string()
    };
    let checked = at(-3);
    let base = |id: &str, name: &str, driver: &str| {
        serde_json::json!({
            "instanceId": id, "driver": driver, "displayName": name,
            "enabled": true, "installed": true, "status": "ready",
            "auth": { "status": "authenticated" }, "models": [],
        })
    };
    let mut claude = base("debug-claude", "Claude", "claudeAgent");
    claude["usageLimits"] = serde_json::json!({
        "checkedAt": checked,
        "windows": [
            { "id": "seven_day_fable", "kind": "weekly", "label": "Weekly · Fable",
              "usedPercent": 12, "resetsAt": at(3 * 24 * 60 + 200), "windowDurationMins": 10080 },
            { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 41,
              "resetsAt": at(3 * 24 * 60 + 200), "windowDurationMins": 10080 },
            { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 28.4,
              "resetsAt": at(130), "windowDurationMins": 300 },
        ],
    });
    let mut codex = base("debug-codex", "Codex", "codex");
    codex["usageLimits"] = serde_json::json!({
        "checkedAt": checked,
        "windows": [
            { "id": "primary", "kind": "session", "label": "Session", "usedPercent": 95,
              "resetsAt": debug_reset().unwrap_or_else(|| at(42)), "windowDurationMins": 300 },
            { "id": "secondary", "kind": "weekly", "label": "Weekly", "usedPercent": 63,
              "resetsAt": at(9 * 24 * 60), "windowDurationMins": 10080 },
        ],
        "resetCredits": { "availableCount": 1, "nextExpiresAt": at(4 * 24 * 60 + 90) },
        "externalUsage": { "label": "Usage dashboard", "url": "https://example.com/usage" },
    });
    let mut antigravity = base("debug-antigravity", "Antigravity", "antigravity");
    antigravity["usageLimits"] = serde_json::json!({
        "checkedAt": checked,
        "windows": [
            { "id": "gemini_pro_5h", "kind": "session", "label": "Session · Gemini Pro",
              "usedPercent": 48, "resetsAt": at(165), "windowDurationMins": 300 },
            { "id": "gemini_pro_weekly", "kind": "weekly", "label": "Weekly · Gemini Pro",
              "usedPercent": 82, "resetsAt": at(4 * 24 * 60 + 180), "windowDurationMins": 10080 },
            { "id": "gemini_flash_5h", "kind": "session", "label": "Session · Gemini Flash",
              "usedPercent": 15, "resetsAt": at(250), "windowDurationMins": 300 },
        ],
    });
    let mut grok = base("debug-grok", "Grok", "grok");
    grok["auth"] = serde_json::json!({ "status": "unauthenticated" });
    let mut more = Vec::new();
    if several {
        claude["auth"] = serde_json::json!({ "status": "authenticated",
            "label": "Claude Max Subscription", "email": "opal@example.com" });
        codex["auth"] = serde_json::json!({ "status": "authenticated",
            "label": "ChatGPT Pro 200 Subscription", "email": "river@example.com" });
        codex["usageLimits"]["externalUsage"] = serde_json::json!({
            "label": "ChatGPT", "url": "https://chatgpt.com/#settings/Usage" });
        let mut side = base("debug-claude-side", "Claude (side)", "claudeAgent");
        side["auth"] = serde_json::json!({ "status": "authenticated",
            "label": "Claude Pro Subscription", "email": "side@example.org" });
        side["usageLimits"] = serde_json::json!({
            "checkedAt": checked,
            "windows": [
                { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 100,
                  "resetsAt": at(26 * 60), "windowDurationMins": 10080 },
                { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 10,
                  "resetsAt": at(40), "windowDurationMins": 300 },
            ],
        });
        let mut team = base("debug-codex-team", "Codex (team)", "codex");
        team["auth"] = serde_json::json!({ "status": "authenticated",
            "label": "ChatGPT Plus Subscription", "email": "team@example.org" });
        team["usageLimits"] = serde_json::json!({
            "checkedAt": checked,
            "windows": [
                { "id": "primary", "kind": "session", "label": "Session", "usedPercent": 22,
                  "resetsAt": at(180), "windowDurationMins": 300 },
                { "id": "secondary", "kind": "weekly", "label": "Weekly", "usedPercent": 35,
                  "resetsAt": at(2 * 24 * 60), "windowDurationMins": 10080 },
            ],
            "resetCredits": { "availableCount": 2, "nextExpiresAt": at(6 * 24 * 60),
                "options": [
                    { "creditId": "session", "label": "Session", "availableCount": 1,
                      "description": "Empties the session window." },
                    { "creditId": "weekly", "label": "Weekly", "availableCount": 1,
                      "description": "Empties the weekly window.", "expiresAt": at(6 * 24 * 60) },
                ] },
            "externalUsage": { "label": "ChatGPT", "url": "https://chatgpt.com/#settings/Usage" },
        });
        antigravity["usageLimits"] = serde_json::json!({
            "checkedAt": checked, "windows": [], "needsUsageAccess": true,
        });
        more = vec![side, team];
    }
    providers.retain(|provider| !provider.instance_id.starts_with("debug-"));
    for made_up in [claude, codex, antigravity, grok]
        .into_iter()
        .filter_map(|provider| serde_json::from_value::<ServerProvider>(provider).ok())
    {
        match providers
            .iter()
            .position(|provider| provider.driver == made_up.driver)
        {
            Some(index) => providers[index] = made_up,
            None => providers.push(made_up),
        }
    }
    providers.extend(
        more.into_iter()
            .filter_map(|provider| serde_json::from_value::<ServerProvider>(provider).ok()),
    );
}

pub(super) enum AccessSource {
    Thread(ServerKey),
    Page(ServerKey),
}

impl AccessSource {
    fn key(&self) -> &ServerKey {
        match self {
            Self::Thread(key) | Self::Page(key) => key,
        }
    }

    fn can_ask(&self, config: &ServerConfig, instance: &str, driver: &str) -> bool {
        (!matches!(self, Self::Thread(_))
            || still_needs_limits(&config.providers, instance, driver))
            && can_request(
                instance,
                driver,
                config.settings.provider_instances.get(instance),
            )
    }
}

// The page requests transcript access independently of live limit reports.
fn still_needs_limits(providers: &[ServerProvider], instance: &str, driver: &str) -> bool {
    usage_limits::providers(providers).iter().any(|item| {
        item.instance_id == instance
            && item.driver.unwrap_or(item.instance_id) == driver
            && matches!(item.state, usage_limits::LimitsState::NeedsAccess)
    })
}

fn same_saved(
    settings: &ServerSettings,
    instance: &str,
    saved: Option<&serde_json::Value>,
) -> bool {
    settings.provider_instances.get(instance) == saved
}

fn can_request(instance: &str, driver: &str, saved: Option<&serde_json::Value>) -> bool {
    use tern_providers::provider_settings::{Service, is_enabled};
    is_enabled(saved, driver)
        && match saved {
            Some(entry) => entry["driver"] == driver && entry["usageAccess"].is_null(),
            None => Service::ALL
                .iter()
                .any(|s| s.default_instance() == instance && s.driver() == driver),
        }
}

/// A prompt belongs to one instance on one live connection.
pub(super) struct AccessAsk {
    session: tern_backend::Session,
    from_thread: bool,
    instance: String,
    driver: String,
    saved: Option<serde_json::Value>,
}

impl Server {
    fn pending_access(&self, ask: &Rc<AccessAsk>) -> bool {
        self.usage_prompt
            .as_ref()
            .is_some_and(|pending| pending.ptr_eq(&Rc::downgrade(ask)))
            && self
                .backend
                .session()
                .is_some_and(|session| session.same_connection(&ask.session))
    }

    pub(super) fn check_limits_prompt(&mut self, providers: &[ServerProvider]) {
        if let Some(ask) = self.usage_prompt.as_ref().and_then(std::rc::Weak::upgrade)
            && ask.from_thread
            && !still_needs_limits(providers, &ask.instance, &ask.driver)
        {
            self.usage_prompt = None;
        }
    }

    /// A removal followed by a recreation must not revive an old prompt.
    pub(super) fn check_usage_prompt(&mut self, settings: &ServerSettings) {
        self.settings_revision
            .set(self.settings_revision.get().wrapping_add(1));
        if let Some(ask) = self.usage_prompt.as_ref().and_then(std::rc::Weak::upgrade)
            && !same_saved(settings, &ask.instance, ask.saved.as_ref())
        {
            self.usage_prompt = None;
        }
    }
}

impl Workspace {
    pub(super) fn allow_access_dialog(
        &mut self,
        source: AccessSource,
        instance: String,
        driver: String,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = source.key().clone();
        let Some(server) = self.servers.get_mut(&key) else {
            return;
        };
        let (Some(session), Some(config)) = (server.backend.session(), server.config.as_ref())
        else {
            return;
        };
        if !source.can_ask(config, &instance, &driver) {
            return;
        }
        let saved = config.settings.provider_instances.get(&instance).cloned();
        let ask = Rc::new(AccessAsk {
            from_thread: matches!(source, AccessSource::Thread(_)),
            session,
            instance,
            driver,
            saved,
        });
        server.usage_prompt = Some(Rc::downgrade(&ask));
        let workspace = cx.weak_entity();
        view::allow_access_dialog(
            name,
            move |cx| {
                let _ = workspace.update(cx, |this, cx| this.confirm_usage(&key, &ask, cx));
            },
            window,
            cx,
        );
    }

    fn confirm_usage(&mut self, key: &ServerKey, ask: &Rc<AccessAsk>, cx: &mut Context<Self>) {
        use tern_protocol::server::{GET_SETTINGS, UPDATE_SETTINGS, UpdateSettingsInput};
        let Some(server) = self.servers.get_mut(key) else {
            return;
        };
        if !server.pending_access(ask) {
            return;
        }
        server.usage_prompt = None;
        let Some(config) = &server.config else { return };
        if !same_saved(&config.settings, &ask.instance, ask.saved.as_ref()) {
            return;
        }
        let input = UpdateSettingsInput::allow_usage_access_if_unchanged(
            &ask.instance,
            &ask.driver,
            ask.saved.as_ref(),
        );
        let revision = server.settings_revision.clone();
        let session = ask.session.clone();
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let result = grant_access(
                &revision,
                session.call(UPDATE_SETTINGS, input),
                session.call(GET_SETTINGS, serde_json::json!({})),
            )
            .await;
            let _ = this.update(cx, |this, cx| {
                let Some(current) = this
                    .servers
                    .get(&key)
                    .and_then(|server| server.backend.session())
                else {
                    return;
                };
                if !current.same_connection(&session) {
                    return;
                }
                let (settings, notice) = result;
                if let Some(settings) = settings {
                    this.receive(&key, Event::Settings(settings), cx);
                }
                if let Some(notice) = notice {
                    let _ = this
                        .window
                        .update(cx, |_, window, cx| notice.show(window, cx));
                }
            });
        })
        .detach();
    }
}

#[derive(Debug, PartialEq, Eq)]
enum GrantNotice {
    Changed,
    OldServer,
    Unconfirmed,
}

impl GrantNotice {
    fn show(self, window: &mut Window, cx: &mut App) {
        use gpui_kit::component::notification::{Notification, NotificationDelivery};
        let text = tern_providers_view::text::t(cx).limits;
        let note = match self {
            Self::Changed => Notification::warning(text.access_changed),
            Self::OldServer => Notification::error(text.access_old_server),
            Self::Unconfirmed => Notification::error(text.access_unconfirmed),
        };
        window.push_notification(note.delivery(NotificationDelivery::InApp), cx);
    }
}

/// Both calls are lazy and tied to the same session. A conflict consumes the
/// decision. Only a read may follow it, never an unconditional write.
async fn grant_access(
    revision: &std::cell::Cell<u64>,
    write: impl Future<Output = Result<ServerSettings, tern_core::RpcError>>,
    refresh: impl Future<Output = Result<ServerSettings, tern_core::RpcError>>,
) -> (Option<ServerSettings>, Option<GrantNotice>) {
    use tern_core::RpcError;
    let mut before = revision.get();
    let (settings, notice) = match write.await {
        Ok(settings) => (Some(settings), None),
        Err(RpcError::Failed(error)) if error["_tag"] == "ProviderInstanceConflict" => {
            before = revision.get();
            (refresh.await.ok(), Some(GrantNotice::Changed))
        }
        Err(RpcError::Failed(error))
            if error["_tag"] == "ServerSettingsError"
                && error["operation"] == "normalize"
                && error["cause"].as_str().is_some_and(|cause| {
                    cause.contains("unknown variant `allowUsageAccessIfUnchanged`")
                }) =>
        {
            return (None, Some(GrantNotice::OldServer));
        }
        Err(_) => return (None, Some(GrantNotice::Unconfirmed)),
    };
    // A subscription may have delivered a newer full snapshot during either RPC.
    (settings.filter(|_| before == revision.get()), notice)
}

#[cfg(test)]
mod access_tests {
    use super::{
        AccessSource, GrantNotice, ServerConfig, ServerKey, ServerProvider, ServerSettings,
        grant_access, same_saved, still_needs_limits,
    };
    use serde_json::json;
    use std::cell::Cell;
    use tern_core::RpcError;

    #[test]
    fn page_and_thread_review_only_the_selected_servers_eligible_entry() {
        let mut config: ServerConfig = serde_json::from_value(json!({
            "providers": [{"instanceId":"work", "driver":"codex", "enabled":true,
                "installed":true, "status":"ready", "models":[],
                "usageLimits":{"checkedAt":"2026-12-17T00:00:00Z","needsUsageAccess":true}}],
            "settings":{"providerInstances":{"work":{"driver":"codex","label":"selected"}}}
        }))
        .unwrap();
        let key = ServerKey("selected".into());
        let page = AccessSource::Page(key.clone());
        let thread = AccessSource::Thread(key.clone());
        for source in [&page, &thread] {
            assert_eq!(source.key(), &key);
            assert!(source.can_ask(&config, "work", "codex"));
            assert!(!source.can_ask(&config, "work", "claudeAgent"));
        }
        config.providers.clear();
        assert!(page.can_ask(&config, "work", "codex"));
        assert!(!thread.can_ask(&config, "work", "codex"));
        config.settings.provider_instances.clear();
        assert!(!page.can_ask(&config, "work", "codex"));
    }

    async fn conflict() -> Result<ServerSettings, RpcError> {
        Err(RpcError::Failed(json!({"_tag":"ProviderInstanceConflict"})))
    }

    #[tokio::test]
    async fn conflict_reads_once_and_discards_a_refresh_overtaken_by_a_notification() {
        let revision = Cell::new(0);
        let refreshed: ServerSettings = serde_json::from_value(json!({
            "providerInstances":{"work":{"driver":"codex","label":"changed"}}
        }))
        .unwrap();
        let result = grant_access(&revision, conflict(), async { Ok(refreshed.clone()) }).await;
        assert_eq!(
            result,
            (Some(refreshed.clone()), Some(GrantNotice::Changed))
        );
        let late = grant_access(&revision, conflict(), async {
            revision.set(1);
            Ok(refreshed)
        })
        .await;
        assert_eq!(late, (None, Some(GrantNotice::Changed)));
        let interrupted =
            grant_access(&revision, conflict(), async { Err(RpcError::Interrupted) }).await;
        assert_eq!(interrupted, (None, Some(GrantNotice::Changed)));
    }

    #[tokio::test]
    async fn success_and_legacy_rejection_issue_no_follow_up_request() {
        let revision = Cell::new(0);
        let refresh = || async { panic!("unexpected refresh") };
        let success = grant_access(
            &revision,
            async { Ok(ServerSettings::default()) },
            refresh(),
        )
        .await;
        assert_eq!(success, (Some(ServerSettings::default()), None));
        let legacy = RpcError::Failed(json!({
            "_tag":"ServerSettingsError","operation":"normalize",
            "settingsPath":"/fake/private/path",
            "cause":"unknown variant `allowUsageAccessIfUnchanged`, expected one of `create`, `upsert`, `remove`"
        }));
        let result = grant_access(&revision, async { Err(legacy) }, refresh()).await;
        assert_eq!(result, (None, Some(GrantNotice::OldServer)));
        let lost = grant_access(
            &revision,
            async { Err(RpcError::Closed("fake private detail".into())) },
            refresh(),
        )
        .await;
        assert_eq!(lost, (None, Some(GrantNotice::Unconfirmed)));
    }

    #[test]
    fn limits_prompt_requires_the_same_eligible_provider() {
        let mut provider: ServerProvider = serde_json::from_value(json!({
            "instanceId":"shared", "driver":"codex", "enabled":true, "installed":true,
            "status":"ready", "models":[], "usageLimits":{"checkedAt":"2026-12-17T00:00:00Z","needsUsageAccess":true}
        })).unwrap();
        let valid =
            |p: &ServerProvider| still_needs_limits(std::slice::from_ref(p), "shared", "codex");
        assert!(valid(&provider));
        assert!(!still_needs_limits(&[], "shared", "codex"));
        assert!(!still_needs_limits(
            std::slice::from_ref(&provider),
            "shared",
            "claudeAgent"
        ));
        provider.installed = false;
        assert!(!valid(&provider));
        provider.installed = true;
        provider.usage_limits = None;
        assert!(!valid(&provider));
    }

    #[test]
    fn only_implicit_defaults_may_start_without_settings() {
        use super::can_request;
        assert!(can_request("codex", "codex", None));
        assert!(!can_request("custom", "codex", None));
        assert!(!can_request(
            "custom",
            "codex",
            Some(&json!({"driver":"claudeAgent"}))
        ));
        assert!(!can_request(
            "custom",
            "codex",
            Some(&json!({"driver":"codex","enabled":false}))
        ));
        assert!(!can_request(
            "custom",
            "codex",
            Some(&json!({"driver":"codex","usageAccess":"denied"}))
        ));
    }

    #[test]
    fn settings_read_checks_only_the_prompted_entry() {
        let mut settings = ServerSettings::default();
        let saved = json!({"driver":"codex", "label":"first"});
        assert!(!same_saved(&settings, "shared", Some(&saved)));
        settings
            .provider_instances
            .insert("shared".into(), saved.clone());
        settings
            .provider_instances
            .insert("other".into(), json!({}));
        assert!(same_saved(&settings, "shared", Some(&saved)));
        assert!(!same_saved(&settings, "shared", None));
        settings.provider_instances["shared"]["label"] = json!("second");
        assert!(!same_saved(&settings, "shared", Some(&saved)));
    }
}
