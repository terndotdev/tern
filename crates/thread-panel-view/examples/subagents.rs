//! The thread panel's agents section and a subagent's tab, without a server:
//! `cargo run -p tern-thread-panel-view --example subagents`.
//!
//! The section lists `tern_thread_panel::testing`'s subagents, two at work
//! and nine that ended, folded under a row of their own, and an agent that
//! ran the thread before. A click on a subagent opens its tab on the right,
//! which closes back to the tab that starts a new one. Stopping a subagent
//! and opening one in the main view print what they would do. Every
//! provider has the neutral mark, as the logos are the providers' own. Pass
//! `--light` or `--dark` to choose the theme.

use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Theme, ThemeMode, h_flex, v_flex};
use gpui_kit::*;
use jiff::Timestamp;
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_protocol::thread::Subagent;
use tern_thread_panel::agents::{AgentGroups, PreviousAgents};
use tern_thread_panel::card::CARD_WIDTH;
use tern_thread_panel::testing;
use tern_thread_panel_view::agents::{self, Agents};
use tern_thread_panel_view::subagent_tab;
use tern_ui::text;

/// The window's content: the section on the left, a tab on the right.
struct Example {
    subagents: Vec<Subagent>,
    previous: PreviousAgents,
    /// The subagent whose tab shows, `None` for the tab that starts one.
    opened: Option<ThreadId>,
}

impl agents::Host for Example {
    fn provider_mark(_: Option<&str>, size: f32, cx: &App) -> AnyElement {
        Icon::new(IconName::Bot)
            .size(px(size))
            .text_color(cx.theme().muted_foreground)
            .into_any_element()
    }

    fn previous_agents(&mut self) -> &mut PreviousAgents {
        &mut self.previous
    }

    fn show_subagent(&mut self, child: ThreadId, _: &mut Window, cx: &mut Context<Self>) {
        self.opened = Some(child);
        cx.notify();
    }

    fn stop_subagent(&mut self, command: Command, _: &mut Context<Self>) {
        println!("Would send: {command:?}");
    }
}

impl subagent_tab::Host for Example {
    fn show_in_main_view(&mut self, child: ThreadId, _: &mut Window, _: &mut Context<Self>) {
        println!("Would open {} in the main view", child.0);
    }

    fn close_subagent(&mut self, _: Option<&ThreadId>, cx: &mut Context<Self>) {
        self.opened = None;
        cx.notify();
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let parent = testing::parent();
        let agents = Agents {
            groups: AgentGroups::collect(&parent, &self.subagents, &[]),
            handoffs: vec![(None, "Codex".into())],
            providers: &[],
            previous: &self.previous,
        };
        let section = agents::section(agents, false, cx).map(|(body, summary)| {
            v_flex()
                .gap_2()
                .child(div().px(px(10.)).text_sm().children(summary))
                .child(body)
        });
        let conversation = div().p_3().text_sm().child("The conversation shows here.");
        let tab = match &self.opened {
            Some(child) => {
                let summary = agents::summary(Some(&parent), child, &self.subagents, &[], &[], cx);
                subagent_tab::tab(child, summary, conversation, cx)
            }
            None => subagent_tab::new_tab(
                "New subagent",
                None,
                Some("Refactor the settings page".into()),
                conversation,
                cx,
            ),
        };
        let theme = cx.theme();
        h_flex()
            .size_full()
            .items_start()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .id("section")
                    .h_full()
                    .w(px(CARD_WIDTH))
                    .py_3()
                    .overflow_y_scroll()
                    .border_r_1()
                    .border_color(theme.border)
                    .children(section),
            )
            .child(div().flex_1().h_full().child(tab))
    }
}

fn main() {
    let mode = match std::env::args().nth(1).as_deref() {
        Some("--light") => Some(ThemeMode::Light),
        Some("--dark") => Some(ThemeMode::Dark),
        _ => None,
    };
    let subagents = testing::subagents(Timestamp::now()).unwrap_or_else(|error| {
        eprintln!("Could not build the example's subagents. Check their format: {error}");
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
                    size(px(880.), px(620.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                if let Some(mode) = mode {
                    Theme::change(mode, Some(window), cx);
                } else {
                    Theme::sync_system_appearance(Some(window), cx);
                }
                cx.new(|_| Example {
                    subagents,
                    previous: PreviousAgents::default(),
                    opened: None,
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
