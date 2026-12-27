//! The Usage page, which shows over the whole window from the sidebar's
//! footer, the Go menu, the command palette and its shortcut, with the
//! agents' usage limits under its "한도" tab.

use std::collections::BTreeSet;

use tern_protocol::server::AuthStatus;
use tern_protocol::usage::{
    PROVIDER_ANTIGRAVITY, PROVIDER_CLAUDE, PROVIDER_CODEX, UsageAccessRequest,
};
use tern_providers::claude_accounts::plan_size;
use tern_providers::provider_settings::{self, Service};
use tern_providers::usage_access::{self, Subject};
use tern_providers::usage_comparison::{Availability, Source};
use tern_providers::usage_limits;
use tern_usage::limits::{Account, Choice, codex_capacity};
use tern_usage_view::host::Host;
use tern_usage_view::page::UsagePage;

use super::*;

impl Workspace {
    /// Shows the Usage page over the window, or closes it when it shows.
    pub(super) fn toggle_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.usage.is_some() {
            self.close_usage(window, cx);
            return;
        }
        self.focus_before_usage = window.focused(cx);
        let page = cx.new(|cx| UsagePage::new(window, cx));
        page.read(cx).focus_handle().clone().focus(window, cx);
        self.usage = Some(page);
        cx.notify();
    }

    /// Closes the Usage page, back to the view under it and its focus.
    pub(super) fn close_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.usage.take().is_none() {
            return;
        }
        self.usage_reset = None;
        match self.focus_before_usage.take() {
            Some(before) => before.focus(window, cx),
            None => self.focus_handle.focus(window, cx),
        }
        cx.notify();
    }

    /// Closes the page for the thread under it that was opened from outside the
    /// window, once the window is free: a click in it can lead here.
    pub(super) fn uncover_thread(&mut self, cx: &mut Context<Self>) {
        if self.usage.is_none() {
            return;
        }
        let (window, workspace) = (self.window, cx.weak_entity());
        cx.defer(move |cx| {
            // The window may have closed meanwhile.
            let _ = window.update(cx, |_, window, cx| {
                workspace.update(cx, |this, cx| this.close_usage(window, cx))
            });
        });
    }

    /// Reads the server at `key` again on the page, as when it connects
    /// or its settings change, or takes in a server added or removed.
    pub(super) fn refresh_usage(&self, key: &ServerKey, cx: &mut App) {
        if let Some(page) = &self.usage {
            page.update(cx, |page, cx| page.server_changed(key.origin(), cx));
        }
    }

    /// Asks before letting the server at `server` read a provider's usage
    /// files, with the instance's saved settings, as the thread panel's
    /// limits do.
    fn allow_usage_from_page(
        &mut self,
        server: String,
        request: UsageAccessRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.allow_access_dialog(
            ServerKey(server),
            Subject {
                source: usage_access::Source::Page,
                instance: request.instance_id,
                driver: request.driver,
            },
            tern_usage::providers::label(&request.provider),
            window,
            cx,
        );
    }
}

impl Workspace {
    /// Every account the comparison lists, as the limits tab pools them:
    /// the saved Claude accounts with their last readings, and the active
    /// server's agent instances with their reset credits and usage pages.
    fn limit_accounts(&self, cx: &App) -> Vec<Account> {
        let locale = text::locale(cx);
        let server = self.servers.active_key().and_then(|key| {
            self.server_names()
                .into_iter()
                .find(|(named, _)| named == key)
                .map(|(_, name)| name)
        });
        let config = self
            .servers
            .active()
            .and_then(|server| server.config.as_ref());
        let reports = self.servers.active().map(|server| &server.usage_reports);
        self.usage_comparison(cx)
            .into_iter()
            .filter_map(|source| {
                let instance = source.instance_id.as_deref();
                let provider = config
                    .and_then(|config| provider_settings::provider(&config.providers, instance?));
                let report = instance.and_then(|id| reports?.get(id));
                let signed_in = provider
                    .and_then(|p| p.auth.as_ref())
                    .is_some_and(|auth| auth.status == AuthStatus::Authenticated);
                let external_usage = report
                    .and_then(|report| report.external_usage.clone())
                    .filter(|_| signed_in);
                // Only what reported windows pools; a usage page shows
                // for the others too, as upstream's links do.
                let reading = source
                    .reading
                    .as_ref()
                    .filter(|_| source.availability == Availability::Reported);
                if reading.is_none() && external_usage.is_none() {
                    return None;
                }
                Some(account(
                    &source,
                    reading,
                    report,
                    external_usage,
                    server
                        .as_ref()
                        .filter(|_| instance.is_some() && provider.is_some()),
                    locale,
                ))
            })
            .collect()
    }

