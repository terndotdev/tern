//! The providers' usage limits: reading them again, at a reset and when
//! the user asks, and the thread panel's limits section, which shows every
//! agent that reports them in the user's order. Right-clicking
//! the section reads them again, opens a usage page, redeems a reset and
//! chooses which agents show.

use std::time::Duration;

use gpui_kit::component::menu::ContextMenuExt as _;

use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::{ResetOutcome, UsageLimits, UsageWindow};
use tern_providers::usage_limits::{self, LimitsState};
use tern_usage::limits::ResetStatus;

use super::*;
use tern_providers_view::usage::{provider_icon, window_row};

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

/// The provider card being dragged, and the label shown beside the pointer.
#[derive(Clone)]
struct DraggedProvider {
    server: ServerKey,
    instance: String,
    name: SharedString,
    driver: Option<String>,
}

impl Render for DraggedProvider {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .relative()
            .right(px(134.))
            .w(px(128.))
            .gap_2()
            .px_2()
            .py_1()
            .rounded(px(look::RADIUS_LG))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.foreground)
            .text_xs()
            .shadow_lg()
            .cursor_grabbing()
            .child(provider_icon(self.driver.as_deref(), 14., cx))
            .child(div().truncate().child(self.name.clone()))
    }
}

impl Workspace {
    /// The limits section: every agent that reports limits and that the
    /// user did not hide, each with its mark and name and a line per window.
    /// The heading carries no usage, as the rows show every window.
    /// Right-clicking reads the limits again, opens an agent's usage page,
    /// redeems a reset credit and chooses which agents show.
    pub(super) fn render_limits(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let server = self.servers.active_key()?;
        let config = self.servers.active()?.config.as_ref()?;
        let choices = prefs::get(cx).usage_providers;
        let items = choices.ordered_providers(&config.providers);
        if items.is_empty() {
            return None;
        }
        let shown: Vec<_> = items
            .iter()
            .filter(|item| choices.is_visible(item))
            .collect();
        let workspace = cx.weak_entity();
        let body = if shown.is_empty() {
            note(t(cx).limits_all_hidden.into(), cx)
        } else {
            let reorder_on = (shown.len() > 1).then_some(server);
            v_flex()
                .gap_1()
                .children(
                    shown
                        .iter()
                        .map(|item| self.provider_limits(item, &workspace, reorder_on, cx)),
                )
                .into_any_element()
        };
        let body = div()
            .id("thread-limits")
            .pb_1()
            .child(body)
            .context_menu(move |menu, window, cx| limits_menu(menu, &workspace, window, cx))
            .into_any_element();
        Some(body)
    }

