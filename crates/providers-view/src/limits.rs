//! The thread panel's usage limits section, which shows every agent that
//! reports them in the user's order. Right-clicking the section reads them
//! again, opens a usage page, redeems a reset and chooses which agents
//! show. Dragging an agent's grip reorders them. The section reads what it
//! shows from a [`Section`] and asks the app for the rest through
//! [`Host`]; when to read the limits again stays the app's.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::{Notification, NotificationDelivery};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::{
    ConsumeResetCreditResult, ResetOutcome, UsageLimits, UsageWindow,
};
use tern_providers::usage_access::Notice;
use tern_providers::usage_limits::{self, LimitsState, ProviderChoices, ProviderLimits};
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide};

use crate::content::Content;
use crate::text::{LimitsStrings, t};
use crate::usage::{PaceMark, provider_icon, window_row};

/// The driver of Claude Code providers, whose limits are the account's.
const CLAUDE: &str = "claudeAgent";
/// The driver of Google (Antigravity) providers, whose model groups share
/// separate quotas.
const ANTIGRAVITY: &str = "antigravity";

/// What the section shows: the active server's providers with their
/// limits, and the user's choices of which show and in what order.
pub struct Section<'a> {
    /// The active server's key. A dragged agent drops only on the server it
    /// came from.
    pub server: &'a str,
    pub providers: &'a [ServerProvider],
    pub choices: ProviderChoices,
    /// Where the Claude accounts are that the user can switch to.
    pub accounts: &'a Entity<Content>,
    /// Whether the server is connected, so a refresh can reach it.
    pub connected: bool,
    /// Whether a refresh the user asked for is under way.
    pub refreshing: bool,
}

/// What the section asks of the app.
pub trait Host: 'static {
    /// The section as it is now, for the menu a right click opens. `None`
    /// with no active server or before it sends its providers.
    fn section<'a>(&self, cx: &'a App) -> Option<Section<'a>>;
    /// Reads every provider's limits again.
    fn refresh(&self, cx: &mut App);
    /// Closes the thread panel while it is a popover, as an action in it
    /// opens a dialog.
    fn close_popover(&self, cx: &mut App);
    /// Asks before allowing the displayed server to read this agent's usage.
    fn allow_access(
        &self,
        instance: &str,
        driver: &str,
        name: &str,
        window: &mut Window,
        cx: &mut App,
    );
    /// Redeems a reset credit, the next one banked when `credit_id` is
    /// `None`, once the user agreed.
    fn use_reset(&self, instance: &str, credit_id: Option<&str>, cx: &mut App);
    /// Shows or hides an agent in the section.
    fn show_provider(&self, instance: &str, visible: bool, cx: &mut App);
    /// Moves the agent `from` to where `to` is on `server`, if it is still
    /// the active one.
    fn move_provider(&self, server: &str, from: &str, to: &str, cx: &mut App);
}

