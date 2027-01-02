//! The AI services settings on a fake server's providers and two fake Claude
//! accounts, without a server: `cargo run -p tern-providers-view --example
//! providers`. Dragging an account reorders the list; signing in,
//! switching accounts or changing a setting does nothing. Pass `--google`
//! to show installed Google instances with a known plan, no plan and signed out.

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use jiff::{Timestamp, ToSpan as _};
use tern_core::Unique;
use tern_providers::claude_shown::{AccountAsk, ShownAccounts};
use tern_providers::claude_switch as switching;
use tern_providers::testing;
use tern_providers_view::content::Content;
use tern_providers_view::host::{Asks, ProvidersState, SetupState};
use tern_providers_view::minutes_setting;
use tern_providers_view::prefs::Prefs;
use tern_providers_view::provider_settings::{AccountPageAsk, ProvidersView};
use tern_ui::{Sends, text};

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

/// An account dragged to another place moves there, and nothing else happens.
fn asks(content: WeakEntity<Content>) -> Asks {
    let accounts = Sends::heard_by(move |ask, cx| {
        let AccountAsk::Move { account, slot } = ask else {
            return;
        };
        let _ = content.update(cx, |content, cx| {
            let mut shown = content.accounts().clone();
            switching::move_account(&mut shown.accounts, &account, slot);
            content.show_accounts(shown, cx);
        });
    });
    Asks {
        accounts,
        ..Asks::default()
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
                claude_return_to_higher: false,
                save_auto_switch_claude: |_, _| {},
                save_claude_return_to_higher: |_, _| {},
            });
            let google = std::env::args().any(|arg| arg == "--google");
            let fixture = google.then(testing::google_account_config);
            let mut providers = testing::providers();
            if let Some(config) = &fixture {
                providers.retain(|provider| provider.instance_id != "antigravity");
                providers.extend(config.providers.iter().cloned());
            }
            let setup = fixture
                .iter()
                .flat_map(|config| &config.providers)
                .map(|provider| {
                    let id = &provider.instance_id;
                    let auth = serde_json::from_value(serde_json::json!({
                        "instanceId": id, "phase": "idle",
                    }))
                    .ok();
                    (
                        id.clone(),
                        SetupState {
                            auth,
                            install: None,
                        },
                    )
                })
                .collect();
            let state = ProvidersState {
                connected: true,
                local: true,
                providers: Some(providers),
                setup,
                saved: fixture.map_or_else(Default::default, |config| {
                    config.settings.provider_instances
                }),
                ..ProvidersState::default()
            };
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
            let shown = ShownAccounts {
                accounts,
                signed_in: Some(testing::SIGNED_IN.into()),
                local: true,
                ..ShownAccounts::default()
            };
            let content = cx.new(|cx| Content::new(asks(cx.weak_entity())));
            content.update(cx, |content, cx| {
                content.show_providers(Some(state), cx);
                content.show_accounts(shown, cx);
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
                let section =
                    cx.new(|cx| ProvidersView::new(content, minutes_setting::example, window, cx));
                // What the user asks for is open, as no settings page says so here.
                cx.subscribe(&section, |section, ask: &AccountPageAsk, cx| {
                    let page = match ask {
                        AccountPageAsk::Open(page) => Some((Unique::fresh(), page.clone())),
                        AccountPageAsk::Close(_) => None,
                    };
                    section.update(cx, |section, cx| section.follow_page(page, cx));
                })
                .detach();
                cx.new(|_| Example { section, scroll })
            })
            .unwrap_or_else(|error| {
                eprintln!(
                    "Could not open the example window. Check your display and try again. {error}"
                );
                std::process::exit(1);
            });
            cx.activate(true);
        });
}