    /// Asks before redeeming a reset credit from the Usage page, as the
    /// thread panel's limits do, and shows on the page what it did.
    fn use_reset_from_page(
        &mut self,
        instance: String,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = &tern_providers_view::text::t(cx).limits;
        let body = match (choice.label, choice.description) {
            (Some(label), Some(description)) => (t.use_reset_option_body)(&label, &description),
            _ => t.use_reset_body.to_owned(),
        };
        let workspace = cx.weak_entity();
        let credit_id = choice.credit_id;
        tern_providers_view::limits::use_reset_dialog(
            body,
            move |cx| {
                let (instance, credit_id) = (instance.clone(), credit_id.clone());
                let _ = workspace.update(cx, |this, cx| {
                    this.redeem_reset_credit(instance, credit_id, true, cx);
                });
            },
            window,
            cx,
        );
    }
}

/// One comparison source as the pools take it.
fn account(
    source: &Source,
    reading: Option<&tern_providers::usage_comparison::Reading>,
    report: Option<&tern_protocol::usage_limits::UsageLimits>,
    external_usage: Option<tern_protocol::usage_limits::ExternalUsage>,
    server: Option<&String>,
    locale: tern_l10n::Locale,
) -> Account {
    let provider = provider_of(source.service);
    let capacity = source
        .plan
        .as_deref()
        .and_then(|plan| match source.service {
            Service::Claude => Some(plan_size(Some(plan))),
            Service::Codex => codex_capacity(plan),
            Service::Google => None,
        });
    let windows = reading.map_or_else(Vec::new, |reading| {
        usage_limits::ordered(&reading.windows)
            .into_iter()
            .map(|window| {
                let label = usage_limits::label(window, locale);
                let label = match locale {
                    tern_l10n::Locale::English => label,
                    tern_l10n::Locale::Korean => label.replace(" · ", " / "),
                };
                tern_protocol::usage_limits::UsageWindow {
                    label,
                    ..window.clone()
                }
            })
            .collect()
    });
    let now = jiff::Timestamp::now();
    Account {
        key: source
            .instance_id
            .clone()
            .unwrap_or_else(|| format!("{}:{}", provider, source.name)),
        provider: provider.to_owned(),
        // An email is shown masked, as everywhere tern shows one.
        name: if source.name.contains('@') {
            provider_settings::mask_email(&source.name)
        } else {
            source.name.clone()
        },
        email: source.email.clone(),
        plan: source.plan.as_deref().map(provider_settings::plan_label),
        capacity,
        signed_in: server.cloned().into_iter().collect(),
        redeem: report
            .filter(|report| report.reset_credits.is_some())
            .and(source.instance_id.clone()),
        cached: reading.is_some_and(|reading| reading.is_cached(now)),
        checked_at: reading.and_then(|reading| reading.checked_at.parse().ok()),
        windows,
        reset_credits: report.and_then(|report| report.reset_credits.clone()),
        external_usage,
        message: report
            .and_then(|report| report.unavailable.as_ref())
            .and_then(|unavailable| unavailable.message.clone()),
    }
}

/// The name the usage answer gives `service`'s agent.
fn provider_of(service: Service) -> &'static str {
    match service {
        Service::Claude => PROVIDER_CLAUDE,
        Service::Codex => PROVIDER_CODEX,
        Service::Google => PROVIDER_ANTIGRAVITY,
    }
}

/// The limits tab: the comparison of every saved Claude account and agent
/// instance that Settings showed, without the agents the page hides.
fn render_limits(hidden: &BTreeSet<String>, cx: &App) -> AnyElement {
    let shown = |service: Service| !hidden.contains(provider_of(service));
    let mut sources = workspace(cx).map_or_else(Vec::new, |workspace| {
        workspace.read(cx).usage_comparison(cx)
    });
    sources.retain(|source| shown(source.service));
    tern_providers_view::usage_comparison::render(&sources, cx)
}

