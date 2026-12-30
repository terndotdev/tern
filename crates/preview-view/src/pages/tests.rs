use std::sync::Arc;
use std::time::Instant;

use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, Modifiers, MouseButton,
    ParentElement as _, Pixels, Render, RenderImage, Size, Styled as _, TestAppContext,
    VisualTestContext, Window, div, point, px, size,
};
use tern_preview::testing::FakeWebView;
use tern_ui::scroller::{Scroller, ScrollerState};
use tokio::sync::mpsc;

use super::{Host, Live, PICTURES, PageRow, Pages, to_make_room};
use crate::frame::{PageFrame, Picture};

mod settling;
mod waiting;

#[test]
fn the_page_farthest_out_of_view_makes_room() {
    // Coming to row 10 from below: the page far below goes, not the one
    // just below the view.
    let kept = [
        Some((12, false)),
        Some((40, false)),
        Some((11, true)),
        Some((9, false)),
    ];
    assert_eq!(to_make_room(kept, Some(10)), Some(1));
    // Coming to row 40 from above: the page far above goes.
    let kept = [Some((2, false)), Some((30, false)), Some((41, true))];
    assert_eq!(to_make_room(kept, Some(40)), Some(0));
}

#[test]
fn pages_near_the_view_keep_their_web_view() {
    let kept = [Some((3, true)), Some((4, true))];
    assert_eq!(to_make_room(kept, Some(5)), None);
}

#[test]
fn a_page_no_row_shows_goes_first() {
    let kept = [Some((90, false)), None, Some((1, false))];
    assert_eq!(to_make_room(kept, Some(50)), Some(1));
}

/// A view that holds pages.
struct View {
    pages: Pages,
    /// Whether it draws the painter, as the conversation does.
    paints: bool,
}

/// The pages asked for since the last look.
#[derive(Default)]
struct Asked(Vec<String>);

impl gpui_kit::Global for Asked {}

impl Host for View {
    fn pages(&mut self) -> &mut Pages {
        &mut self.pages
    }

    fn fetch_page(attachment: String, cx: &mut Context<Self>) {
        cx.default_global::<Asked>().0.push(attachment);
    }

    fn take_focus(&mut self, _: &mut Window, _: &mut Context<Self>) {}
}

/// Another thread to click, 40px tall, over the pages of this one.
impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let other = div().w_full().h(px(40.)).on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.pages.scroller.update(cx, |scroller, cx| {
                    scroller.splice(0..scroller.item_count(), 0, cx);
                });
                this.pages.set_rows(Vec::new(), cx);
                cx.notify();
            }),
        );
        let view = cx.entity();
        let rows = Scroller::new("pages", self.pages.scroller.clone(), move |at, _, cx| {
            let pages = &view.read(cx).pages;
            let row = &pages.rows[at];
            pages.render_page(&row.attachment, row.height, &view, cx)
        });
        let painter = (self.paints)
            .then(|| self.pages.render_painter(&cx.entity(), cx))
            .flatten();
        div()
            .size_full()
            .child(other)
            .child(rows.w_full().h(px(440.)))
            .children(painter)
    }
}

fn view(cx: &mut TestAppContext) -> Entity<View> {
    cx.new(|cx| View {
        pages: Pages::new(cx.new(|cx| ScrollerState::new(0, cx))),
        paints: false,
    })
}

