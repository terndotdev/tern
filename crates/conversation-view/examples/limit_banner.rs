//! The notice over the composer while a usage limit holds a thread's run,
//! with no thread: `cargo run -p tern-conversation-view --example limit_banner`.
//!
//! It shows `tern_conversation::testing::usage_limited`'s threads, each
//! notice over a stand-in for the composer card: the reset to come with
//! nothing scheduled, the run set to resume at the reset, the thread snoozed
//! until then, the reset past, and no reset the provider said. Its buttons
//! print the command they would send, as there is no server to send it to.

use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::*;
use jiff::Timestamp;
use tern_conversation::limit_recovery;
use tern_conversation::testing;
use tern_conversation_view::limit_banner::{self, Host};
use tern_protocol::command::Command;
use tern_protocol::shell::ThreadShell;
use tern_ui::look;
use tern_ui::text;

/// The threads the notices are for.
struct Example {
    threads: Vec<ThreadShell>,
}

impl Host for Example {
    fn send_limit_recovery(&mut self, command: Option<Command>, _: &mut Context<Self>) {
        match command {
            Some(command) => println!("Would send: {command:?}"),
            None => println!("Nothing to send"),
        }
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let card = if theme.is_dark() {
            theme.popover
        } else {
            theme.background
        };
        let (border, muted) = (theme.border, theme.muted_foreground);
        let now = Timestamp::now();
        let locale = text::locale(cx);
        let view = cx.weak_entity();
        let notices = self.threads.iter().filter_map(|thread| {
            let recovery = limit_recovery::recovery(thread)?;
            Some(
                v_flex()
                    .child(limit_banner::banner(&recovery, now, locale, &view, cx))
                    // A stand-in for the composer card the notice tucks under.
                    .child(
                        div()
                            .h(px(96.))
                            .p_4()
                            .rounded(px(look::RADIUS_COMPOSER))
                            .border_1()
                            .border_color(border)
                            .bg(card)
                            .text_sm()
                            .text_color(muted)
                            .child("Ask anything…"),
                    ),
            )
        });
        div()
            .id("example")
            .size_full()
            .overflow_y_scroll()
            .p_6()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(v_flex().w(px(720.)).gap_6().children(notices))
    }
}

fn main() {
    let threads = testing::usage_limited(Timestamp::now()).unwrap_or_else(|error| {
        eprintln!("Could not build the example's threads. Check their format: {error}");
        std::process::exit(1);
    });
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(800.), px(820.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|_| Example { threads })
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
