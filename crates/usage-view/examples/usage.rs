//! The Usage page on made-up usage, without a server:
//! `cargo run -p tern-usage-view --example usage`. Set `TERN_FAKE_USAGE` to
//! `empty`, `failed`, `unsupported`, `loading`, `access` or `servers` for
//! the page's other states, and `TERN_FAKE_USAGE_DELAY_MS` to watch a reread. C, T and
//! L switch between the cost, the tokens and the limits, which only the app
//! draws. Closing the page and allowing access print what they would do.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Theme};
use gpui_kit::*;
use tern_ui::text;
use tern_usage::servers::Link;
use tern_usage_view::host::{Host, Server};
use tern_usage_view::page::{self, UsagePage};

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            cx.set_global(Host {
                // Made-up servers; `TERN_FAKE_USAGE=servers` lists several
                // in every state.
                servers: |_| {
                    vec![Server {
                        key: "example".into(),
                        label: "Example server".into(),
                        link: Link::Connected,
                        backend: None,
                    }]
                },
                // The app draws each provider's logo; the example a glyph.
                mark: |_, size, _| Icon::new(IconName::Bot).size(px(size)).into_any_element(),
                // The app draws the agents' limits from its servers; the
                // example has none.
                limits: |_, cx| {
                    div()
                        .py_12()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("The app shows each agent's usage limits here.")
                        .into_any_element()
                },
                limit_accounts: |_| Vec::new(),
                use_reset: |instance, _, _, _| println!("use a reset credit on {instance}"),
                reset_status: |_| None,
                window_row: |window, label, _| {
                    div()
                        .child(format!("{label}: {}%", window.used_percent))
                        .into_any_element()
                },
                email: |email| div().child(email.to_owned()).into_any_element(),
                refresh_limits: |_| println!("refresh the limits"),
                limits_refreshing: |_| false,
                allow_access: |server, request, _, _| {
                    println!("allow {}'s usage on {server}", request.instance_id)
                },
                close: |_, _| println!("close the page"),
                fake: true,
            });
            let context = Some(tern_usage_view::CONTEXT);
            cx.bind_keys([
                KeyBinding::new("escape", tern_usage_view::ClosePage, context),
                KeyBinding::new("c", tern_usage_view::ShowCost, context),
                KeyBinding::new("t", tern_usage_view::ShowTokens, context),
                KeyBinding::new("l", tern_usage_view::ShowLimits, context),
            ]);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1440.), px(960.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                tern_ui::surfaces::apply_backdrop(cx);
                let page = cx.new(|cx| UsagePage::new(window, cx));
                page.read(cx).focus_handle().clone().focus(window, cx);
                cx.new(|_| Example(page))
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

/// A window with the page over it, as the app shows it over the workspace.
struct Example(Entity<UsagePage>);

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .bg(cx.theme().sidebar)
            .child(page::overlay(&self.0, window, cx))
    }
}
