//! An agent's page among text that scrolls, as in a conversation:
//! `cargo run -p tern-preview-view --example page -- [file] [height]`. It
//! shows the HTML file, `examples/pages/stacks.html` without one, said to be
//! `height` CSS pixels tall, 600 without one, until the page measures itself.
//! The frame should be as tall as the page at any width of the window, and the
//! page should never scroll inside itself. `TERN_EXAMPLE_ORIGIN=<x>,<y>` opens
//! it there, in screen points.

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::*;
use tern_preview_view::frame::{FrameEvent, PageFrame};
use tern_preview_view::host::Shows;
use tern_preview_view::placeholder::Placeholder;
use tern_ui::text;

struct Example {
    frame: Entity<PageFrame>,
    scroll: ScrollHandle,
    _frame: Subscription,
}

impl Example {
    fn new(html: Rc<str>, height: f32, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let frame = cx.new(|cx| PageFrame::new(html, height, Shows::Conversation, window, cx));
        let told = cx.subscribe(&frame, |this, frame, event: &FrameEvent, cx| match event {
            FrameEvent::Wheel(by) => {
                let offset = this.scroll.offset();
                let lowest = -this.scroll.max_offset().y;
                let y = (offset.y + *by).clamp(lowest, px(0.));
                this.scroll.set_offset(point(offset.x, y));
                cx.notify();
            }
            FrameEvent::Resized => {
                println!("The page is {} pixels tall.", frame.read(cx).page_height());
                cx.notify();
            }
            FrameEvent::Open(url) => println!("open {url}"),
            FrameEvent::Pictured(_) | FrameEvent::Expand => {}
        });
        Self {
            frame,
            scroll: ScrollHandle::new(),
            _frame: told,
        }
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let words = |text: &'static str| div().px_4().py_6().child(text);
        let waits = Placeholder::new("page").outlined();
        let waits = PageFrame::placeholder(&self.frame, waits, cx);
        let page = div().relative().child(self.frame.clone()).children(waits);
        div()
            .id("conversation")
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                v_flex()
                    .w_full()
                    .child(words("Above the page. Scroll down past it."))
                    .child(div().w_full().px_1().child(page))
                    .child(words(
                        "Under the page. Nothing of it should be cut off above.",
                    )),
            )
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let file = args.next().map_or_else(
        || concat!(env!("CARGO_MANIFEST_DIR"), "/examples/pages/stacks.html").into(),
        std::path::PathBuf::from,
    );
    let height = args
        .next()
        .and_then(|height| height.parse().ok())
        .unwrap_or(600.);
    let html: Rc<str> = match std::fs::read_to_string(&file) {
        Ok(html) => html.into(),
        Err(error) => {
            eprintln!("Could not read {}: {error}", file.display());
            std::process::exit(1);
        }
    };
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            tern_preview_view::panel::init(cx);
            let size = size(px(720.), px(800.));
            let origin = std::env::var("TERN_EXAMPLE_ORIGIN")
                .ok()
                .and_then(|origin| {
                    let (x, y) = origin.split_once(',')?;
                    Some(point(
                        px(x.trim().parse().ok()?),
                        px(y.trim().parse().ok()?),
                    ))
                });
            let bounds = match origin {
                Some(origin) => Bounds::new(origin, size),
                None => Bounds::centered(None, size, cx),
            };
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example::new(html.clone(), height, window, cx))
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