    /// An agent's limits in the section: its mark and name, with Claude's
    /// account switch at the end of the line, then a line per window, or
    /// why there are none.
    fn provider_limits(
        &self,
        item: &usage_limits::ProviderLimits<'_>,
        workspace: &WeakEntity<Workspace>,
        reorder_on: Option<&ServerKey>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let locale = text::locale(cx);
        let t = t(cx);
        let lines: Vec<AnyElement> = match &item.state {
            LimitsState::Windows(windows) => {
                limit_rows(windows, item.driver == Some(ANTIGRAVITY), locale, cx)
            }
            LimitsState::NeedsAccess => {
                let workspace = workspace.clone();
                let instance = item.instance_id.to_owned();
                let driver = item.driver.unwrap_or(item.instance_id).to_owned();
                let name = item.name.to_owned();
                let saved = self
                    .servers
                    .active()
                    .and_then(|server| server.config.as_ref())
                    .and_then(|config| config.settings.provider_instances.get(&instance))
                    .cloned();
                let button = Button::new(ElementId::Name(
                    format!("allow-usage-access-{instance}").into(),
                ))
                .xsmall()
                .primary()
                .label(t.allow_usage_access)
                .on_click(move |_, window, cx| {
                    let _ = workspace.update(cx, |this, cx| this.close_thread_popover(cx));
                    allow_access_dialog(
                        workspace.clone(),
                        AccessAsk {
                            server: None,
                            instance: instance.clone(),
                            driver: driver.clone(),
                            name: name.clone(),
                            saved: saved.clone(),
                        },
                        window,
                        cx,
                    );
                });
                vec![
                    note(t.usage_needs_access.into(), cx),
                    h_flex().px(px(10.)).pb_1().child(button).into_any_element(),
                ]
            }
            LimitsState::Unavailable(message) => vec![note(
                message
                    .map(str::to_owned)
                    .unwrap_or_else(|| t.usage_unavailable.into()),
                cx,
            )],
            LimitsState::Empty => vec![note(t.usage_not_checked.into(), cx)],
        };
        // Claude's limits are the account's, so its line offers another one.
        let switch = (item.driver == Some(accounts::CLAUDE))
            .then(|| tern_providers_view::switch::switch_control("thread-limits", false, cx))
            .flatten();
        let heading = super::thread_panel::row_with(
            div()
                .size_4()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(provider_icon(item.driver, 14., cx))
                .into_any_element(),
            SharedString::from(item.name.to_owned()),
            cx,
        )
        .children(switch);
        let card = v_flex().id(SharedString::from(format!(
            "usage-provider-{}",
            item.instance_id
        )));
        let Some(server) = reorder_on else {
            return card.child(heading).children(lines).into_any_element();
        };
        let dragged = DraggedProvider {
            server: server.clone(),
            instance: item.instance_id.to_owned(),
            name: item.name.to_owned().into(),
            driver: item.driver.map(str::to_owned),
        };
        let handle = h_flex()
            .id("reorder-usage-provider")
            .size_6()
            .flex_none()
            .justify_center()
            .items_center()
            .rounded(px(look::RADIUS_LG))
            .text_color(cx.theme().muted_foreground)
            .hover(|this| this.bg(cx.theme().accent).text_color(cx.theme().foreground))
            .child(Icon::new(Lucide::GripHorizontal).size_3p5())
            .cursor_grab()
            .tooltip(|window, cx| {
                Tooltip::new(tern_providers_view::text::t(cx).accounts.drag_to_reorder)
                    .build(window, cx)
            })
            .on_drag(dragged.clone(), |dragged, _, _, cx| {
                cx.new(|_| dragged.clone())
            });

        let target = dragged.instance;
        let origin = dragged.server;
        let can_drop_on = target.clone();
        card.rounded(px(look::RADIUS_LG))
            .child(heading.child(handle))
            .children(lines)
            .can_drop(move |value, _, _| {
                value
                    .downcast_ref::<DraggedProvider>()
                    .is_some_and(|dragged| {
                        dragged.server == origin && dragged.instance != can_drop_on
                    })
            })
            .drag_over::<DraggedProvider>(|style, _, _, cx| style.bg(cx.theme().info.opacity(0.12)))
            .on_drop(cx.listener(move |this, dragged: &DraggedProvider, _, cx| {
                if this.servers.active_key() == Some(&dragged.server)
                    && let Some(config) = this
                        .servers
                        .active()
                        .and_then(|server| server.config.as_ref())
                {
                    if let Err(error) = prefs::move_usage_provider(
                        &config.providers,
                        &dragged.instance,
                        &target,
                        cx,
                    ) {
                        let message = l10n::t(cx).limits_order_save_failed;
                        this.error = Some(format!("{message} {error}").into());
                    }
                    cx.notify();
                }
            }))
            .into_any_element()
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

/// Antigravity's model groups share separate quotas and reuse the same period names.
fn limit_rows(
    windows: &[&UsageWindow],
    show_groups: bool,
    locale: tern_l10n::Locale,
    cx: &App,
) -> Vec<AnyElement> {
    let mut groups: Vec<(Option<String>, Vec<AnyElement>)> = Vec::new();
    for window in windows {
        let scope = show_groups.then(|| usage_limits::scope(window)).flatten();
        let label = if scope.is_some() {
            usage_limits::period_label(window, locale)
        } else {
            usage_limits::label(window, locale)
        };
        let row = h_flex()
            .min_h(px(26.))
            .px(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(window_row(window, label, locale, cx)),
            )
            .into_any_element();
        if let Some((_, rows)) = groups.iter_mut().find(|(name, _)| name == &scope) {
            rows.push(row);
        } else {
            groups.push((scope, vec![row]));
        }
    }
    groups
        .into_iter()
        .flat_map(|(scope, rows)| scope.map(|text| note(text, cx)).into_iter().chain(rows))
        .collect()
}

/// A muted line in the limits section.
fn note(text: String, cx: &App) -> AnyElement {
    div()
        .px(px(10.))
        .py_1()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .into_any_element()
}

/// The limits section's menu, from a right click on it: reading the limits
/// again, each agent's usage page and banked resets, then which agents
/// show.
fn limits_menu(
    menu: PopupMenu,
    workspace: &WeakEntity<Workspace>,
    _: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(this) = workspace.upgrade() else {
        return menu;
    };
    let Some(server) = this.read(cx).servers.active() else {
        return menu;
    };
    let Some(config) = server.config.as_ref() else {
        return menu;
    };
    let t = t(cx);
    let locale = text::locale(cx);
    let choices = prefs::get(cx).usage_providers;
    let items = choices.ordered_providers(&config.providers);

    let refresh = workspace.clone();
    let mut menu = menu.item(
        PopupMenuItem::new(t.refresh_usage)
            .disabled(
                server.status != ConnectionStatus::Connected || server.limits_refresh.is_shown(),
            )
            .on_click(move |_, _, cx| {
                let _ = refresh.update(cx, |this, cx| this.refresh_limits(cx));
            }),
    );

    // Each shown agent's usage page and banked resets.
    let mut actions: Vec<PopupMenuItem> = Vec::new();
    for item in items.iter().filter(|item| choices.is_visible(item)) {
        let Some(limits) = item.limits else {
            continue;
        };
        if let Some(external) = &limits.external_usage {
            let url = external.url.clone();
            actions.push(
                PopupMenuItem::new((t.usage_page_of)(item.name))
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
        for (label, credit_id, body) in reset_choices(item.name, limits, t, locale) {
            let workspace = workspace.clone();
            let instance = item.instance_id.to_owned();
            actions.push(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                let _ = workspace.update(cx, |this, cx| this.close_thread_popover(cx));
                use_reset_dialog(
                    workspace.clone(),
                    instance.clone(),
                    credit_id.clone(),
                    body.clone(),
                    false,
                    window,
                    cx,
                );
            }));
        }
    }
    if !actions.is_empty() {
        menu = actions
            .into_iter()
            .fold(menu.separator(), |menu, action| menu.item(action));
    }

    let entries: Vec<(String, Option<String>, String, bool)> = items
        .iter()
        .map(|item| {
            (
                item.instance_id.to_owned(),
                item.driver.map(str::to_owned),
                item.name.to_owned(),
                choices.is_visible(item),
            )
        })
        .collect();
    entries.into_iter().fold(
        menu.separator(),
        |menu, (instance, driver, name, visible)| {
            let label = (t.usage_menu_item)(&name);
            menu.item(
                PopupMenuItem::element(move |_, cx| {
                    h_flex()
                        .gap_2()
                        .child(provider_icon(driver.as_deref(), 14., cx))
                        .child(label.clone())
                })
                .checked(visible)
                .on_click(move |_, _, cx| prefs::set_usage_provider(&instance, !visible, cx)),
            )
        },
    )
}

/// The resets an agent has banked that can be redeemed now, as the menu's
/// label, the credit to redeem (none for the next one banked) and what the
/// dialog that asks first says.
fn reset_choices(
    name: &str,
    limits: &UsageLimits,
    t: &crate::l10n::Strings,
    locale: tern_l10n::Locale,
) -> Vec<(String, Option<String>, String)> {
    let Some(credits) = limits.reset_credits.as_ref() else {
        return Vec::new();
    };
    let expires = |at: Option<&String>| at.and_then(|at| usage_limits::until_now(at, locale));
    match &credits.options {
        Some(options) if !options.is_empty() => options
            .iter()
            .filter(|option| option.available_count > 0)
            .map(|option| {
                (
                    (t.use_reset_of)(
                        name,
                        Some(&option.label),
                        option.available_count,
                        expires(option.expires_at.as_ref()).as_deref(),
                    ),
                    Some(option.credit_id.clone()),
                    (t.use_reset_option_body)(&option.label, &option.description),
                )
            })
            .collect(),
        _ if credits.available_count > 0 => vec![(
            (t.use_reset_of)(
                name,
                None,
                credits.available_count,
                expires(credits.next_expires_at.as_ref()).as_deref(),
            ),
            None,
            t.use_reset_body.to_owned(),
        )],
        _ => Vec::new(),
    }
}

/// Asks before redeeming a reset credit, which cannot be undone. One
/// redeemed from the Usage page shows there while it is out and once it is
/// answered.
pub(super) fn use_reset_dialog(
    workspace: WeakEntity<Workspace>,
    instance: String,
    credit_id: Option<String>,
    body: String,
    from_page: bool,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let t = t(cx);
        let (workspace, instance, credit_id) =
            (workspace.clone(), instance.clone(), credit_id.clone());
        tern_ui::surfaces::alert(alert, cx)
            .title(t.use_reset_title)
            .description(body.clone())
            .ok_text(t.use_reset)
            .cancel_text(t.cancel)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                let _ = workspace.update(cx, |this, cx| {
                    if let Some(backend) = this.backend() {
                        backend.consume_reset_credit(instance.clone(), credit_id.clone());
                        if from_page {
                            this.usage_reset = Some(ResetStatus {
                                instance: instance.clone(),
                                outcome: None,
                            });
                            cx.notify();
                        }
                    }
                });
                true
            })
    });
}