/// Shows the pages `shown`, a row each, and gives those it asked for.
fn show(view: &Entity<View>, shown: &[&'static str], cx: &mut TestAppContext) -> Vec<String> {
    let rows = shown.iter().enumerate().map(|(at, page)| PageRow {
        at,
        attachment: (*page).into(),
        title: (*page).into(),
        height: 300.,
    });
    let rows: Vec<_> = rows.collect();
    view.update(cx, |view, cx| {
        view.pages.scroller.update(cx, |scroller, cx| {
            scroller.splice(0..scroller.item_count(), rows.len(), cx);
        });
        view.pages.set_rows(rows, cx);
        cx.notify();
    });
    asked(cx)
}

fn asked(cx: &mut TestAppContext) -> Vec<String> {
    let mut asked = cx.update(|cx| std::mem::take(&mut cx.default_global::<Asked>().0));
    asked.sort();
    asked
}

#[gpui_kit::test]
fn a_page_is_asked_for_once_and_again_only_when_the_reader_retries(cx: &mut TestAppContext) {
    let view = view(cx);
    assert_eq!(show(&view, &["one", "two"], cx), ["one", "two"]);
    // Rows that change while it loads, and after it failed, ask for nothing.
    assert!(show(&view, &["one", "two"], cx).is_empty());
    view.update(cx, |view, cx| {
        let taken = view.pages.take_bytes("one", Err("offline".into()), cx);
        assert_eq!(taken, None);
    });
    assert!(show(&view, &["one", "two"], cx).is_empty());
    view.update(cx, |view, cx| view.pages.load_page("one".into(), cx));
    assert_eq!(asked(cx), ["one"]);
}

#[gpui_kit::test]
fn the_bytes_of_what_is_no_page_on_show_are_handed_back(cx: &mut TestAppContext) {
    let view = view(cx);
    show(&view, &["one", "two"], cx);
    // A page whose row went is let go, and asked for anew if it comes back.
    show(&view, &["two"], cx);
    view.update(cx, |view, cx| {
        let bytes = Ok(b"<p>One</p>".to_vec());
        let image = Ok(vec![1, 2, 3]);
        assert_eq!(view.pages.take_bytes("one", bytes.clone(), cx), Some(bytes));
        assert_eq!(
            view.pages.take_bytes("image", image.clone(), cx),
            Some(image)
        );
    });
    assert_eq!(show(&view, &["one", "two"], cx), ["one"]);
}

/// How large the rows draw a page in a window 640px wide.
const PAGE: Size<Pixels> = size(px(616.), px(300.));

/// A window that shows the pages `shown`, the newest at the bottom.
fn window<'a>(
    shown: &[&'static str],
    cx: &'a mut TestAppContext,
) -> (Entity<View>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(|_, cx| View {
        pages: Pages::new(cx.new(|cx| ScrollerState::new(0, cx))),
        paints: false,
    });
    cx.simulate_resize(size(px(640.), px(480.)));
    show(&view, shown, cx);
    view.update(cx, |view, cx| {
        for page in shown {
            let taken = view.pages.take_bytes(page, Ok(b"<p>Page</p>".to_vec()), cx);
            assert_eq!(taken, None);
        }
    });
    cx.run_until_parked();
    (view, cx)
}

/// A window that shows the picture of the page `one`, and that picture.
fn pictured(cx: &mut TestAppContext) -> (Entity<View>, Arc<RenderImage>, &mut VisualTestContext) {
    let (view, cx) = window(&["one"], cx);
    let image = keep_picture(&view, cx);
    assert!(holds(&image, cx));
    (view, image, cx)
}

/// Takes a new picture of the page `one` while the window handles an event.
fn keep_picture(view: &Entity<View>, cx: &mut VisualTestContext) -> Arc<RenderImage> {
    let image = pixels(2, 2);
    keep(view, "one", image.clone(), cx);
    image
}

fn pixels(width: u32, height: u32) -> Arc<RenderImage> {
    let pixels = image::RgbaImage::new(width, height);
    Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]))
}

/// Takes `image` as the picture of `page` while the window handles an event.
fn keep(
    view: &Entity<View>,
    page: &'static str,
    image: Arc<RenderImage>,
    cx: &mut VisualTestContext,
) {
    view.update_in(cx, |view, _, cx| {
        let picture = Picture::test(image, PAGE, cx);
        view.pages.keep_picture(page.into(), picture, cx);
        cx.notify();
    });
    cx.run_until_parked();
}

