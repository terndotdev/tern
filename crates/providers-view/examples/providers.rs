//! The AI services settings on a fake server's providers and two fake Claude
//! accounts, without a server: `cargo run -p tern-providers-view --example
//! providers`. Dragging an account reorders the list, and refresh on Claude
//! Code's card checks the accounts not in use against fakes; signing in,
//! switching accounts or changing a setting does nothing.

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use jiff::{Timestamp, ToSpan as _};
use tern_protocol::usage_limits::{UsageLimits, UsageWindow, WindowKind};
use tern_providers::claude_accounts::Accounts;
use tern_providers::claude_switch::{self as switching, Mode};
use tern_providers::claude_usage::CheckFailure;
use tern_providers::testing;
use tern_providers_view::host::{AccountsShown, Host, ProvidersShown, ProvidersState};
use tern_providers_view::prefs::Prefs;
use tern_providers_view::provider_settings::ProvidersView;
use tern_ui::text;

/// The window's content: the section, as the settings page shows it, in a
/// page that scrolls.
struct Example {
    section: Entity<ProvidersView>,
    scroll: ScrollHandle,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("page")
            .size_full()
            .p_6()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.section.clone())
    }
}

/// Checks the accounts not in use as the app does, against nothing: after
/// two seconds the named account reads fresh limits, the one at its limit
/// does too once its expired sign-in is renewed, and the last one finds its
/// sign-in dead (`invalid_grant`), so it needs signing in again.
fn check_accounts(cx: &mut App) {
    let started = cx.update_global::<AccountsShown, _>(|shown, _| {
        let accounts = Accounts {
            accounts: shown.accounts.clone(),
            ..Accounts::default()
        };
        shown
            .checks
            .start(&accounts, shown.signed_in.as_deref())
            .is_some()
    });
    if !started {
        return;
    }
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(2))
            .await;
        cx.update(|cx| {
            cx.update_global::<AccountsShown, _>(|shown, _| {
                let now = Timestamp::now();
                let mut accounts = Accounts {
                    accounts: shown.accounts.clone(),
                    ..Accounts::default()
                };
                let reading = |session: f64, weekly: f64| UsageLimits {
                    checked_at: now.to_string(),
                    windows: vec![
                        window("five_hour", WindowKind::Session, "Session", session, 2),
                        window("seven_day", WindowKind::Weekly, "Weekly", weekly, 60),
                    ],
                    ..UsageLimits::default()
                };
                accounts.record("account-2", &reading(12., 93.));
                accounts.record("account-3", &reading(0., 41.));
                for (id, failure) in [
                    ("account-2", None),
                    ("account-3", None),
                    ("account-4", Some(CheckFailure::SignedOut)),
                ] {
                    shown.checks.finished(id, accounts.get(id), failure);
                }
                shown.accounts = accounts.accounts;
            });
            cx.refresh_windows();
        });
    })
    .detach();
}

fn window(id: &str, kind: WindowKind, label: &str, used: f64, hours: i64) -> UsageWindow {
    UsageWindow {
        id: id.to_owned(),
        kind,
        label: label.to_owned(),
        model_ids: None,
        used_percent: used,
        resets_at: Some((Timestamp::now() + hours.hours()).to_string()),
        window_duration_mins: None,
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            cx.set_global(Prefs {
                auto_switch_claude: true,
                claude_switch_mode: Mode::default(),
                claude_return_to_higher: false,
                save_auto_switch_claude: |_, _| {},
                save_claude_switch_mode: |_, _| {},
                save_claude_return_to_higher: |_, _| {},
            });
            cx.set_global(ProvidersShown(Some(ProvidersState {
                connected: true,
                local: true,
                providers: Some(testing::providers()),
                ..ProvidersState::default()
            })));
            // The accounts not in use were read three hours ago.
            let mut accounts = testing::claude_accounts(Timestamp::now());
            let earlier = (Timestamp::now() - 3.hours()).to_string();
            for account in &mut accounts {
                if account.id != testing::SIGNED_IN
                    && let Some(limits) = &mut account.limits
                {
                    limits.checked_at.clone_from(&earlier);
                }
            }
            cx.set_global(AccountsShown {
                accounts,
                signed_in: Some(testing::SIGNED_IN.into()),
                local: true,
                ..AccountsShown::default()
            });
            cx.set_global(Host {
                save_provider_instance: |_, _, _| {},
                remove_provider_instance: |_, _| {},
                provider_setup: |_, _| None,
                refresh_provider: |_, _, _| {},
                switch_claude_account: |_, _| {},
                add_claude_account: |_| {},
                cancel_adding_claude: |_| {},
                finish_adding_claude: |_, _| {},
                move_claude_account: |id, slot, cx| {
                    cx.update_global::<AccountsShown, _>(|shown, _| {
                        switching::move_account(&mut shown.accounts, &id, slot);
                    });
                },
                rename_claude_account: |_, _, _| {},
                remove_claude_account: |_, _| {},
                open_claude_accounts: |_, _| {},
                check_claude_accounts: check_accounts,
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(760.), px(820.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                let scroll = ScrollHandle::new();
                let accounts_at = ScrollAnchor::for_handle(scroll.clone());
                cx.new(|cx| Example {
                    section: cx.new(|cx| ProvidersView::new(accounts_at, window, cx)),
                    scroll,
                })
            })
            .expect("failed to open the example window");
            cx.activate(true);
        });
}
