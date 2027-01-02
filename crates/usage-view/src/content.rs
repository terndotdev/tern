//! What the Usage page and its dialogs show of the window, how they ask it for something,
//! and what other features draw in them.

use std::collections::BTreeSet;
use std::rc::Rc;

#[cfg(test)]
use gpui_kit::IntoElement as _;
use gpui_kit::{AnyElement, App, Entity, WeakEntity};
use tern_backend::Backend;
use tern_protocol::usage::UsageAccessRequest;
use tern_protocol::usage_limits::UsageWindow;
use tern_ui::Sends;
use tern_usage::limits::{Account, Choice, ResetStatus};
use tern_usage::servers::Link;

use crate::prices::{Editor, Target};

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

/// What the user asks of the window.
pub enum Ask {
    /// To redeem a reset credit on this agent instance, once they agree.
    UseReset(String, Choice),
    /// To ask the server on screen for the limits again.
    RefreshLimits,
    /// To let a server, by its key, read a provider's usage files, once they agree.
    AllowAccess(String, UsageAccessRequest),
    /// To go back to the view that the page covers.
    Close,
}

/// What other features draw in the page.
#[derive(Clone, Copy)]
pub struct Drawn {
    /// A provider driver's mark at a size, as the providers' views draw it.
    pub mark: fn(Option<&str>, f32, &App) -> AnyElement,
    /// A window's line as the thread panel draws it: its name (the
    /// label given), when it resets, a meter and the share used. The meter
    /// marks the window's even pace when asked to, which the account card
    /// the line opens on hover explains.
    pub window_row: fn(&UsageWindow, String, bool, &App) -> AnyElement,
    /// An account's email, masked until the cursor is over it.
    pub email: fn(&str) -> AnyElement,
}

impl Drawn {
    pub(crate) fn mark(self, driver: &str, size: f32, cx: &App) -> AnyElement {
        (self.mark)(Some(driver).filter(|driver| !driver.is_empty()), size, cx)
    }
}

/// Draws every account's limits side by side, without those of the providers hidden, by the
/// names that the usage answer gives them.
pub type Comparison = Rc<dyn Fn(&BTreeSet<String>, &App) -> AnyElement>;

/// What the page shows of the limits.
pub struct Limits {
    /// Every account's that the app knows, for the pools above the comparison.
    pub accounts: Vec<Account>,
    /// The reset credit redeemed from the page last, while it is out and once it is answered.
    pub reset: Option<ResetStatus>,
    /// Whether they are being read again.
    pub refreshing: bool,
    pub comparison: Comparison,
}

/// The app keeps one for as long as the window is there, as the dialogs can outlast the page.
/// It says what is so by now each time it draws the window.
pub struct Content {
    asks: Sends<Ask>,
    drawn: Drawn,
    /// Every server the app has, in the sidebar's order.
    servers: Vec<Server>,
    /// `None` until the page shows them.
    limits: Option<Limits>,
    price_targets: Vec<Target>,
    prices: Option<WeakEntity<Editor>>,
    #[cfg(debug_assertions)]
    fake: Option<tern_usage::testing::Fake>,
}

impl Content {
    pub fn new(asks: Sends<Ask>, drawn: Drawn) -> Self {
        Self {
            asks,
            drawn,
            servers: Vec::new(),
            limits: None,
            price_targets: Vec::new(),
            prices: None,
            #[cfg(debug_assertions)]
            fake: tern_usage::testing::Fake::from_env(),
        }
    }

    /// Reads made-up usage in place of the server's, as the example does. A debug build also
    /// does with `TERN_FAKE_USAGE` set, which says which.
    #[cfg(debug_assertions)]
    pub fn show_fake(&mut self) {
        self.fake.get_or_insert(tern_usage::testing::Fake::Data);
    }

    #[cfg(debug_assertions)]
    pub(crate) fn fake(&self) -> Option<tern_usage::testing::Fake> {
        self.fake
    }

    pub fn show_servers(&mut self, servers: Vec<Server>) {
        self.servers = servers;
    }

    pub fn show_limits(&mut self, limits: Limits) {
        self.limits = Some(limits);
    }

    /// Each connected server that advertised prices and mappings on this socket.
    pub fn show_price_targets(&mut self, targets: Vec<Target>) {
        self.price_targets = targets;
    }

    /// Whether the dialog with the prices is open, which then needs to know where they can go.
    pub fn shows_prices(&self) -> bool {
        self.prices
            .as_ref()
            .is_some_and(|editor| editor.upgrade().is_some())
    }

    pub(crate) fn prices_opened(&mut self, editor: &Entity<Editor>) {
        self.prices = Some(editor.downgrade());
    }

    pub(crate) fn asks(&self) -> &Sends<Ask> {
        &self.asks
    }

    pub(crate) fn drawn(&self) -> Drawn {
        self.drawn
    }

    pub(crate) fn servers(&self) -> &[Server] {
        &self.servers
    }

    pub(crate) fn limits(&self) -> Option<&Limits> {
        self.limits.as_ref()
    }

    pub(crate) fn price_targets(&self) -> &[Target] {
        &self.price_targets
    }
}

#[cfg(test)]
impl Content {
    /// With no window, which hears nothing, and no other features.
    pub(crate) fn alone() -> Self {
        let drawn = Drawn {
            mark: |_, _, _| gpui_kit::Empty.into_any_element(),
            window_row: |_, label, _, _| label.into_any_element(),
            email: |email| email.to_owned().into_any_element(),
        };
        Self::new(Sends::unheard(), drawn)
    }
}

/// Asks the window for this.
pub(crate) fn ask(content: &Entity<Content>, ask: Ask, cx: &mut App) {
    let asks = content.read(cx).asks().clone();
    asks.send(ask, cx);
}
