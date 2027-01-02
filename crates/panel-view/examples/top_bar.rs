//! The window's top bar on a made-up thread, without a server:
//! `cargo run -p tern-panel-view --example top_bar`.
//!
//! The sidebar button hides the empty sidebar below it, and the panel button
//! puts the panel on the right away or brings it back. While the panel shows,
//! the bar holds its tabs. The Changes button opens or closes its tab, the
//! terminal button only looks pressed, and the buttons in the body swap the
//! thread for a new one, or for a page with a column of its own.

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Theme, TitleBar, h_flex, v_flex};
use gpui_kit::*;
use tern_core::panel::launcher::{self, Place as LauncherPlace, Surface};
use tern_core::panel::{PanelTab, Tabs, ToolLayout, ToolTab};
use tern_panel_view::launcher::{Launcher, Open, Style};
use tern_panel_view::tabs::{self, AddMenu, Face, Strip, TabScroll};
use tern_panel_view::top_bar::{self, Panel, PanelTabs, Place, Project, Sidebar, Tool, Tools};
use tern_ui::Sends;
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
}

/// The names the app takes from the features that own each surface.
fn label(surface: Surface, _: &App) -> &'static str {
    match surface {
        Surface::Browser => "Browser",
        Surface::Terminal => "Terminal",
        Surface::Subagent => "Subagent",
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
        }
    }

    fn bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.shows == Shows::Page {
            return top_bar::over_page(px(SIDEBAR), None, Rc::new(|_| true), cx);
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
                tabs: self.tabs.is_shown().then(|| PanelTabs {
                    width: px(PANEL),
                    strip: self.strip(window, cx),
                    layout_buttons: Some(
                        look::icon_button("example-maximize", Lucide::Maximize, "Maximize")
                            .into_any_element(),
                    ),
                }),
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
                terminal: Tool {
                    tooltip: "Terminal",
                    action: Box::new(ShowTerminal),
                    open: self.terminal,
                    disabled: new_thread,
                },
                changes: Tool {
                    tooltip: "Changes",
                    action: Box::new(ShowChanges),
                    open: self.tabs.is_active(&PanelTab::Tool(ToolTab::Changes)),
                    disabled: false,
                },
            }),
            locked: false,
            may_close: Rc::new(|_| true),
            asks: top_bar::Asks::new(
                self.does(window, cx, |this, top_bar::ToggleSidebar, _| {
                    this.sidebar = !this.sidebar
                }),
                self.does(window, cx, |this, top_bar::ToggleTerminal, _| {
                    this.terminal = !this.terminal
                }),
                self.does(window, cx, |this, top_bar::ToggleChanges, _| {
                    let changes = PanelTab::Tool(ToolTab::Changes);
                    if this.tabs.is_active(&changes) {
                        this.tabs.close(&changes);
                    } else {
                        this.tabs.open(changes, &ToolLayout::default());
                    }
                }),
                self.does(window, cx, |this, top_bar::TogglePanel, _| {
                    this.tabs.toggle_collapsed()
                }),
            ),
        };
        top_bar::top_bar(shown, window, cx)
    }
}

impl Example {
    /// Lets the bar ask for what `run` does.
    fn does<T: 'static>(
        &self,
        window: &Window,
        cx: &Context<Self>,
        run: fn(&mut Self, T, &mut App),
    ) -> Sends<T> {
        Sends::new(
            cx.weak_entity(),
            window.window_handle(),
            move |asked| (run, asked),
            |this: &mut Self, (run, asked), _, cx| {
                run(this, asked, cx);
                cx.notify();
            },
        )
    }

    fn strip(&self, window: &Window, cx: &Context<Self>) -> Strip {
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
        let tabs = self.tabs.tabs().iter();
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
            asks: tabs::Asks::new(
                self.does(window, cx, |this, tab, _| {
                    this.tabs.activate(&tab);
                }),
                self.does(window, cx, |this, tab, _| {
                    this.tabs.close(&tab);
                }),
                self.does(window, cx, |this, open, cx| {
                    this.add_menu_open = open;
                    if open {
                        this.add_menu.update(cx, |menu, _| menu.reset());
                    }
                }),
            ),
        }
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