fn host(web_view: FakeWebView) -> crate::host::Host {
    crate::host::Host {
        web_view: Box::new(web_view),
        page: None,
        #[cfg(any(target_os = "linux", windows))]
        raster: None,
    }
}

/// Gives `page` a web view, which the reader has left and which was asked for
/// a picture. `before` stands in for the page until it is drawn.
fn leave(
    view: &Entity<View>,
    page: &'static str,
    before: Arc<RenderImage>,
    cx: &mut VisualTestContext,
) {
    view.update_in(cx, |view, window, cx| {
        let host = host(FakeWebView::new().0);
        let (_, events) = mpsc::unbounded_channel();
        let before = Picture::test(before, PAGE, cx);
        let frame = cx
            .new(|cx| PageFrame::over(host, events, "".into(), 300., window, cx).stands_in(before));
        view.pages.frames.push(Live {
            page: page.into(),
            _told: cx.subscribe(&frame, |_, _, _, _| {}),
            frame,
            left: Some(Instant::now()),
            picturing: true,
            leaving: None,
        });
        cx.notify();
    });
    cx.run_until_parked();
}

fn scroll_to(view: &Entity<View>, row: usize, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        let scroller = &view.pages.scroller;
        scroller.update(cx, |scroller, cx| scroller.scroll_to_item(row, cx));
        cx.notify();
    });
    cx.run_until_parked();
    // What the frame let go of goes with the next update.
    cx.update(|_, _| {});
}

/// The pages that `have` a picture, or a web view, in the order of their rows.
fn pages_with(
    view: &Entity<View>,
    have: impl Fn(&Pages, &str) -> bool,
    cx: &mut VisualTestContext,
) -> Vec<String> {
    view.read_with(cx, |view, _| {
        let rows = view.pages.rows.iter().map(|row| row.attachment.to_string());
        rows.filter(|page| have(&view.pages, page)).collect()
    })
}

fn has_picture(pages: &Pages, page: &str) -> bool {
    pages.pictures.iter().any(|(id, _)| id.as_ref() == page)
}

fn has_web_view(pages: &Pages, page: &str) -> bool {
    pages.live(page).is_some()
}

/// Whether the window holds `image` in the GPU's memory.
fn holds(image: &RenderImage, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.has_image_atlas_entry(image))
}

#[gpui_kit::test]
fn a_page_is_pictured_once_its_settled_picture_fits_its_row(cx: &mut TestAppContext) {
    let (view, cx) = window(&["one"], cx);
    let shown = |view: &View, cx: &gpui_kit::App| {
        let picture = view.pages.shown_picture("one", cx);
        (picture.is_some(), view.pages.are_pictured(cx))
    };
    assert_eq!(view.read_with(cx, shown), (false, false));
    let why = view.read_with(cx, |view, cx| view.pages.picture_waits_for("one", cx));
    assert!(why.contains("waits to be drawn"), "{why}");
    keep_picture(&view, cx);
    assert_eq!(view.read_with(cx, shown), (true, true));
    // Drawn where its row is: under the other thread, at the bottom.
    let drawn = |view: &View, cx: &gpui_kit::App| {
        let bounds = view.pages.shown_picture("one", cx).unwrap().drawn_at();
        (bounds, view.pages.scroller.read(cx).item_bounds(0))
    };
    let (drawn, row) = view.read_with(cx, drawn);
    assert_eq!(drawn.unwrap().top(), row.unwrap().top() + px(8.));
    // Its scripts still draw it.
    view.update(cx, |view, _| view.pages.unsettled.insert("one".into()));
    assert_eq!(view.read_with(cx, shown), (true, false));
    // It grew: the row shows a placeholder until the page is pictured again.
    view.update(cx, |view, cx| {
        view.pages.unsettled.clear();
        view.pages.page_resized(&"one".into(), 500., cx);
    });
    assert_eq!(view.read_with(cx, shown), (false, false));
}

