//! The notice above the composer for each way a provider cannot run, without
//! a server: `cargo run -p tern-providers-view --example provider_notice`.
//!
//! Refresh on any of them checks for a moment, as a server would, and finds
//! them all as they were. The button at the bottom disconnects the server,
//! which leaves nothing to ask.

use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_providers::controls::Refresh;
use tern_providers_interface::provider_status::{Notice, NoticeKind};
use tern_providers_view::provider_notice;
use tern_ui::text;

/// How long the fake check takes.
const CHECK: Duration = Duration::from_millis(1500);

/// The window's content: the notices, and whether they can be checked.
struct Example {
    refresh: Refresh,
}

impl Example {
    fn check(&mut self, cx: &mut Context<Self>) {
        self.refresh = Refresh::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CHECK).await;
            // The window can close during the check.
            let _ = this.update(cx, |this, cx| {
                if this.refresh == Refresh::Checking {
                    this.refresh = Refresh::Ready;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// One notice of each kind, and a failed check that says why.
fn notices() -> [Notice; 6] {
    let notice = |kind, provider: &str, detail: Option<&str>| Notice {
        kind,
        instance_id: None,
        provider: provider.to_owned(),
        detail: detail.map(str::to_owned),
    };
    [
        notice(NoticeKind::SignedOut, "Codex", None),
        notice(NoticeKind::NotInstalled, "Claude", None),
        notice(NoticeKind::Unavailable, "Antigravity", None),
        notice(
            NoticeKind::Unavailable,
            "Antigravity",
            Some("The CLI answered with an error it did not explain."),
        ),
        notice(NoticeKind::Limited, "Codex", None),
        notice(NoticeKind::NoneReady, "", None),
    ]
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let disconnected = self.refresh == Refresh::Disconnected;
        let notices = notices().map(|notice| {
            let example = cx.weak_entity();
            let refresh = move |cx: &mut App| {
                let _ = example.update(cx, |this, cx| this.check(cx));
            };
            provider_notice::render(notice, self.refresh, refresh, cx)
        });
        v_flex()
            .size_full()
            .justify_center()
            .gap_3()
            .p_6()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            // Each notice's button has the same id, as one shows at a time.
            .children(
                notices
                    .into_iter()
                    .enumerate()
                    .map(|(ix, notice)| div().id(ix).child(notice)),
            )
            .child(
                h_flex().justify_center().child(
                    Button::new("disconnect")
                        .label("Disconnected")
                        .selected(disconnected)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.refresh = if disconnected {
                                Refresh::Ready
                            } else {
                                Refresh::Disconnected
                            };
                            cx.notify();
                        })),
                ),
            )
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
                    size(px(680.), px(560.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|_| Example {
                    refresh: Refresh::Ready,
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
