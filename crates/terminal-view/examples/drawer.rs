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
use tern_terminal_view::surfaces::{self, Host, Side};
use tern_ui::text;

const FOLDER: &str = "/tmp/project";

/// A conversation's place with the thread's terminals below and beside it.
struct Example {
    thread: ThreadId,
    sessions: Sessions,
    views: HashMap<String, Entity<TerminalView>>,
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
                        cx,
                    );
                    let snapshot = tern_terminal::testing::snapshot(thread, id);
                    view.receive(AttachEvent::Snapshot { snapshot }, cx);
                    view
                })
            })
            .clone()
    }

    fn close(&mut self, id: &str, cx: &mut Context<Self>) {
        self.sessions.close(&self.thread, id);
        self.views.remove(id);
        cx.notify();
    }
}

impl Host for Example {
    fn select_terminal(&mut self, id: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.sessions.select(&self.thread, id);
        cx.notify();
    }

    fn close_drawer_terminal(&mut self, id: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.close(id, cx);
    }

    fn new_terminal(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.sessions.open_new(&self.thread);
        cx.notify();
    }

    fn toggle_terminal(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.sessions.toggle(&self.thread);
        cx.notify();
    }

    fn move_terminal_to_panel(&mut self, id: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.sessions.move_to_panel(&self.thread, id);
        cx.notify();
    }

    fn open_terminal_in_panel(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.sessions.open_new_in_panel(&self.thread);
        cx.notify();
    }

    fn move_terminal_to_drawer(&mut self, id: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.sessions.move_to_drawer(&self.thread, id);
        cx.notify();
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
                Some(surfaces::render_drawer(
                    view,
                    &tabs,
                    Some(active),
                    Side::Right,
                    div(),
                    cx,
                ))
            }
            _ => None,
        };
        let panel = self.sessions.panel(&thread).last().cloned().map(|id| {
            let view = self.view(&id, cx);
            surfaces::render_panel(&id, view, FOLDER.into(), Side::Bottom, cx)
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
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx)),
                        ),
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
                let thread = ThreadId("example".into());
                cx.new(|_| Example {
                    sessions: tern_terminal::testing::sessions(&thread),
                    thread,
                    views: HashMap::new(),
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
