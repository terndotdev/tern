//! The window's top bar on a made-up thread, without a server:
//! `cargo run -p tern-panel-view --example top_bar`.
//!
//! The sidebar button hides the empty sidebar below it, and the panel button
//! puts the panel on the right away or brings it back. While the panel shows,
//! the bar holds its tabs. The Changes button opens or closes its tab, the
//! terminal button only looks pressed, and the buttons in the body swap the
//! thread for a new one, or for a page with a column of its own.

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Theme, TitleBar, h_flex, v_flex};
use gpui_kit::*;
use tern_core::panel::launcher::{self, Offer, Place as LauncherPlace, Surface};
use tern_core::panel::{PanelTab, Tabs, ToolLayout, ToolTab};
use tern_panel_view::launcher::{Launcher, Open, Style};
use tern_panel_view::tabs::{self, Face, TabScroll};
use tern_panel_view::top_bar::{self, Host, Panel, Place, Project, Sidebar, Terminal, Tools};
use tern_ui::look::{self, Lucide};
use tern_ui::text;

actions!(top_bar_example, [ShowTerminal, ShowChanges]);

const SIDEBAR: f32 = 240.;
const PANEL: f32 = 400.;

/// What the main view shows.
#[derive(Clone, Copy, PartialEq)]
enum Shows {
    Thread,
    NewThread,
    Page,
}

/// The window's content: the bar over the columns it lines up with.
struct Example {
    shows: Shows,
    sidebar: bool,
    terminal: bool,
    tabs: Tabs,
    scroll: TabScroll,
    add_menu: Entity<Launcher>,
    add_menu_open: bool,
    focus: FocusHandle,
}

/// The names the app takes from the features that own each surface.
fn label(surface: Surface, _: &App) -> &'static str {
    match surface {
        Surface::Browser => "Browser",
        Surface::Terminal => "Terminal",
        Surface::Subagent => "New subagent",
        Surface::MacApp => "Mac app",
        Surface::Tool(ToolTab::Explorer) => "Files",
        Surface::Tool(ToolTab::Search) => "Search",
        Surface::Tool(ToolTab::Changes) => "Changes",
        Surface::Tool(ToolTab::SourceControl) => "Source Control",
        Surface::Tool(ToolTab::PullRequest) => "Pull request",
        Surface::Tool(ToolTab::Device) => "Emulator",
        Surface::Tool(ToolTab::Docker) => "Docker",
    }
}

impl Example {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut tabs = Tabs::default();
        for tool in [ToolTab::Changes, ToolTab::Search] {
            tabs.open(PanelTab::Tool(tool), &ToolLayout::default());
        }
        let add_menu = cx.new(|cx| Launcher::new(Style::Menu, label, cx));
        cx.subscribe(&add_menu, |this, _, Open(surface), cx| {
            this.add_menu_open = false;
            if let Surface::Tool(tool) = *surface {
                this.tabs.open(PanelTab::Tool(tool), &ToolLayout::default());
            }
            cx.notify();
        })
        .detach();
        Self {
            shows: Shows::Thread,
            sidebar: true,
            terminal: false,
            tabs,
            scroll: TabScroll::default(),
            add_menu,
            add_menu_open: false,
            focus: cx.focus_handle(),
        }
    }

    fn bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.shows == Shows::Page {
            return top_bar::over_page::<Self>(px(SIDEBAR), None, cx);
        }
        let new_thread = self.shows == Shows::NewThread;
        let theme = cx.theme();
        let badge = div().rounded_sm().bg(theme.primary);
        let mark = div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("#42");
        let shown = top_bar::TopBar {
            menu: None,
            sidebar: Sidebar {
                width: self.sidebar.then(|| px(SIDEBAR)),
                toggle: "Toggle Sidebar",
                tabs: None,
            },
            place: Place {
                project: Some(Project {
                    name: "tern".into(),
                    badge,
                }),
                title: Some(if new_thread {
                    "New thread".into()
                } else {
                    "Refactor the settings page".into()
                }),
                mark: (!new_thread).then(|| mark.into_any_element()),
                controls: None,
            },
            panel: Panel {
                tabs_width: self.tabs.is_shown().then(|| px(PANEL)),
                at_bottom: false,
                open: self.tabs.is_shown(),
                disabled: self.tabs.is_empty(),
            },
            tools: Some(Tools {
                thread_panel: look::icon_button(
                    "example-thread",
                    Lucide::SquareMenu,
                    "Thread Panel",
                )
                .size(px(top_bar::BAR_BUTTON))
                .into_any_element(),
                terminal: Terminal {
                    tooltip: "Terminal",
                    open: self.terminal,
                    disabled: new_thread,
                },
                changes: "Changes",
            }),
            locked: false,
        };
        top_bar::top_bar(self, shown, window, cx)
    }
}

