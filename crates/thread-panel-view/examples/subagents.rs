//! The thread panel's agents section and a subagent's tab, without a server:
//! `cargo run -p tern-thread-panel-view --example subagents`.
//!
//! The section lists `tern_thread_panel::testing`'s subagents in their group,
//! open while two are at work, with nine that ended below them, and an agent
//! that ran the thread before. A click on a subagent opens its tab on the right,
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
use tern_thread_panel::agents::{AgentGroups, Fold, SubagentsFold};
use tern_thread_panel::card::CARD_WIDTH;
use tern_thread_panel::testing;
use tern_thread_panel_view::agents::{self, Agents, Asks, ShowSubagent, StopSubagent};
use tern_thread_panel_view::subagent_tab::{
    self, CloseSubagent, NewSubagentTab, ShowInMainView, SubagentTab,
};
use tern_ui::Sends;
use tern_ui::text;

/// The window's content: the section on the left, a tab on the right.
struct Example {
    subagents: Vec<Subagent>,
    fold: SubagentsFold,
    /// The subagent whose tab shows, `None` for the tab that starts one.
    opened: Option<ThreadId>,
    asks: Asks,
}

/// What a row asks for, which `act` does to the example once its click is over.
fn asks<T: 'static>(act: fn(&mut Example, T), window: &Window, cx: &Context<Example>) -> Sends<T> {
    Sends::new(
        cx.weak_entity(),
        window.window_handle(),
        move |ask| (act, ask),
        |this, (act, ask), _, cx| {
            act(this, ask);
            cx.notify();
        },
    )
}

fn stop(command: &Command) {
    println!("Would send: {command:?}");
}

fn mark(_: Option<&str>, size: f32, cx: &App) -> AnyElement {
    Icon::new(IconName::Bot)
        .size(px(size))
        .text_color(cx.theme().muted_foreground)
        .into_any_element()
}

impl Example {
    fn new(subagents: Vec<Subagent>, window: &Window, cx: &Context<Self>) -> Self {
        Self {
            subagents,
            fold: SubagentsFold::default(),
            opened: None,
            asks: Asks::new(
                asks(|this, fold: Fold| this.fold.take(fold), window, cx),
                asks(
                    |this, ShowSubagent(child)| this.opened = Some(child),
                    window,
                    cx,
                ),
                asks(|_, StopSubagent(command)| stop(&command), window, cx),
            ),
        }
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let parent = testing::parent();
        let agents = Agents {
            groups: AgentGroups::collect(&parent, &self.subagents, &[]),
            handoffs: vec![(None, "Codex".into())],
            providers: &[],
            fold: &self.fold,
            mark,
        };
        let section = agents::section(agents, &self.asks, false, cx).map(|(body, summary)| {
            v_flex()
                .gap_2()
                .child(div().px(px(10.)).text_sm().children(summary))
                .child(body)
        });
        let conversation = div().p_3().text_sm().child("The conversation shows here.");
        let conversation = conversation.into_any_element();
        let close = asks(|this, _: CloseSubagent| this.opened = None, window, cx);
        let tab = match &self.opened {
            Some(child) => {
                let show = |_: &mut Self, ShowInMainView(child)| {
                    println!("Would open {} in the main view", child.0);
                };
                let tab = SubagentTab {
                    child: child.clone(),
                    summary: agents::summary(Some(&parent), child, &self.subagents, &[], &[], cx),
                    mark,
                    conversation,
                    asks: subagent_tab::Asks::new(
                        asks(|_, StopSubagent(command)| stop(&command), window, cx),
                        asks(show, window, cx),
                        close,
                    ),
                };
                subagent_tab::tab(tab, cx)
            }
            None => {
                let tab = NewSubagentTab {
                    title: "New subagent",
                    driver: None,
                    parent: Some("Refactor the settings page".into()),
                    mark,
                    conversation,
                    close,
                };
                subagent_tab::new_tab(tab, cx)
            }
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
                cx.new(|cx| Example::new(subagents, window, cx))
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
