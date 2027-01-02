//! The thread panel's usage limits on a fake server's providers, without a
//! server: `cargo run -p tern-providers-view --example limits`.
//!
//! Drag an agent's grip to reorder them. Right-click the section to hide or
//! show an agent, open a usage page or redeem Codex's banked reset, which
//! empties its windows here and says so. Allowing Antigravity's usage access
//! shows its model groups, or a notice when the button under the section picks
//! a server that does not save it. Reading the limits again does nothing.

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::*;
use jiff::Timestamp;
use serde_json::json;
use tern_core::RpcError;
use tern_protocol::server::{ServerConfig, ServerProvider, ServerSettings};
use tern_protocol::usage_limits::{ConsumeResetCreditResult, ResetOutcome};
use tern_providers::claude_shown::ShownAccounts;
use tern_providers::testing;
use tern_providers::usage_access::{self, Ask, Source, Subject};
use tern_providers::usage_limits::ProviderChoices;
use tern_providers_view::content::Content;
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
    choices: ProviderChoices,
    host: Rc<dyn Host>,
    server: FakeServer,
    /// What the last reset did.
    notice: Option<String>,
    accounts: Entity<Content>,
}

/// How the fake server answers when the user allows usage access.
#[derive(Clone, Copy)]
enum FakeServer {
    Saves,
    Changed,
    Old,
    Silent,
}

impl FakeServer {
    fn label(self) -> &'static str {
        match self {
            Self::Saves => "Server: saves access",
            Self::Changed => "Server: settings changed",
            Self::Old => "Server: too old",
            Self::Silent => "Server: no answer",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Saves => Self::Changed,
            Self::Changed => Self::Old,
            Self::Old => Self::Silent,
            Self::Silent => Self::Saves,
        }
    }

    fn answer(self) -> Result<ServerSettings, RpcError> {
        match self {
            Self::Saves => Ok(ServerSettings::default()),
            Self::Changed => Err(RpcError::Failed(
                json!({ "_tag": "ProviderInstanceConflict" }),
            )),
            Self::Old => Err(RpcError::Failed(json!({
                "_tag": "ServerSettingsError", "operation": "normalize",
                "cause": "unknown variant `allowUsageAccessIfUnchanged`",
            }))),
            Self::Silent => Err(RpcError::Interrupted),
        }
    }
}

impl Example {
    fn section(&self) -> Section<'_> {
        Section {
            server: SERVER,
            providers: &self.providers,
            choices: self.choices.clone(),
            accounts: &self.accounts,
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
            .child(
                Button::new("server")
                    .mt_4()
                    .label(self.server.label())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.server = this.server.next();
                        cx.notify();
                    })),
            )
            .children(self.notice.clone())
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

    fn allow_access(
        &self,
        instance: &str,
        driver: &str,
        name: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(example) = self.example.upgrade() else {
            return;
        };
        // Antigravity is off until the user turns it on.
        let mut config = ServerConfig {
            providers: example.read(cx).providers.clone(),
            ..ServerConfig::default()
        };
        config.settings.provider_instances.insert(
            instance.to_owned(),
            json!({ "driver": driver, "enabled": true }),
        );
        let subject = Subject {
            source: Source::Thread,
            instance: instance.to_owned(),
            driver: driver.to_owned(),
        };
        if Ask::new(subject, &config).is_none() {
            return;
        }
        let example = self.example.clone();
        let instance = instance.to_owned();
        let handle = window.window_handle();
        limits::allow_access_dialog(
            name,
            move |cx| allow(handle, example.clone(), instance.clone(), cx),
            window,
            cx,
        );
    }

    fn use_reset(&self, instance: &str, _: Option<&str>, cx: &mut App) {
        let result = ConsumeResetCreditResult {
            outcome: ResetOutcome::Reset,
            warning: None,
        };
        let notice = limits::reset_notice(&result, cx);
        self.change(cx, |example| {
            example.notice = Some(notice);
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

/// Sends the grant to the fake server, then shows the limits it can read or
/// why access may not be saved.
fn allow(handle: AnyWindowHandle, example: WeakEntity<Example>, instance: String, cx: &mut App) {
    let Some(server) = example.upgrade().map(|example| example.read(cx).server) else {
        return;
    };
    cx.spawn(async move |cx| {
        let (_, notice) = usage_access::grant(|| 0, async { server.answer() }, async {
            Ok(ServerSettings::default())
        })
        .await;
        let _ = handle.update(cx, |_, window, cx| match notice {
            Some(notice) => limits::show_access_notice(notice, window, cx),
            None => {
                let _ = example.update(cx, |example, cx| {
                    if let Some(provider) = example.provider(&instance) {
                        provider.usage_limits = testing::antigravity_limits(Timestamp::now());
                        cx.notify();
                    }
                });
            }
        });
    })
    .detach();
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
                claude_return_to_higher: false,
                save_auto_switch_claude: |_, _| {},
                save_claude_return_to_higher: |_, _| {},
            });
            let accounts = ShownAccounts {
                accounts: testing::claude_accounts(Timestamp::now()),
                signed_in: Some(testing::SIGNED_IN.into()),
                local: true,
                ..ShownAccounts::default()
            };
            let content = cx.new(|_| Content::default());
            content.update(cx, |content, cx| content.show_accounts(accounts, cx));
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
                    choices: ProviderChoices::default(),
                    host: Rc::new(FakeHost {
                        example: cx.weak_entity(),
                    }),
                    server: FakeServer::Saves,
                    accounts: content,
                    notice: None,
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
