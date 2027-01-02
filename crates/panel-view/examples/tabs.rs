//! The panel's tab strip on made-up tabs, without a server:
//! `cargo run -p tern-panel-view --example tabs`.
//!
//! The header row over the panel holds a file with edits not saved, a Files
//! tab showing a file, a terminal, a browser tab, the Changes tab and the
//! device tab, then the "+" with what the panel can still add, and a layout
//! button. Click a tab to bring it forward, hover one and click its ×
//! to close it, or open the "+" and pick a surface to add it; the body says
//! which tab shows. Click the body and press Cmd-W (Ctrl-W on Linux) to
//! close the tab that shows.

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_core::Unique;
use tern_core::panel::launcher::{self, Place, Surface};
use tern_core::panel::{PanelTab, Tabs, ToolLayout, ToolTab};
use tern_panel_view::launcher::{Launcher, Open, Style};
use tern_panel_view::tabs::{self, AddMenu, Asks, ClosePanelTab, Face, Strip, TabScroll};
use tern_ui::Sends;
use tern_ui::look::{self, Lucide};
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

/// The window's content: the panel with its header over a body that says
/// which tab shows.
struct Example {
    tabs: Tabs,
    scroll: TabScroll,
    add_menu: Entity<Launcher>,
    add_menu_open: bool,
    focus: FocusHandle,
}

impl Example {
    fn new(cx: &mut Context<Self>) -> Self {
        let layout = ToolLayout::default();
        let mut tabs = Tabs::default();
        let files = PanelTab::Files(Unique::fresh());
        for tab in [
            PanelTab::File("src/main.rs".to_owned()),
            files.clone(),
            PanelTab::Terminal("terminal-1".to_owned()),
            PanelTab::Preview(Unique::fresh()),
            PanelTab::Tool(ToolTab::Changes),
            PanelTab::Device {
                host: "local".to_owned(),
                id: "phone".to_owned(),
            },
        ] {
            tabs.open(tab, &layout);
        }
        tabs.activate(&files);
        let add_menu = cx.new(|cx| Launcher::new(Style::Menu, label, cx));
        cx.subscribe(&add_menu, |this, _, Open(surface), cx| {
            this.add_menu_open = false;
            let tab = match *surface {
                Surface::Browser => PanelTab::Preview(Unique::fresh()),
                Surface::Terminal => PanelTab::Terminal("terminal-2".to_owned()),
                Surface::Subagent => PanelTab::NewSubagent,
                Surface::Tool(tool) => PanelTab::Tool(tool),
                Surface::MacApp => PanelTab::MacApp,
            };
            this.tabs.open(tab, &ToolLayout::default());
            cx.notify();
        })
        .detach();
        Self {
            tabs,
            scroll: TabScroll::default(),
            add_menu,
            add_menu_open: false,
            focus: cx.focus_handle(),
        }
    }
}

impl Example {
    /// The strip, whose clicks do at once what they ask.
    fn strip(&self, window: &Window, cx: &mut Context<Self>) -> Strip {
        let tabs = self.tabs.tabs().iter();
        let place = Place {
            thread: true,
            side_chat: false,
            folder: true,
            git_repo: Some(true),
            pull_request: false,
            this_mac: true,
            mac_apps: cfg!(target_os = "macos"),
            browser: true,
        };
        let (this, window) = (cx.weak_entity(), window.window_handle());
        let turn = Sends::new(
            this.clone(),
            window,
            |tab| tab,
            |this: &mut Self, tab, _, cx| {
                this.tabs.activate(&tab);
                cx.notify();
            },
        );
        let close = Sends::new(
            this.clone(),
            window,
            |tab| tab,
            |this: &mut Self, tab, _, cx| {
                this.tabs.close(&tab);
                cx.notify();
            },
        );
        let open_menu = Sends::new(
            this,
            window,
            |open| open,
            |this: &mut Self, open, _, cx| {
                this.add_menu_open = open;
                if open {
                    this.add_menu.update(cx, |menu, _| menu.reset());
                }
                cx.notify();
            },
        );
        Strip {
            tabs: tabs
                .map(|tab| (tab.clone(), self.tab_face(tab, cx)))
                .collect(),
            active: self.tabs.active().cloned(),
            scroll: self.scroll.clone(),
            add: AddMenu {
                offers: launcher::offers(&place, &ToolLayout::default()),
                launcher: self.add_menu.clone(),
                open: self.add_menu_open,
            },
            asks: Asks::new(turn, close, open_menu),
        }
    }

    fn tab_face(&self, tab: &PanelTab, cx: &App) -> Face {
        let (label, pending, path) = match tab {
            PanelTab::File(path) => ("main.rs".to_owned(), true, Some(path.clone())),
            PanelTab::Files(_) => ("lib.rs".to_owned(), false, Some("src/lib.rs".to_owned())),
            PanelTab::Terminal(id) => (
                format!("Terminal {}", id.trim_start_matches("terminal-")),
                false,
                None,
            ),
            PanelTab::Preview(_) => {
                let at = self.tabs.tabs().iter().position(|open| open == tab);
                (format!("localhost:{}", 3000 + at.unwrap_or(0)), false, None)
            }
            PanelTab::Tool(ToolTab::Changes) => ("Changes".to_owned(), false, None),
            PanelTab::Device { .. } => ("iPhone 17".to_owned(), false, None),
            PanelTab::DeviceTools => ("iPhone 17".to_owned(), false, None),
            PanelTab::Tool(tool) => (label(Surface::Tool(*tool), cx).to_owned(), false, None),
            PanelTab::MacApp => (label(Surface::MacApp, cx).to_owned(), false, None),
            PanelTab::SideChat(_) => ("Side chat".to_owned(), false, None),
            PanelTab::Subagent(_) => ("Inspect the tests".to_owned(), false, None),
            PanelTab::NewSubagent => (label(Surface::Subagent, cx).to_owned(), false, None),
        };
        Face {
            label: label.into(),
            pending,
            path: path.map(Into::into),
            status: matches!(tab, PanelTab::Subagent(_)).then(|| "Running".into()),
            logo: None,
        }
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let shows = match self.tabs.active() {
            Some(tab) => format!("Shows {tab:?}"),
            None => "No tab shows".to_owned(),
        };
        let body = div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(shows)
            .into_any_element();
        let buttons = look::icon_button("example-maximize", Lucide::Maximize, "Maximize");
        let header = (self.strip(window, cx), buttons.into_any_element());
        let panel = tabs::with_header(Some(header), &self.focus, body, cx);
        div()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &ClosePanelTab, _, cx| {
                if let Some(tab) = this.tabs.active().cloned() {
                    this.tabs.close(&tab);
                    cx.notify();
                }
            }))
            .child(panel)
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let close = if cfg!(target_os = "linux") {
                "ctrl-w"
            } else {
                "cmd-w"
            };
            cx.bind_keys([KeyBinding::new(close, ClosePanelTab, Some(tabs::CONTEXT))]);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(560.), px(360.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(Example::new)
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
