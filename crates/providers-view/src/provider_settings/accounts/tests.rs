use std::cell::RefCell;

use gpui_kit::base::test_support;
use gpui_kit::{AppContext as _, Global, TestAppContext, VisualTestContext, px, size};
use jiff::Timestamp;
use tern_l10n::Locale;
use tern_protocol::server::{AuthStatus, ProviderStatus};
use tern_providers::claude_accounts::{AccountError, ShownName};
use tern_providers::claude_shown::{AccountAsk, ShownAccounts};
use tern_providers::provider_settings::Service;
use tern_providers::testing::{self, SIGNED_IN};
use tern_ui::Sends;
use tern_ui::text::ChosenLocale;

use super::{ClaudeAccountsView, Use};
use crate::content::Content;
use crate::host::{AccountServer, Asks, ProvidersState};
use crate::minutes_setting;
use crate::prefs::Prefs;
use crate::provider_settings::ProvidersView;

/// The accounts, of which the first is the default one and in use, and the server finds
/// it signed out if `signed_out`.
fn shown(signed_out: bool, error: Option<AccountError>) -> ShownAccounts {
    ShownAccounts {
        accounts: testing::claude_accounts(Timestamp::now()),
        signed_in: Some(SIGNED_IN.into()),
        signed_out: signed_out.then(|| SIGNED_IN.into()),
        local: true,
        error,
        ..ShownAccounts::default()
    }
}

/// Whether the row of the account at `index` has the button `id`.
fn has_button(id: &'static str, index: usize, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| test_support::find(window, &[], &(id, index).into()).is_some())
}

#[test]
fn an_account_is_in_use_only_while_the_server_finds_it_signed_in() {
    let uses = |shown: &ShownAccounts| {
        let accounts = shown.accounts.iter();
        accounts
            .map(|account| Use::of(account, shown))
            .collect::<Vec<_>>()
    };
    let [in_use, signed_out] = [Use::Active, Use::SignedOut];
    assert_eq!(uses(&shown(false, None))[..2], [in_use, Use::No]);
    assert_eq!(uses(&shown(true, None))[..2], [signed_out, Use::No]);
    // Its folder may name nobody any more.
    let nobody = ShownAccounts {
        signed_in: None,
        ..shown(true, None)
    };
    assert_eq!(uses(&nobody)[..2], [signed_out, Use::No]);
}

#[gpui_kit::test]
fn the_account_in_use_is_not_switched_to_when_it_is_signed_out(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(Prefs {
            auto_switch_claude: false,
            claude_return_to_higher: false,
            save_auto_switch_claude: |_, _| {},
            save_claude_return_to_higher: |_, _| {},
        });
    });
    let content = cx.update(|cx| cx.new(|_| Content::default()));
    let (_, cx) =
        cx.add_window_view(|window, cx| ClaudeAccountsView::new(content.clone(), window, cx));
    cx.simulate_resize(size(px(760.), px(820.)));
    let another = AccountError::SignedInToAnother {
        other: ShownName {
            text: "other@example.invalid".into(),
            email: true,
        },
    };
    let twice = |account: &str| AccountError::AlreadyKept {
        account: account.into(),
    };
    for error in [another, twice(SIGNED_IN), twice("gone")] {
        for locale in [Locale::English, Locale::Korean] {
            let shown = shown(true, Some(error.clone()));
            cx.update(|_, cx| {
                cx.set_global(ChosenLocale(Some(locale)));
                content.update(cx, |content, cx| content.show_accounts(shown, cx));
            });
            cx.run_until_parked();
            assert!(!has_button("switch-account", 0, cx));
            assert!(!has_button("sign-in-account", 0, cx));
            assert!(has_button("switch-account", 1, cx));
        }
    }
}

// It added an account instead, which ended with the one that is kept already.
#[gpui_kit::test]
fn the_cards_sign_in_is_for_where_its_claude_runs(cx: &mut TestAppContext) {
    struct Asked(RefCell<Vec<AccountAsk>>);
    impl Global for Asked {}

    cx.update(gpui_kit::init);
    let content = cx.update(|cx| {
        cx.set_global(Asked(RefCell::default()));
        let accounts = Sends::heard_by(|ask, cx| cx.global::<Asked>().0.borrow_mut().push(ask));
        let asks = Asks {
            accounts,
            ..Asks::default()
        };
        cx.new(|_| Content::new(asks))
    });
    let claude = Service::Claude.default_instance();
    let mut providers = testing::providers();
    for provider in &mut providers {
        if provider.instance_id == claude {
            provider.enabled = true;
            provider.installed = true;
            provider.status = ProviderStatus::Error;
            let signed_out = serde_json::json!({ "status": "unauthenticated" });
            provider.auth = serde_json::from_value(signed_out).unwrap();
            let auth = provider.auth.as_ref().unwrap();
            assert_eq!(auth.status, AuthStatus::Unauthenticated);
        }
    }
    let state = ProvidersState {
        connected: true,
        local: true,
        origin: "fake-local".into(),
        providers: Some(providers),
        ..ProvidersState::default()
    };
    let (view, cx) = cx.add_window_view(|window, cx| {
        ProvidersView::new(content.clone(), minutes_setting::example, window, cx)
    });
    cx.update(|_, cx| {
        content.update(cx, |content, cx| content.show_providers(Some(state), cx));
        let state = content.read(cx).providers().unwrap();
        let server = AccountServer::local_agent(state, Some(claude));
        view.update(cx, |view, cx| {
            view.run_login(&server, Service::Claude, claude, cx);
        });
        let asked = cx.global::<Asked>().0.take();
        let [AccountAsk::SignInHere { instance }] = &asked[..] else {
            panic!("it signs in where Claude runs");
        };
        assert_eq!(instance, claude);
    });
}
