//! The thread panel's usage limits on a fake server's providers, without a
//! server: `cargo run -p tern-providers-view --example limits`.
//!
//! Drag an agent's grip to reorder them. Right-click the section to hide or
//! show an agent, open a usage page or redeem Codex's banked reset, which
//! empties its windows here. Allowing Cursor's usage access shows a made-up
//! window for it. Reading the limits again does nothing.

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::*;
use jiff::Timestamp;
use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::UsageLimits;
use tern_providers::claude_switch::Mode;
use tern_providers::testing;
use tern_providers::usage_limits::ProviderChoices;
use tern_providers_view::host::AccountsShown;
use tern_providers_view::limits::{self, Host, Section};
use tern_providers_view::prefs::Prefs;
use tern_ui::look;
use tern_ui::text;

/// The server key the fake providers come from.
const SERVER: &str = "ws://127.0.0.1:3773";

/// The window's content: the section in a card as wide as the thread
/// panel's, and what it shows.
struct Example {
    providers: Vec<ServerProvider>,
    saved: serde_json::Map<String, serde_json::Value>,
    choices: ProviderChoices,
    host: Rc<dyn Host>,
}

impl Example {
    fn section(&self) -> Section<'_> {
        Section {
            server: SERVER,
            providers: &self.providers,
            saved: &self.saved,
            choices: self.choices.clone(),
            connected: true,
            refreshing: false,
        }
    }

    fn provider(&mut self, instance: &str) -> Option<&mut ServerProvider> {
        self.providers
            .iter_mut()
            .find(|provider| provider.instance_id == instance)
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .size_full()
            .p_4()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .w(px(300.))
                    .py_1()
                    .rounded(px(look::RADIUS_LG))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .children(limits::section(&self.section(), &self.host, cx)),
            )
    }
}

/// What the section asks of the example, which changes its fake state.
struct FakeHost {
    example: WeakEntity<Example>,
}

impl FakeHost {
    fn change(&self, cx: &mut App, change: impl FnOnce(&mut Example)) {
        let _ = self.example.update(cx, |example, cx| {
            change(example);
            cx.notify();
        });
    }
}

impl Host for FakeHost {
    fn section<'a>(&self, cx: &'a App) -> Option<Section<'a>> {
        Some(self.example.upgrade()?.read(cx).section())
    }

    fn refresh(&self, _: &mut App) {}

    fn close_popover(&self, _: &mut App) {}

    fn allow_access(&self, instance: &str, _: &str, _: Option<&serde_json::Value>, cx: &mut App) {
        let checked_at = Timestamp::now().to_string();
        self.change(cx, |example| {
            if let Some(provider) = example.provider(instance) {
                provider.usage_limits = serde_json::from_value::<UsageLimits>(serde_json::json!({
                    "checkedAt": checked_at,
                    "windows": [{ "id": "monthly", "kind": "monthly", "label": "Monthly",
                        "usedPercent": 37 }],
                }))
                .ok();
            }
        });
    }

    fn use_reset(&self, instance: &str, _: Option<&str>, cx: &mut App) {
        self.change(cx, |example| {
            let limits = example
                .provider(instance)
                .and_then(|provider| provider.usage_limits.as_mut());
            if let Some(limits) = limits {
                limits.reset_credits = None;
                for window in &mut limits.windows {
                    window.used_percent = 0.;
                }
            }
        });
    }

    fn show_provider(&self, instance: &str, visible: bool, cx: &mut App) {
        self.change(cx, |example| example.choices.set(instance, visible));
    }

    fn move_provider(&self, server: &str, from: &str, to: &str, cx: &mut App) {
        if server != SERVER {
            return;
        }
        self.change(cx, |example| {
            example.choices.move_provider(&example.providers, from, to);
        });
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            // Claude's line offers a switch to the other fake accounts.
            cx.set_global(Prefs {
                auto_switch_claude: true,
                claude_switch_mode: Mode::default(),
                claude_return_to_higher: false,
                save_auto_switch_claude: |_, _| {},
                save_claude_switch_mode: |_, _| {},
                save_claude_return_to_higher: |_, _| {},
            });
            cx.set_global(AccountsShown {
                accounts: testing::claude_accounts(Timestamp::now()),
                signed_in: Some(testing::SIGNED_IN.into()),
                local: true,
                ..AccountsShown::default()
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(360.), px(760.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example {
                    providers: testing::usage_limits_providers(Timestamp::now()),
                    saved: serde_json::Map::new(),
                    choices: ProviderChoices::default(),
                    host: Rc::new(FakeHost {
                        example: cx.weak_entity(),
                    }),
                })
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
