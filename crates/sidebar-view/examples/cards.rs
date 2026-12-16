//! The sidebar's list on a fake server's threads, without a server:
//! `cargo run -p tern-sidebar-view --example cards`. It draws the shelves'
//! headings and the threads' cards as the sidebar does; a project group's
//! header, the search and the footer belong to the app and show here only as
//! the group's badge and name. Clicks do nothing.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::Shell;
use tern_core::shell::Shelves;
use tern_sidebar::{Entry, Heading, ShellSidebar as _, SidebarSettings, View};
use tern_sidebar_view::card::{self, Card, ROW_INSET, card_lines, heading_row};
use tern_sidebar_view::text::t;
use tern_ui::text;

/// The window's content: the list, as wide as the sidebar.
struct Example {
    shell: Shell,
    settings: SidebarSettings,
}

impl Example {
    fn row(&self, entry: &Entry, cx: &App) -> AnyElement {
        let t = t(cx);
        let find = |id| self.shell.threads.iter().find(|thread| &thread.id == id);
        let (id, grouped, working) = match entry {
            Entry::Working(id) => (id, false, true),
            Entry::Thread { id, grouped } => (id, *grouped, false),
            Entry::Heading(heading) => {
                let (label, count) = match *heading {
                    Heading::Pinned => (t.pinned, None),
                    Heading::Snoozed { count, .. } => (t.snoozed, Some(count)),
                    Heading::Settled { count, .. } => (t.settled, Some(count)),
                };
                return heading_row(label.into(), label.into(), count, cx).into_any_element();
            }
            Entry::Group(group) => {
                return h_flex()
                    .h_8()
                    .mt_1()
                    .px(px(ROW_INSET))
                    .gap(px(card::GROUP_GAP))
                    .text_sm()
                    .child(card::project_badge(&group.title, cx))
                    .child(div().flex_1().child(group.title.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(group.count.to_string()),
                    )
                    .into_any_element();
            }
        };
        let Some(thread) = find(id) else {
            return div().into_any_element();
        };
        let project = self
            .shell
            .projects
            .iter()
            .find(|project| project.id == thread.project_id);
        card::card(
            Card {
                id: SharedString::from(format!("card-{}", thread.id)),
                thread,
                branch: thread.branch.clone().map(Into::into),
                project,
                machine: "This Mac".into(),
                agent: &|_| div().size_3().into_any_element(),
                settings: &self.settings,
                grouped,
                working,
                lines: card_lines(&self.settings, thread, thread.branch.is_some(), grouped),
                selected: thread.id.0 == "approval",
            },
            cx,
        )
        .into_any_element()
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let listing = self.shell.sidebar(&View {
            settings: &self.settings,
            query: "",
            shelves: Shelves {
                snoozed: true,
                settled: true,
            },
            collapsed: &BTreeSet::new(),
            now: Timestamp::now(),
        });
        let theme = cx.theme();
        div()
            .id("sidebar")
            .size_full()
            .overflow_y_scroll()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .child(
                v_flex()
                    .w(px(300.))
                    .p_2()
                    .children(listing.entries.iter().map(|entry| self.row(entry, cx))),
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
                    size(px(316.), px(760.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|_| Example {
                    shell: tern_sidebar::testing::shell(Timestamp::now()),
                    settings: SidebarSettings::default(),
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
