//! The panel's launcher on a made-up place, without a server:
//! `cargo run -p tern-panel-view --example launcher`.
//!
//! On the left, the empty panel's launcher for a thread whose folder is not
//! a Git repository, so the Git surfaces say why they cannot open; on the
//! right, the same offers as the rows of the "+" menu. Click a row, or give
//! the launcher focus and press a surface's letter or the arrow keys and
//! Enter; the line at the bottom says what opened.

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_core::panel::launcher::{self, Place, Surface};
use tern_core::panel::{ToolLayout, ToolTab};
use tern_panel_view::launcher::{Launcher, Open, Style};
use tern_ui::text;

/// The names the app takes from the features that own each surface.
fn label(surface: Surface, cx: &App) -> &'static str {
    let t = tern_panel_view::text::t(cx);
    match surface {
        Surface::Browser => "Browser",
        Surface::Terminal => "Terminal",
        Surface::Subagent => t.surface_subagent,
        Surface::Tool(ToolTab::Explorer) => t.surface_files,
        Surface::Tool(ToolTab::Search) => "Search",
        Surface::Tool(ToolTab::Changes) => t.surface_diff,
        Surface::Tool(ToolTab::SourceControl) => "Source Control",
        Surface::Tool(ToolTab::PullRequest) => t.surface_pull_request,
        Surface::Tool(ToolTab::Device) => t.surface_emulator,
        Surface::Tool(ToolTab::Docker) => "Docker",
        Surface::MacApp => "Mac app",
    }
}

/// The window's content: the empty panel beside the "+" menu.
struct Example {
    empty: Entity<Launcher>,
    menu: Entity<Launcher>,
    opened: Option<Surface>,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let place = Place {
            thread: true,
            side_chat: false,
            folder: true,
            git_repo: Some(false),
            pull_request: false,
            this_mac: true,
            mac_apps: cfg!(target_os = "macos"),
            browser: true,
        };
        let offers = launcher::offers(&place, &ToolLayout::default());
        let empty = cx.new(|cx| Launcher::new(Style::Empty, label, cx));
        let menu = cx.new(|cx| Launcher::new(Style::Menu, label, cx));
        for launcher in [&empty, &menu] {
            launcher.update(cx, |launcher, _| launcher.set_offers(offers.clone()));
            cx.subscribe(launcher, |this, _, Open(surface), cx| {
                this.opened = Some(*surface);
                cx.notify();
            })
            .detach();
        }
        let focus = empty.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        Self {
            empty,
            menu,
            opened: None,
        }
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let opened = match self.opened {
            Some(surface) => format!("Opened {}", label(surface, cx)),
            None => "Nothing opened yet".to_owned(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .border_r_1()
                            .border_color(theme.border)
                            .child(self.empty.clone()),
                    )
                    .child(
                        div().flex_1().p_4().child(
                            div()
                                .w(px(240.))
                                .p_1()
                                .rounded(theme.radius)
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.popover)
                                .child(self.menu.clone()),
                        ),
                    ),
            )
            .child(
                div()
                    .p_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(opened),
            )
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(820.), px(560.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example::new(window, cx))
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