impl tabs::Host for Example {
    fn panel_tabs(&self) -> &Tabs {
        &self.tabs
    }

    fn activate_tab(&mut self, tab: &PanelTab, cx: &mut Context<Self>) {
        self.tabs.activate(tab);
        cx.notify();
    }

    fn close_tab(&mut self, tab: &PanelTab, cx: &mut Context<Self>) {
        self.tabs.close(tab);
        cx.notify();
    }

    fn tab_scroll(&self) -> TabScroll {
        self.scroll.clone()
    }

    fn tab_face(&self, tab: &PanelTab, cx: &App) -> Face {
        // The example opens tools only.
        let name = match tab {
            PanelTab::Tool(tool) => label(Surface::Tool(*tool), cx),
            _ => "Tab",
        };
        Face {
            label: name.into(),
            pending: false,
            path: None,
            status: None,
            logo: None,
        }
    }

    fn launcher_offers(&self, _: &App) -> Vec<Offer> {
        let place = LauncherPlace {
            thread: true,
            side_chat: false,
            folder: true,
            git_repo: Some(true),
            pull_request: true,
            this_mac: true,
            mac_apps: false,
            browser: false,
        };
        launcher::offers(&place, &ToolLayout::default())
    }

    fn add_menu(&self) -> &Entity<Launcher> {
        &self.add_menu
    }

    fn add_menu_open(&self) -> bool {
        self.add_menu_open
    }

    fn set_add_menu_open(&mut self, open: bool) {
        self.add_menu_open = open;
    }

    fn layout_buttons(&self, _: &mut Context<Self>) -> AnyElement {
        look::icon_button("example-maximize", Lucide::Maximize, "Maximize").into_any_element()
    }

    fn panel_focus(&self) -> &FocusHandle {
        &self.focus
    }
}

impl Host for Example {
    fn terminal_action() -> Box<dyn Action> {
        Box::new(ShowTerminal)
    }

    fn changes_action() -> Box<dyn Action> {
        Box::new(ShowChanges)
    }

    fn may_close(_: &mut App) -> bool {
        true
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar = !self.sidebar;
        cx.notify();
    }

    fn toggle_terminal(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.terminal = !self.terminal;
        cx.notify();
    }

    fn toggle_changes(&mut self, cx: &mut Context<Self>) {
        let changes = PanelTab::Tool(ToolTab::Changes);
        if self.tabs.is_active(&changes) {
            self.tabs.close(&changes);
        } else {
            self.tabs.open(changes, &ToolLayout::default());
        }
        cx.notify();
    }

    fn toggle_right_panel(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.tabs.toggle_collapsed();
        cx.notify();
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bar = self.bar(window, cx);
        let border = cx.theme().border;
        let page = self.shows == Shows::Page;
        let choices = [
            (Shows::Thread, "Thread"),
            (Shows::NewThread, "New thread"),
            (Shows::Page, "Page"),
        ]
        .map(|(shows, name)| {
            Button::new(name)
                .label(name)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.shows = shows;
                    cx.notify();
                }))
        });
        let column = |width: f32| div().h_full().flex_none().w(px(width)).border_color(border);
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(bar)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .children((self.sidebar || page).then(|| column(SIDEBAR).border_r_1()))
                    .child(h_flex().flex_1().justify_center().gap_2().children(choices))
                    .children((self.tabs.is_shown() && !page).then(|| column(PANEL).border_l_1())),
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
            let (x, y) = top_bar::TRAFFIC_LIGHT_POSITION;
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1100.), px(420.)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    traffic_light_position: Some(point(px(x), px(y))),
                    ..TitleBar::title_bar_options()
                }),
                ..TitleBar::window_options()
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