#[gpui_kit::test]
fn a_click_on_another_thread_frees_the_pictures_of_this_one(cx: &mut TestAppContext) {
    let (_, image, cx) = pictured(cx);
    cx.simulate_click(point(px(20.), px(20.)), Modifiers::none());
    cx.run_until_parked();
    assert!(!holds(&image, cx));
    let left = Arc::downgrade(&image);
    drop(image);
    assert!(left.upgrade().is_none());
}

#[gpui_kit::test]
fn a_new_picture_of_a_page_frees_the_one_before(cx: &mut TestAppContext) {
    let (view, before, cx) = pictured(cx);
    let now = keep_picture(&view, cx);
    assert!(holds(&now, cx));
    assert!(!holds(&before, cx));
    let left = Arc::downgrade(&before);
    drop(before);
    assert!(left.upgrade().is_none());
}

/// Takes a picture of `page` cut into four strips, whose pictures it gives.
fn keep_strips(
    view: &Entity<View>,
    page: &'static str,
    cx: &mut VisualTestContext,
) -> Vec<Arc<RenderImage>> {
    let images = view.update_in(cx, |view, _, cx| {
        let picture = Picture::cut(2, 4_096, PAGE, cx);
        let images = picture.images().to_vec();
        view.pages.keep_picture(page.into(), picture, cx);
        cx.notify();
        images
    });
    cx.run_until_parked();
    images
}

/// Which strips the window holds in the GPU's memory, from the top down.
fn strips_held(strips: &[Arc<RenderImage>], cx: &mut VisualTestContext) -> Vec<usize> {
    let held = |at: &usize| holds(&strips[*at], cx);
    (0..strips.len()).filter(held).collect()
}

#[gpui_kit::test]
fn only_the_strips_of_a_page_in_view_go_into_the_gpu(cx: &mut TestAppContext) {
    let (view, cx) = window(&["one", "two", "three"], cx);
    scroll_to(&view, 0, cx);
    let (one, two) = (keep_strips(&view, "one", cx), keep_strips(&view, "two", cx));
    // The list is 440 tall: all of the first page, and the top of the second.
    assert_eq!(strips_held(&one, cx), [0, 1, 2, 3]);
    assert_eq!(strips_held(&two, cx), [0, 1]);
}

#[gpui_kit::test]
fn a_page_that_scrolls_away_stays_ready_until_it_goes(cx: &mut TestAppContext) {
    let (view, cx) = window(&["one", "two", "three", "four", "five"], cx);
    scroll_to(&view, 0, cx);
    let strips = keep_strips(&view, "one", cx);
    scroll_to(&view, 4, cx);
    // Coming back, it is drawn without a copy.
    assert_eq!(strips_held(&strips, cx), [0, 1, 2, 3]);
    // Pictured anew while it is out of view, as when it has changed.
    let again = keep_strips(&view, "one", cx);
    assert!(strips_held(&strips, cx).is_empty());
    assert!(strips_held(&again, cx).is_empty());
    scroll_to(&view, 0, cx);
    scroll_to(&view, 4, cx);
    assert_eq!(strips_held(&again, cx), [0, 1, 2, 3]);
    // The reader leaves the thread.
    view.update(cx, |view, cx| view.pages.set_rows(Vec::new(), cx));
    cx.run_until_parked();
    assert!(strips_held(&again, cx).is_empty());
}

/// #1738: what pages out of view kept in the GPU's memory once made tern grow
/// with every page the reader scrolled past.
#[gpui_kit::test]
fn a_reader_who_scrolls_past_many_pages_leaves_a_bounded_number_ready(cx: &mut TestAppContext) {
    let pages = [
        "one", "two", "three", "four", "five", "six", "seven", "eight",
    ];
    let (view, cx) = window(&pages, cx);
    let strips: Vec<_> = pages.map(|page| keep_strips(&view, page, cx)).into();
    for row in 0..pages.len() {
        scroll_to(&view, row, cx);
    }
    let held = strips.iter().map(|strips| strips_held(strips, cx).len());
    let held: Vec<_> = held.collect();
    // Twelve strips of 4 MiB out of view, and those of the last two pages in it.
    assert_eq!(held[0], 0, "{held:?}");
    assert!(held.iter().sum::<usize>() <= 12 + 8, "{held:?}");
}

