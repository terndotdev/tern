//! Claude Code's card with the Claude Agent SDK in one state, and the
//! dialog that asks to install it before a first Claude message, without a
//! server: `cargo run -p tern-providers-view --example claude_sdk -- <state>`,
//! where the state is `missing` (the default), `remote` (missing on another
//! computer's server), `installing`, `failed`, `installed`, `local` or
//! `dialog`. The buttons do nothing.

use gpui_kit::component::{ActiveTheme as _, Theme, WindowExt as _};
use gpui_kit::*;
use serde_json::{Value, json};
use tern_protocol::provider_setup::InstallState;
use tern_providers::testing;
use tern_providers_view::host::{Host, ProvidersShown, ProvidersState, SetupState};
use tern_providers_view::prefs::Prefs;
use tern_providers_view::provider_settings::{ProvidersView, claude_sdk_install_alert};
use tern_ui::text;

const VERSION: &str = "0.3.321";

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

/// What the server says of the SDK in `state`.
fn install(state: &str) -> Value {
    match state {
        "installing" => json!({
            "phase": "downloading", "operationId": "install-1", "version": VERSION,
            "downloadedBytes": 1_400_000, "totalBytes": 3_200_000,
        }),
        "failed" => json!({
            "phase": "failed", "version": VERSION,
            "message": "Could not download the Claude Agent SDK from the npm registry. Check the network connection and any proxy settings, then try again.",
        }),
        "installed" => json!({
            "phase": "succeeded", "version": VERSION, "installedVersion": VERSION, "canRemove": true,
        }),
        "local" => json!({
            "phase": "idle", "version": VERSION, "installedVersion": VERSION, "source": "local",
        }),
        _ => json!({ "phase": "idle", "version": VERSION }),
    }
}

fn main() {
    let state = std::env::args().nth(1).unwrap_or_else(|| "missing".into());
    let remote = state == "remote";
    let mut install = install(&state);
    install["driver"] = json!("claudeAgent");
    let install: InstallState = serde_json::from_value(install).expect("an install state");
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            cx.set_global(Prefs {
                auto_switch_claude: true,
                claude_switch_mode: Default::default(),
                claude_return_to_higher: false,
                save_auto_switch_claude: |_, _| {},
                save_claude_switch_mode: |_, _| {},
                save_claude_return_to_higher: |_, _| {},
            });
            // A server that installs the SDK, whose Claude Code says it has none.
            let mut providers = testing::providers();
            for provider in &mut providers {
                if provider.driver.as_deref() == Some("claudeAgent") {
                    provider.setup = serde_json::from_value(
                        json!({ "canAuthenticate": true, "canInstall": true }),
                    )
                    .ok();
                }
            }
            let setup = SetupState {
                auth: None,
                install: Some(install.clone()),
            };
            cx.set_global(ProvidersShown(Some(ProvidersState {
                connected: true,
                local: !remote,
                server_name: remote.then(|| "build-box".to_owned()),
                providers: Some(providers),
                setup: [("claudeAgent".to_owned(), setup)].into(),
                ..ProvidersState::default()
            })));
            cx.set_global(Host {
                save_provider_instance: |_, _, _| {},
                remove_provider_instance: |_, _| {},
                provider_setup: |_, _| None,
                refresh_provider: |_, _, _| {},
                check_claude_accounts: |_| {},
                switch_claude_account: |_, _| {},
                add_claude_account: |_| {},
                cancel_adding_claude: |_| {},
                finish_adding_claude: |_, _| {},
                move_claude_account: |_, _, _| {},
                rename_claude_account: |_, _, _| {},
                remove_claude_account: |_, _| {},
                open_claude_accounts: |_, _| {},
                sign_in_claude_again: |_, _| {},
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(760.), px(820.)),
                    cx,
                ))),
                ..Default::default()
            };
            let (handle, _) = gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                // Straight to Claude Code's card, where the SDK's row is.
                let section = cx.new(|cx| {
                    let mut section = ProvidersView::new(window, cx);
                    section.show_claude_accounts(window, cx);
                    section
                });
                cx.new(|_| Example {
                    section,
                    scroll: ScrollHandle::new(),
                })
            })
            .expect("failed to open the example window");
            // The dialog opens over the window's root, once there is one.
            if state == "dialog" {
                let version = format!("v{VERSION}");
                let _ = handle.update(cx, |_, window, cx| {
                    window.open_alert_dialog(cx, move |alert, _, cx| {
                        claude_sdk_install_alert(alert, Some(&version), None, cx)
                    });
                });
            }
            cx.activate(true);
        });
}