/// The provider card being dragged, and the label shown beside the pointer.
#[derive(Clone)]
struct DraggedProvider {
    server: String,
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

/// The limits section: every agent that reports limits and that the user
/// did not hide, each with its mark and name and a line per window. The
/// heading carries no usage, as the rows show every window. `None` when no
/// agent reports limits.
pub fn section(state: &Section<'_>, host: &Rc<dyn Host>, cx: &App) -> Option<AnyElement> {
    let items = state.choices.ordered_providers(state.providers);
    if items.is_empty() {
        return None;
    }
    let shown: Vec<_> = items
        .iter()
        .filter(|item| state.choices.is_visible(item))
        .collect();
    let body = if shown.is_empty() {
        note(t(cx).limits.all_hidden.into(), cx)
    } else {
        let reorder_on = (shown.len() > 1).then_some(state.server);
        v_flex()
            .gap_1()
            .children(
                shown
                    .iter()
                    .map(|item| provider_limits(item, state.accounts, host, reorder_on, cx)),
            )
            .into_any_element()
    };
    let host = host.clone();
    let body = div()
        .id("thread-limits")
        .pb_1()
        .child(body)
        .context_menu(move |menu, _, cx| limits_menu(menu, &host, cx))
        .into_any_element();
    Some(body)
}

/// An agent's limits in the section: its mark and name, with Claude's
/// account switch at the end of the line, then a line per window, or why
/// there are none.
fn provider_limits(
    item: &ProviderLimits<'_>,
    accounts: &Entity<Content>,
    host: &Rc<dyn Host>,
    reorder_on: Option<&str>,
    cx: &App,
) -> AnyElement {
    let locale = tern_ui::text::locale(cx);
    let strings = &t(cx).limits;
    let lines: Vec<AnyElement> = match &item.state {
        LimitsState::Windows(windows) => {
            limit_rows(windows, item.driver == Some(ANTIGRAVITY), locale, cx)
        }
        LimitsState::NeedsAccess => {
            let host = host.clone();
            let instance = item.instance_id.to_owned();
            let driver = item.driver.unwrap_or(item.instance_id).to_owned();
            let name = item.name.to_owned();
            let button = Button::new(ElementId::Name(
                format!("allow-usage-access-{instance}").into(),
            ))
            .xsmall()
            .primary()
            .label(strings.allow_access)
            .on_click(move |_, window, cx| {
                host.close_popover(cx);
                host.allow_access(&instance, &driver, &name, window, cx);
            });
            vec![
                note(strings.needs_access.into(), cx),
                h_flex().px(px(10.)).pb_1().child(button).into_any_element(),
            ]
        }
        LimitsState::Unavailable(message) => vec![note(
            message
                .map(str::to_owned)
                .unwrap_or_else(|| strings.unavailable.into()),
            cx,
        )],
        LimitsState::Empty => vec![note(strings.not_checked.into(), cx)],
    };
    // Claude's limits are the account's, so its line offers another one.
    let switch = (item.driver == Some(CLAUDE))
        .then(|| crate::switch::switch_control("thread-limits", false, accounts, cx))
        .flatten();
    let heading = look::thread_panel_row(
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
        server: server.to_owned(),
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
        .live_tooltip(t(cx).accounts.drag_to_reorder)
        .on_drag(dragged.clone(), |dragged, _, _, cx| {
            cx.new(|_| dragged.clone())
        });

    let target = dragged.instance;
    let origin = dragged.server;
    let can_drop_on = target.clone();
    let host = host.clone();
    card.rounded(px(look::RADIUS_LG))
        .child(heading.child(handle))
        .children(lines)
        .can_drop(move |value, _, _| {
            value
                .downcast_ref::<DraggedProvider>()
                .is_some_and(|dragged| dragged.server == origin && dragged.instance != can_drop_on)
        })
        .drag_over::<DraggedProvider>(|style, _, _, cx| style.bg(cx.theme().info.opacity(0.12)))
        .on_drop(move |dragged: &DraggedProvider, _, cx| {
            host.move_provider(&dragged.server, &dragged.instance, &target, cx);
        })
        .into_any_element()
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
            .child(div().flex_1().min_w_0().child(window_row(
                window,
                label,
                PaceMark::Explained,
                locale,
                cx,
            )))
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
fn limits_menu(menu: PopupMenu, host: &Rc<dyn Host>, cx: &mut Context<PopupMenu>) -> PopupMenu {
    let Some(state) = host.section(cx) else {
        return menu;
    };
    let t = &t(cx).limits;
    let locale = tern_ui::text::locale(cx);
    let items = state.choices.ordered_providers(state.providers);

    let refresh = host.clone();
    let mut menu = menu.item(
        PopupMenuItem::new(t.refresh)
            .disabled(!state.connected || state.refreshing)
            .on_click(move |_, _, cx| refresh.refresh(cx)),
    );

    // Each shown agent's usage page and banked resets.
    let mut actions: Vec<PopupMenuItem> = Vec::new();
    for item in items.iter().filter(|item| state.choices.is_visible(item)) {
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
            let host = host.clone();
            let instance = item.instance_id.to_owned();
            actions.push(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                host.close_popover(cx);
                let (host, instance, credit_id) =
                    (host.clone(), instance.clone(), credit_id.clone());
                use_reset_dialog(
                    body.clone(),
                    move |cx| host.use_reset(&instance, credit_id.as_deref(), cx),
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
                state.choices.is_visible(item),
            )
        })
        .collect();
    entries.into_iter().fold(
        menu.separator(),
        |menu, (instance, driver, name, visible)| {
            let label = (t.menu_item)(&name);
            let host = host.clone();
            menu.item(
                PopupMenuItem::element(move |_, cx| {
                    h_flex()
                        .gap_2()
                        .child(provider_icon(driver.as_deref(), 14., cx))
                        .child(label.clone())
                })
                .checked(visible)
                .on_click(move |_, _, cx| host.show_provider(&instance, !visible, cx)),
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
    t: &LimitsStrings,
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

/// Asks before redeeming a reset credit, which cannot be undone, and calls
/// `on_ok` once the user agreed. The Usage page asks with it too.
pub fn use_reset_dialog(
    body: String,
    on_ok: impl Fn(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let on_ok: Rc<dyn Fn(&mut App)> = Rc::new(on_ok);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let text = t(cx);
        let on_ok = on_ok.clone();
        tern_ui::surfaces::alert(alert, cx)
            .title(text.limits.use_reset_title)
            .description(body.clone())
            .ok_text(text.limits.use_reset)
            .cancel_text(text.cancel)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                on_ok(cx);
                true
            })
    });
}

/// What redeeming a reset credit did, with the server's warning if it gave
/// one.
pub fn reset_notice(result: &ConsumeResetCreditResult, cx: &App) -> String {
    let text = t(cx).limits;
    let outcome = match result.outcome {
        ResetOutcome::Reset => text.reset_done,
        ResetOutcome::NothingToReset => text.reset_nothing,
        ResetOutcome::NoCredit => text.reset_no_credit,
        ResetOutcome::AlreadyRedeemed => text.reset_already_used,
        ResetOutcome::Other => text.reset_answered,
    };
    match &result.warning {
        Some(warning) => format!("{outcome} {warning}"),
        None => outcome.to_owned(),
    }
}

/// Asks before letting a server read the sign-in of the provider `name`,
/// and calls `on_ok` once the user allowed it. The Usage page asks with it
/// too.
pub fn allow_access_dialog(
    name: &str,
    on_ok: impl Fn(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let on_ok: Rc<dyn Fn(&mut App)> = Rc::new(on_ok);
    let name = name.to_owned();
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let text = t(cx);
        let on_ok = on_ok.clone();
        tern_ui::surfaces::alert(alert, cx)
            .title(text.limits.allow_access_title)
            .description((text.limits.allow_access_body)(&name))
            .ok_text(text.limits.allow)
            .cancel_text(text.cancel)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                on_ok(cx);
                true
            })
    });
}

/// Tells the user that the access they allowed may not be saved, and what to
/// do.
pub fn show_access_notice(notice: Notice, window: &mut Window, cx: &mut App) {
    let text = t(cx).limits;
    let note = match notice {
        Notice::Changed => Notification::warning(text.access_changed),
        Notice::OldServer => Notification::error(text.access_old_server),
        Notice::Unconfirmed => Notification::error(text.access_unconfirmed),
    };
    window.push_notification(note.delivery(NotificationDelivery::InApp), cx);
}