#[gpui_kit::test]
fn the_pictures_farthest_from_the_reader_go_past_the_limit(cx: &mut TestAppContext) {
    let (view, cx) = window(&["one", "two", "three", "four", "five"], cx);
    scroll_to(&view, 0, cx);
    // Two fit, and a third does not.
    let side = 3_400;
    let takes = 4 * side as usize * side as usize;
    assert!(2 * takes < PICTURES && 3 * takes > PICTURES);
    let large = |page, cx: &mut VisualTestContext| {
        keep(&view, page, pixels(side, side), cx);
        pages_with(&view, has_picture, cx)
    };
    large("one", cx);
    assert_eq!(large("three", cx), ["one", "three"]);
    // Kept last, it is farther away than those there are.
    assert_eq!(large("five", cx), ["one", "three"]);
    assert_eq!(large("two", cx), ["one", "two"]);
    // One that went is pictured again only once it is in view.
    let waits = |pages: &Pages, page: &str| pages.crowded.contains(page);
    assert_eq!(pages_with(&view, waits, cx), ["three", "five"]);

    // What a page with a web view holds of itself counts too.
    view.update(cx, |view, _| view.pages.pictures.clear());
    leave(&view, "five", pixels(side, side), cx);
    assert_eq!(large("three", cx), ["three"]);
    assert_eq!(large("one", cx), ["one"]);

    // Those in view stay, whatever they take.
    keep(&view, "one", pixels(2 * side, 2 * side), cx);
    assert_eq!(large("two", cx), ["one", "two"]);
}

#[gpui_kit::test]
fn a_page_out_of_view_gives_its_web_view_back_as_its_picture_comes(cx: &mut TestAppContext) {
    let (view, cx) = window(&["one", "two", "three", "four", "five"], cx);
    scroll_to(&view, 0, cx);
    leave(&view, "one", pixels(2, 2), cx);
    let picture = |view: &Entity<View>, cx: &mut VisualTestContext| {
        let image = pixels(2, 2);
        let taken = image.clone();
        view.update_in(cx, |view, _, cx| {
            let picture = Picture::test(taken, PAGE, cx);
            view.pages.live_pictured("one", Some(picture), cx);
        });
        image
    };

    // In view, the web view stays until the picture was drawn over it.
    picture(&view, cx);
    let leaves =
        |pages: &Pages, page: &str| (pages.live(page)).is_some_and(|live| live.leaving.is_some());
    assert_eq!(pages_with(&view, leaves, cx), ["one"]);
    view.update(cx, |view, _| view.pages.frames.clear());

    // Out of view, nothing would draw it.
    leave(&view, "one", pixels(2, 2), cx);
    scroll_to(&view, 4, cx);
    let image = picture(&view, cx);
    assert!(pages_with(&view, has_web_view, cx).is_empty());
    assert_eq!(pages_with(&view, has_picture, cx), ["one"]);
    cx.run_until_parked();
    assert!(!holds(&image, cx));

    // While the reader scrolls no web view goes, and it goes once they rest.
    leave(&view, "one", pixels(2, 2), cx);
    view.update(cx, |view, cx| {
        view.pages.resting = Some(cx.spawn(async |_, _| {}));
    });
    picture(&view, cx);
    assert_eq!(pages_with(&view, has_web_view, cx), ["one"]);
    view.update_in(cx, |view, window, cx| {
        view.pages.resting = None;
        view.pages.leave_pages(window, cx);
    });
    assert!(pages_with(&view, has_web_view, cx).is_empty());
}
