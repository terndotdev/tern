//! The thread panel's automations section on a fake server's tasks, without
//! a server: `cargo run -p tern-scheduled-view --example automations`.
//!
//! Every fake task runs in one thread, so the section lists them all, each
//! saying where it stands. A click says below that the app would open them
//! in the settings.

use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::ThreadId;
use tern_protocol::scheduled_task::ScheduledTaskList;
use tern_scheduled_view::thread_panel::{self, Host};
use tern_ui::text;

/// The thread the fake tasks run in.
const THREAD: &str = "thread-1";

/// The window's content: the section, as the card shows it.
struct Example {
    list: ScheduledTaskList,
    clicked: bool,
}

impl Host for Example {
    fn show_scheduled_tasks(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.clicked = true;
        cx.notify();
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = self.list.clone();
        let section = thread_panel::automations_section(&list, &[], &ThreadId(THREAD.into()), cx);
        let theme = cx.theme();
        let card = section.map(|(body, count)| {
            v_flex()
                .w(px(300.))
                .p_1p5()
                .rounded(px(12.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .child(
                    div()
                        .px(px(10.))
                        .pt_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("Automations: {count}")),
                )
                .child(body)
        });
        div()
            .size_full()
            .p_6()
            .bg(theme.background)
            .text_color(theme.foreground)
            .children(card)
            .when(self.clicked, |this| {
                this.child(
                    div()
                        .pt_3()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("The app opens the scheduled tasks in the settings."),
                )
            })
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let mut list = tern_scheduled::testing::task_list(jiff::Timestamp::now());
            for task in &mut list.tasks {
                task.thread_id = Some(ThreadId(THREAD.into()));
            }
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(400.), px(360.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|_| Example {
                    list,
                    clicked: false,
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
