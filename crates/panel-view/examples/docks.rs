//! The tool panel and the terminal drawer docked around a conversation, on
//! made-up panes, without a server:
//! `cargo run -p tern-panel-view --example docks`.
//!
//! Drag the edge of a pane to resize it, and double-click the edge to go
//! back to its default size. The buttons in a pane's header dock it at the
//! right or the bottom, and maximize or restore it. Make the window narrow
//! and both go to the bottom until there is room again.

use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_panel_view::docks::{self, DockResize, Docks, LayoutChange, Shown};
use tern_panel_view::placement::sizes::SizedBy;
use tern_panel_view::placement::{PanelLayouts, PanelMode, Surface};
use tern_ui::Sends;
use tern_ui::look;
use tern_ui::resize::on_release;
use tern_ui::text;

/// The window's content, with the layout the app keeps in its settings.
struct Example {
    docks: Docks,
    layouts: PanelLayouts,
}

impl Example {
    fn new() -> Self {
        let mut layouts = PanelLayouts::default();
        layouts.set_mode(Surface::Tools, PanelMode::Expanded);
        layouts.set_mode(Surface::Terminal, PanelMode::Expanded);
        Self {
            docks: Docks::default(),
            layouts,
        }
    }

    /// A pane named `name`, with the buttons that place and size it.
    fn pane(
        &self,
        name: &'static str,
        surface: Surface,
        change: &Sends<LayoutChange>,
        cx: &App,
    ) -> AnyElement {
        let change = change.clone();
        let buttons = docks::layout_buttons(&self.docks, self.layouts, surface, change, cx);
        v_flex()
            .size_full()
            .child(
                look::panel_header(cx)
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(name))
                    .child(buttons),
            )
            .child(middle(name, cx))
            .into_any_element()
    }
}

/// `words` in the middle of the space there is.
fn middle(words: &'static str, cx: &App) -> AnyElement {
    h_flex()
        .size_full()
        .justify_center()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(words)
        .into_any_element()
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = Shown {
            tools: true,
            terminal: true,
            page: None,
            sized_by: SizedBy::default(),
        };
        let layout = self.docks.arrange(shown, 0., self.layouts, window, cx);
        let change = Sends::new(
            cx.weak_entity(),
            window.window_handle(),
            |change| change,
            |this: &mut Self, change: LayoutChange, _, cx| {
                this.docks.let_go();
                change.apply(&mut this.layouts);
                cx.notify();
            },
        );
        let tools = self.pane("Tool panel", Surface::Tools, &change, cx);
        let terminal = self.pane("Terminal", Surface::Terminal, &change, cx);
        let conversation = middle("Conversation", cx);
        let main = docks::compose(
            &self.docks,
            layout,
            Some(conversation),
            Some(tools),
            Some(terminal),
            &change,
            cx,
        );
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            // The room the window's top bar takes in tern.
            .pt(px(look::TOP_BAR_HEIGHT))
            .child(on_release(cx.listener(
                |this, drag: &DockResize, window, cx| {
                    let at = window.mouse_position();
                    if let Some(change) = this.docks.release(drag, at, &SizedBy::default()) {
                        change.apply(&mut this.layouts);
                    }
                    cx.notify();
                },
            )))
            .child(div().flex_1().min_h_0().child(main))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DockResize>, _, cx| {
                    let at = event.event.position;
                    if this.docks.drag(event.drag(cx), at, &SizedBy::default()) {
                        cx.notify();
                    }
                }),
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
                    size(px(1100.), px(700.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|_| Example::new())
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