/// What [`allow_access_dialog`] asks about: the server (the active one
/// when none), the provider instance and its driver, the provider's name
/// and the instance's saved settings.
#[derive(Clone)]
pub(super) struct AccessAsk {
    pub server: Option<ServerKey>,
    pub instance: String,
    pub driver: String,
    pub name: String,
    pub saved: Option<serde_json::Value>,
}

/// Asks before letting the server read a provider's sign-in.
pub(super) fn allow_access_dialog(
    workspace: WeakEntity<Workspace>,
    ask: AccessAsk,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let t = t(cx);
        let workspace = workspace.clone();
        let AccessAsk {
            server,
            instance,
            driver,
            name,
            saved,
        } = ask.clone();
        tern_ui::surfaces::alert(alert, cx)
            .title(t.allow_usage_access_title)
            .description((t.allow_usage_access_body)(&name))
            .ok_text(t.allow)
            .cancel_text(t.cancel)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                let _ = workspace.update(cx, |this, _| {
                    // The server that asked, else the active one.
                    let backend = match &server {
                        Some(key) => this.servers.get(key).map(|server| &server.backend),
                        None => this.backend(),
                    };
                    if let Some(backend) = backend {
                        backend.allow_usage_access(&instance, &driver, saved.as_ref());
                    }
                });
                true
            })
    });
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
/// plans, for the Usage page's pools, and Antigravity reads none. With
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
    let mut cursor = base("debug-cursor", "Cursor", "cursor");
    cursor["usageLimits"] = serde_json::json!({
        "checkedAt": checked, "windows": [], "needsUsageAccess": true,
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
            "checkedAt": checked, "windows": [],
            "unavailable": { "reason": "unsupported" },
        });
        more = vec![side, team];
    }
    providers.retain(|provider| !provider.instance_id.starts_with("debug-"));
    for made_up in [claude, codex, antigravity, cursor, grok]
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
