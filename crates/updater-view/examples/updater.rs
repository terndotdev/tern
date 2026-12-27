//! The version row and the sidebar's update button in each state the update
//! can be in, and what the callout over the button says, on made-up releases:
//! `cargo run -p tern-updater-view --example updater`. Nothing is checked or
//! downloaded; the buttons do nothing.

use std::path::PathBuf;

use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_ui::text;
use tern_updater::{CheckError, Failure, FetchError, Phase, Release, Unavailable, Version};
use tern_updater_view::updater::Offer;

const RUNNING: &str = "1.20261219.1";

fn release() -> Release {
    Release {
        asset: tern_updater::Asset::Mac,
        version: Version {
            major: 1,
            date: 20261226,
            count: 0,
        },
        sha256: "0".repeat(64),
        size: 100,
    }
}

fn phases() -> Vec<Phase> {
    vec![
        Phase::UpToDate {
            latest: release().version,
        },
        Phase::Checking,
        Phase::Available(release()),
        Phase::Downloading {
            release: release(),
            received: 42,
        },
        Phase::Ready {
            release: release(),
            archive: PathBuf::new(),
        },
        Phase::Failed(Failure::Check(CheckError::Fetch(FetchError::Unreachable(
            "offline".into(),
        )))),
        Phase::Unavailable(Unavailable::NotReleased),
    ]
}

/// Each state as the settings' row, beside the sidebar footer's end with
/// the button it shows there.
struct Example;

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let rows = phases().into_iter().map(|phase| {
            let help = tern_updater_view::version_help(&phase, cx);
            let row = tern_ui::look::setting_row_titled(
                tern_updater_view::version_title(RUNNING, cx),
                Some(help),
                tern_updater_view::version_control(&phase, cx, |_, _| {}),
                cx,
            );
            let footer = h_flex()
                .w(px(160.))
                .h(px(48.))
                .px_2()
                .flex_none()
                .bg(theme.sidebar)
                .border_1()
                .border_color(theme.sidebar_border)
                .children(
                    tern_updater_view::sidebar_button(&phase, false, cx, |_, _| {})
                        .map(|button| div().ml_auto().child(button)),
                );
            h_flex()
                .w_full()
                .gap_6()
                .child(div().flex_1().min_w_0().child(row))
                .child(footer)
        });
        // In the app the sidebar's footer draws the card and puts it over the
        // button.
        let callouts = [false, true].map(|downloaded| {
            let offer = Offer {
                version: release().version,
                downloaded,
            };
            div()
                .max_w(px(252.))
                .rounded(px(tern_ui::look::RADIUS_LG))
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .child(tern_updater_view::callout(offer, cx, |_, _| {}))
        });
        v_flex()
            .size_full()
            .p_6()
            .gap_6()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(v_flex().w(px(900.)).children(rows))
            .child(h_flex().gap_6().children(callouts))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(960.), px(680.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|_| Example)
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
