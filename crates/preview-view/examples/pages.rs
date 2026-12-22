//! The pages agents show in a conversation, with no thread:
//! `cargo run -p tern-preview-view --example pages`.
//!
//! Each page loads a moment after it is asked for and shows as a picture that
//! scrolls with the rest. One the pointer rests on, or a click, gets a web
//! view of its own, with a button that shows it over the whole window, and
//! goes back to a picture once the pointer has left it. The second page is
//! too tall to picture, so it keeps its web view, and the third fails the
//! first time, so Try again loads it. A web view needs macOS or Linux.
//! `TERN_EXAMPLE_ORIGIN=<x>,<y>` opens it there, in screen points.

use std::collections::HashSet;
use std::time::Duration;

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_preview_view::pages::{Host, PageRow, Pages};
use tern_ui::scroller::{Scroller, ScrollerState};
use tern_ui::text;

/// How long a page takes to load.
const LOADS: Duration = Duration::from_millis(600);

/// The pages by the attachment that holds each: its title and its HTML.
const PAGES: [(&str, &str, &str); 4] = [
    ("stacks", "Stacks", include_str!("pages/stacks.html")),
    (
        "tall",
        "A tall page",
        "<body style='height:4600px'><h2>Too tall to picture</h2><p>It keeps its web view.</p></body>",
    ),
    (
        "retried",
        "A page that failed",
        "<body style='height:160px'><h2>Loaded the second time</h2></body>",
    ),
    (
        "link",
        "A page with a link",
        "<body style='height:200px'><h2>With a link</h2><a href='https://example.com/'>example.com</a></body>",
    ),
];

/// A row of the conversation: what is said, or a page.
#[derive(Clone)]
enum Row {
    Said(&'static str),
    Page(PageRow),
}

struct Example {
    rows: Vec<Row>,
    pages: Pages,
    scroller: Entity<ScrollerState>,
    /// The pages that failed once already.
    failed: HashSet<String>,
    focus: FocusHandle,
    _scrolling: Subscription,
}

impl Example {
    fn new(cx: &mut Context<Self>) -> Self {
        let rows: Vec<Row> = PAGES
            .iter()
            .enumerate()
            .flat_map(|(index, (attachment, title, _))| {
                [
                    Row::Said("Here is the page you asked for."),
                    Row::Page(PageRow {
                        at: index * 2 + 1,
                        attachment: (*attachment).into(),
                        title: (*title).into(),
                        height: 300.,
                    }),
                ]
            })
            .chain([Row::Said("That was the last of them.")])
            .collect();
        let scroller = cx.new(|cx| ScrollerState::new(rows.len(), cx));
        let scrolling = cx.observe(&scroller, |this, _, cx| {
            this.pages.scrolled(cx);
            cx.notify();
        });
        let mut pages = Pages::new(scroller.clone());
        let shown = rows.iter().filter_map(|row| match row {
            Row::Page(page) => Some(page.clone()),
            Row::Said(_) => None,
        });
        pages.set_rows(shown.collect(), cx);
        Self {
            rows,
            pages,
            scroller,
            failed: HashSet::new(),
            focus: cx.focus_handle(),
            _scrolling: scrolling,
        }
    }

    /// What a server would answer for the page `attachment` holds.
    fn load(&mut self, attachment: &str) -> Result<Vec<u8>, String> {
        if attachment == "retried" && self.failed.insert(attachment.to_owned()) {
            return Err("The example fails it once.".to_owned());
        }
        PAGES
            .iter()
            .find(|(id, ..)| *id == attachment)
            .map(|(_, _, html)| html.as_bytes().to_vec())
            .ok_or_else(|| format!("There is no page {attachment}."))
    }
}

impl Host for Example {
    fn pages(&mut self) -> &mut Pages {
        &mut self.pages
    }

    fn fetch_page(attachment: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LOADS).await;
            // This only fails once the window closed.
            let _ = this.update(cx, |this, cx| {
                let result = this.load(&attachment);
                this.pages.take_bytes(&attachment, result, cx);
            });
        })
        .detach();
    }

    fn take_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let rows = self.rows.clone();
        let view = this.downgrade();
        let list = Scroller::new(
            "conversation",
            self.scroller.clone(),
            move |index, _, cx| match &rows[index] {
                Row::Said(words) => div().px_4().py_6().child(*words).into_any_element(),
                Row::Page(page) => view
                    .upgrade()
                    .map(|view| {
                        let pages = &view.read(cx).pages;
                        pages.render_page(&page.attachment, &page.title, page.height, &view, cx)
                    })
                    .unwrap_or_else(|| Empty.into_any_element()),
            },
        )
        .size_full();
        let theme = cx.theme();
        div()
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(list)
            .children(self.pages.render_painter(&this, cx))
            .children(
                self.pages
                    .viewer()
                    .map(|viewer| deferred(viewer).with_priority(1)),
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
            tern_preview_view::panel::init(cx);
            tern_preview_view::frame::viewer::init(cx);
            let size = size(px(760.), px(720.));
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
