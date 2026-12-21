//! What the page reads from the app and asks of it: the servers, a
//! provider's mark, the agents' usage limits and reset credits, allowing a
//! provider's usage and closing the page. The app puts its functions in [`Host`].

use std::collections::BTreeSet;

use gpui_kit::{AnyElement, App, Global, Window, div, prelude::*};
use tern_backend::Backend;
use tern_protocol::usage::UsageAccessRequest;
use tern_protocol::usage_limits::UsageWindow;
use tern_usage::limits::{Account, Choice, ResetStatus};
use tern_usage::servers::Link;

/// A server the page can read usage from.
#[derive(Clone)]
pub struct Server {
    /// The app's key for it, as the page remembers which are picked.
    pub key: String,
    /// What the app calls it.
    pub label: String,
    pub link: Link,
    /// Its backend while connected.
    pub backend: Option<Backend>,
}

/// How the page reaches the app.
#[derive(Clone, Copy)]
pub struct Host {
    /// Every server the app has, in the sidebar's order.
    pub servers: fn(&App) -> Vec<Server>,
    /// A provider driver's mark at a size, as the providers' views draw it.
    pub mark: fn(Option<&str>, f32, &App) -> AnyElement,
    /// The agents' usage limits, as Settings used to show them, leaving out
    /// the providers hidden (by the names the usage answer gives them).
    pub limits: fn(&BTreeSet<String>, &App) -> AnyElement,
    /// Every account's limits the app knows, for the pools above the
    /// comparison.
    pub limit_accounts: fn(&App) -> Vec<Account>,
    /// Asks before redeeming a reset credit on an agent instance, then
    /// redeems it: the instance and the credit.
    pub use_reset: fn(String, Choice, &mut Window, &mut App),
    /// The reset credit redeemed from the page last, while it is out and
    /// once it is answered.
    pub reset_status: fn(&App) -> Option<ResetStatus>,
    /// A window's line as the thread panel draws it: its name (the
    /// label given), when it resets, a meter and the share used. The meter
    /// marks the window's even pace when asked to, which the account card
    /// the line opens on hover explains.
    pub window_row: fn(&UsageWindow, String, bool, &App) -> AnyElement,
    /// An account's email, masked until the cursor is over it.
    pub email: fn(&str) -> AnyElement,
    /// Asks the active server for the limits again.
    pub refresh_limits: fn(&mut App),
    /// Whether a refresh of the limits is out.
    pub limits_refreshing: fn(&App) -> bool,
    /// Asks the user to let a server, by its key, read a provider's usage
    /// files.
    pub allow_access: fn(String, UsageAccessRequest, &mut Window, &mut App),
    /// Closes the page, back to the view it covered.
    pub close: fn(&mut Window, &mut App),
    /// Reads made-up usage in place of the server's, as the example does. A
    /// debug build also does with `TERN_FAKE_USAGE` set.
    pub fake: bool,
}

impl Global for Host {}

fn host(cx: &App) -> Option<Host> {
    cx.try_global::<Host>().copied()
}

pub(crate) fn servers(cx: &App) -> Vec<Server> {
    host(cx).map_or_else(Vec::new, |host| (host.servers)(cx))
}

pub(crate) fn mark(driver: &str, size: f32, cx: &App) -> AnyElement {
    match host(cx) {
        Some(host) => (host.mark)(Some(driver).filter(|d| !d.is_empty()), size, cx),
        None => div().into_any_element(),
    }
}

pub(crate) fn limits(hidden: &BTreeSet<String>, cx: &App) -> AnyElement {
    match host(cx) {
        Some(host) => (host.limits)(hidden, cx),
        None => div().into_any_element(),
    }
}

pub(crate) fn limit_accounts(cx: &App) -> Vec<Account> {
    host(cx).map_or_else(Vec::new, |host| (host.limit_accounts)(cx))
}

pub(crate) fn use_reset(instance: String, choice: Choice, window: &mut Window, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.use_reset)(instance, choice, window, cx);
    }
}

pub(crate) fn reset_status(cx: &App) -> Option<ResetStatus> {
    (host(cx)?.reset_status)(cx)
}

pub(crate) fn window_row(window: &UsageWindow, label: String, pace: bool, cx: &App) -> AnyElement {
    match host(cx) {
        Some(host) => (host.window_row)(window, label, pace, cx),
        None => div().child(label).into_any_element(),
    }
}

pub(crate) fn email(email: &str, cx: &App) -> AnyElement {
    match host(cx) {
        Some(host) => (host.email)(email),
        None => div().child(email.to_owned()).into_any_element(),
    }
}

pub(crate) fn refresh_limits(cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.refresh_limits)(cx);
    }
}

pub(crate) fn limits_refreshing(cx: &App) -> bool {
    host(cx).is_some_and(|host| (host.limits_refreshing)(cx))
}

pub(crate) fn allow_access(
    server: String,
    request: UsageAccessRequest,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(host) = host(cx) {
        (host.allow_access)(server, request, window, cx);
    }
}

pub(crate) fn close(window: &mut Window, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.close)(window, cx);
    }
}

/// The made-up answers a debug build reads in place of the server's, if it
/// does: the kind `TERN_FAKE_USAGE` names, or data when the host asks.
#[cfg(debug_assertions)]
pub(crate) fn fake(cx: &App) -> Option<tern_usage::testing::Fake> {
    use tern_usage::testing::Fake;
    Fake::from_env().or_else(|| host(cx).filter(|host| host.fake).map(|_| Fake::Data))
}
