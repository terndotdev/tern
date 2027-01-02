//! A thread's terminals on fake shells, without a server:
//! `cargo run -p tern-terminal-view --example drawer`. The drawer below
//! shows the thread's terminals as tabs, and the panel on the right its
//! terminal there. Selecting, closing, starting and moving terminals work
//! on the fake thread; what is typed reaches no server.

use std::collections::HashMap;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_backend::Backend;
use tern_protocol::ids::ThreadId;
use tern_protocol::terminal::AttachEvent;
use tern_terminal::Sessions;
use tern_terminal_view::TerminalView;
use tern_terminal_view::surfaces::{
    self, Asks, CloseInDrawer, Drawer, HideDrawer, PanelTerminal, Select, Side, StartInDrawer,
    StartInPanel, ToDrawer, ToPanel,
};
use tern_ui::Sends;
use tern_ui::text;

const FOLDER: &str = "/tmp/project";

/// A conversation's place with the thread's terminals below and beside it.
struct Example {
    thread: ThreadId,
    sessions: Sessions,
    views: HashMap<String, Entity<TerminalView>>,
    asks: Asks,
}

/// What a control asks for, which `act` does to the example once its click is over.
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

impl Example {
    /// The view of terminal `id`, made on a fake shell the first time it
    /// shows.
    fn view(&mut self, id: &str, cx: &mut Context<Self>) -> Entity<TerminalView> {
        let thread = self.thread.clone();
        self.views
            .entry(id.to_owned())
            .or_insert_with(|| {
                cx.new(|cx| {
                    let mut view = TerminalView::new(
                        thread.clone(),
                        id.to_owned(),
                        FOLDER.into(),
                        None,
                        Backend::unconnected(),
                        None,
                        cx,
                    );
                    let snapshot = tern_terminal::testing::snapshot(thread, id);
                    view.receive(AttachEvent::Snapshot { snapshot }, cx);
                    view
                })
            })
            .clone()
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let thread = ThreadId("example".into());
        Self {
            sessions: tern_terminal::testing::sessions(&thread),
            thread,
            views: HashMap::new(),
            asks: Asks::new(
                asks(Self::select, window, cx),
                asks(Self::close, window, cx),
                asks(Self::start_in_drawer, window, cx),
                asks(Self::hide, window, cx),
                asks(Self::move_to_panel, window, cx),
                asks(Self::start_in_panel, window, cx),
                asks(Self::move_to_drawer, window, cx),
            ),
        }
    }

    fn select(&mut self, Select(id): Select) {
        self.sessions.select(&self.thread, &id);
    }

    fn close(&mut self, CloseInDrawer(id): CloseInDrawer) {
        self.sessions.close(&self.thread, &id);
        self.views.remove(&id);
    }

    fn start_in_drawer(&mut self, _: StartInDrawer) {
        self.sessions.open_new(&self.thread);
    }

    fn hide(&mut self, _: HideDrawer) {
        self.sessions.toggle(&self.thread);
    }

    fn move_to_panel(&mut self, ToPanel(id): ToPanel) {
        self.sessions.move_to_panel(&self.thread, &id);
    }

    fn start_in_panel(&mut self, _: StartInPanel) {
        self.sessions.open_new_in_panel(&self.thread);
    }

    fn move_to_drawer(&mut self, ToDrawer(id): ToDrawer) {
        self.sessions.move_to_drawer(&self.thread, &id);
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let thread = self.thread.clone();
        let drawer = match self.sessions.active(&thread).map(str::to_owned) {
            Some(active) if self.sessions.is_open(&thread) => {
                let view = self.view(&active, cx);
                let tabs: Vec<_> = self
                    .sessions
                    .drawer_tabs(&thread)
                    .into_iter()
                    .cloned()
                    .collect();
                let drawer = Drawer {
                    view,
                    tabs,
                    active: Some(active),
                    tools: Side::Right,
                    dock_buttons: Empty.into_any_element(),
                };
                Some(surfaces::render_drawer(drawer, &self.asks, cx))
            }
            _ => None,
        };
        let panel = self.sessions.panel(&thread).last().cloned().map(|id| {
            let view = self.view(&id, cx);
            let terminal = PanelTerminal {
                id,
                view,
                folder: FOLDER.into(),
                drawer: Side::Bottom,
            };
            surfaces::render_panel(terminal, &self.asks, cx)
        });
        let theme = cx.theme();
        let conversation = v_flex()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .text_color(theme.muted_foreground)
            .child("The conversation")
            .when(drawer.is_none(), |this| {
                this.child(
                    Button::new("show-terminal")
                        .ghost()
                        .label(tern_terminal_view::text::t(cx).toggle_terminal)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sessions.toggle(&this.thread);
                            cx.notify();
                        })),
                )
            });
        h_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(conversation)
                    .children(drawer.map(|drawer| {
                        div()
                            .flex_none()
                            .h(px(300.))
                            .border_t_1()
                            .border_color(theme.border)
                            .child(drawer)
                    })),
            )
            .children(panel.map(|panel| {
                div()
                    .flex_none()
                    .w(px(420.))
                    .h_full()
                    .border_l_1()
                    .border_color(theme.border)
                    .child(panel)
            }))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            tern_terminal_view::terminal_view::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1100.), px(640.)),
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
