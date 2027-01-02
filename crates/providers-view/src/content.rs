//! What the providers views show of the window: the providers of the server on screen and
//! their setup, the Claude accounts, adding one of them and installing Claude Code.

use gpui_kit::{App, Context, Entity, EventEmitter, Subscription};
use tern_protocol::server::ServerProvider;
use tern_providers::claude_shown::ShownAccounts;

use crate::host::{AddShown, Asks, InstallShown, ProvidersState};

/// The app keeps one for as long as the window is there. So the dialogs, which can outlast the
/// settings they were opened from, read here what is so by now.
#[derive(Default)]
pub struct Content {
    asks: Asks,
    providers: Option<ProvidersState>,
    accounts: ShownAccounts,
    adding: Option<AddShown>,
    installing: Option<InstallShown>,
}

/// Which part is another now. Some go on with what they do by it, and not by the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Changed {
    Providers,
    Accounts,
    /// Adding an account.
    Adding,
    /// Installing Claude Code.
    Installing,
}

impl EventEmitter<Changed> for Content {}

/// The agents of the server on screen, once it listed them.
pub fn listed<'a>(content: &Entity<Content>, cx: &'a App) -> Option<&'a [ServerProvider]> {
    content.read(cx).providers()?.providers.as_deref()
}

/// Has a view do `then` whenever the providers are others, and no other part.
pub fn on_providers<V: 'static>(
    content: &Entity<Content>,
    cx: &mut Context<V>,
    then: fn(&mut V, &mut Context<V>),
) -> Subscription {
    cx.subscribe(content, move |this, _, changed, cx| {
        if *changed == Changed::Providers {
            then(this, cx);
        }
    })
}

impl Content {
    /// Nothing yet, whose views ask by `asks`.
    pub fn new(asks: Asks) -> Self {
        Self {
            asks,
            ..Self::default()
        }
    }

    pub fn asks(&self) -> &Asks {
        &self.asks
    }

    /// Shows the providers of the server on screen, or that there is none. What was opened
    /// about one of them goes on only while that is the same one, over the same connection.
    pub fn show_providers(&mut self, providers: Option<ProvidersState>, cx: &mut Context<Self>) {
        let before = self.providers.take();
        let content = cx.weak_entity();
        self.providers = providers.map(|state| state.follow(before.as_ref(), content));
        self.changed(Changed::Providers, cx);
    }

    pub fn show_accounts(&mut self, accounts: ShownAccounts, cx: &mut Context<Self>) {
        self.accounts = accounts;
        self.changed(Changed::Accounts, cx);
    }

    /// `None` while no account is added.
    pub fn show_adding(&mut self, adding: Option<AddShown>, cx: &mut Context<Self>) {
        self.adding = adding;
        self.changed(Changed::Adding, cx);
    }

    /// `None` while Claude Code is not being installed.
    pub fn show_installing(&mut self, installing: Option<InstallShown>, cx: &mut Context<Self>) {
        self.installing = installing;
        self.changed(Changed::Installing, cx);
    }

    fn changed(&self, changed: Changed, cx: &mut Context<Self>) {
        cx.emit(changed);
        cx.notify();
    }

    /// The providers of the server on screen, `None` without a server.
    pub fn providers(&self) -> Option<&ProvidersState> {
        self.providers.as_ref()
    }

    pub fn accounts(&self) -> &ShownAccounts {
        &self.accounts
    }

    pub fn adding(&self) -> Option<&AddShown> {
        self.adding.as_ref()
    }

    pub fn installing(&self) -> Option<&InstallShown> {
        self.installing.as_ref()
    }
}