fn workspace(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade())
}

/// Lets the Usage page reach the active server, the providers' marks and
/// the workspace.
pub fn install_usage(cx: &mut App) {
    cx.set_global(tern_usage_view::prices::Host {
        targets: price_targets,
        observe: |cx, notify| {
            let workspace = workspace(cx)?;
            Some(cx.observe(&workspace, move |_, cx| notify(cx)))
        },
    });
    cx.set_global(Host {
        servers: usage_servers,
        mark: tern_providers_view::usage::provider_icon,
        limits: render_limits,
        limit_accounts: |cx| {
            workspace(cx).map_or_else(Vec::new, |workspace| workspace.read(cx).limit_accounts(cx))
        },
        use_reset: |instance, choice, window, cx| {
            if let Some(workspace) = workspace(cx) {
                workspace.update(cx, |workspace, cx| {
                    workspace.use_reset_from_page(instance, choice, window, cx)
                });
            }
        },
        reset_status: |cx| workspace(cx)?.read(cx).usage_reset.clone(),
        window_row: |window, label, pace, cx| {
            use tern_providers_view::usage::{self, PaceMark};
            // Each line that marks its pace opens an account card on hover,
            // which says what the marker means, so it carries no hover text.
            let mark = if pace {
                PaceMark::Marker
            } else {
                PaceMark::Hidden
            };
            usage::window_row(window, label, mark, text::locale(cx), cx)
        },
        email: tern_providers_view::email::masked,
        refresh_limits: |cx| {
            if let Some(workspace) = workspace(cx) {
                workspace.update(cx, |workspace, cx| workspace.refresh_limits(cx));
            }
        },
        limits_refreshing: |cx| {
            workspace(cx)
                .and_then(|workspace| {
                    let workspace = workspace.read(cx);
                    let server = workspace.servers.active()?;
                    Some(server.limits_refresh.is_shown())
                })
                .unwrap_or(false)
        },
        allow_access: |server, request, window, cx| {
            if let Some(workspace) = workspace(cx) {
                workspace.update(cx, |workspace, cx| {
                    workspace.allow_usage_from_page(server, request, window, cx)
                });
            }
        },
        close: |window, cx| {
            if let Some(workspace) = workspace(cx) {
                workspace.update(cx, |workspace, cx| workspace.close_usage(window, cx));
            }
        },
        fake: false,
    });
}

/// Every saved server, as the sidebar names and orders them, with how the
/// app reaches it: the Usage page reads each one picked.
fn usage_servers(cx: &App) -> Vec<tern_usage_view::host::Server> {
    use tern_usage::servers::Link;
    let Some(workspace) = workspace(cx) else {
        return Vec::new();
    };
    let workspace = workspace.read(cx);
    workspace
        .server_names()
        .into_iter()
        .filter_map(|(key, label)| {
            let server = workspace.servers.get(&key)?;
            let link = match server.status {
                ConnectionStatus::Connected => Link::Connected,
                ConnectionStatus::Connecting | ConnectionStatus::Disconnected(_) => {
                    Link::Connecting
                }
                ConnectionStatus::Unauthorized | ConnectionStatus::Unencrypted => Link::Refused,
            };
            Some(tern_usage_view::host::Server {
                key: key.origin().to_owned(),
                label,
                link,
                backend: (link == Link::Connected).then(|| server.backend.clone()),
            })
        })
        .collect()
}

/// Price settings belong to the server that advertised them on this session.
/// The Usage page's active server and provider filter do not direct writes.
fn price_targets(cx: &App) -> Vec<tern_usage_view::prices::Target> {
    let Some(workspace) = workspace(cx) else {
        return Vec::new();
    };
    let workspace = workspace.read(cx);
    workspace
        .server_names()
        .into_iter()
        .filter_map(|(key, label)| {
            let server = workspace.servers.get(&key)?;
            let session = server.backend.session()?;
            let capabilities = &session.environment()?.capabilities;
            (server.status == ConnectionStatus::Connected
                && capabilities.usage_price_overrides
                && capabilities.usage_model_aliases)
                .then(|| tern_usage_view::prices::Target {
                    label,
                    address: key.label().to_owned(),
                    session,
                })
        })
        .collect()
}
