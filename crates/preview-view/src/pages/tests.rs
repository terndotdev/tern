use std::sync::Arc;
use std::time::Instant;

use gpui_kit::{
    AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    Modifiers, MouseButton, ParentElement as _, Pixels, Render, RenderImage, Size, Styled as _,
    Subscription, TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use tern_preview::testing::FakeWebView;
use tern_ui::Sends;
use tern_ui::scroller::{Scroller, ScrollerState};
use tokio::sync::mpsc;

use super::{Live, PICTURES, PageRow, Pages, to_make_room};
use crate::frame::viewer::ViewerEvent;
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

/// A conversation that shows `pages`.
struct View {
    pages: Entity<Pages>,
    _redraws: Subscription,
}

/// Has it draw the painter, as the conversation does.
struct Paints;

impl gpui_kit::Global for Paints {}

/// The pages asked for since the last look.
#[derive(Default)]
struct Asked(Vec<String>);

impl gpui_kit::Global for Asked {}

/// Another thread to click, 40px tall, over the pages of this one.
impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let other = div().w_full().h(px(40.)).on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.pages.update(cx, |pages, cx| {
                    pages.scroller.update(cx, |scroller, cx| {
                        scroller.splice(0..scroller.item_count(), 0, cx);
                    });
                    pages.set_rows(Vec::new(), cx);
                    cx.notify();
                });
            }),
        );
        let scroller = self.pages.read(cx).scroller.clone();
        let pages = self.pages.clone();
        let rows = Scroller::new("pages", scroller, move |at, _, cx| {
            let row = &pages.read(cx).rows[at];
            Pages::render_page(&pages, &row.attachment, row.height, cx)
        });
        let painter = cx
            .has_global::<Paints>()
            .then(|| Pages::render_painter(&self.pages, cx))
            .flatten();
        div()
            .size_full()
            .child(other)
            .child(rows.w_full().h(px(440.)))
            .children(painter)
    }
}

/// A window with no page yet.
fn empty(cx: &mut TestAppContext) -> (Entity<Pages>, &mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let fetch = Sends::new(
            cx.weak_entity(),
            window.window_handle(),
            |page| page,
            |_: &mut View, page, _, cx| cx.default_global::<Asked>().0.push(page),
        );
        let (scroller, home) = (cx.new(|cx| ScrollerState::new(0, cx)), cx.focus_handle());
        let pages = cx.new(|_| Pages::new(scroller, fetch, home));
        View {
            _redraws: cx.observe(&pages, |_, _, cx| cx.notify()),
            pages,
        }
    });
    let pages = view.read_with(cx, |view, _| view.pages.clone());
    (pages, cx)
}

/// Shows the pages `shown`, a row each, and gives those it asked for.
fn show(pages: &Entity<Pages>, shown: &[&'static str], cx: &mut TestAppContext) -> Vec<String> {
    let rows = shown.iter().enumerate().map(|(at, page)| PageRow {
        at,
        attachment: (*page).into(),
        title: (*page).into(),
        height: 300.,
    });
    let rows: Vec<_> = rows.collect();
    pages.update(cx, |pages, cx| {
        pages.scroller.update(cx, |scroller, cx| {
            scroller.splice(0..scroller.item_count(), rows.len(), cx);
        });
        pages.set_rows(rows, cx);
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
    let (pages, cx) = empty(cx);
    assert_eq!(show(&pages, &["one", "two"], cx), ["one", "two"]);
    // Rows that change while it loads, and after it failed, ask for nothing.
    assert!(show(&pages, &["one", "two"], cx).is_empty());
    pages.update(cx, |pages, cx| {
        let taken = pages.take_bytes("one", Err("offline".into()), cx);
        assert_eq!(taken, None);
    });
    assert!(show(&pages, &["one", "two"], cx).is_empty());
    pages.update(cx, |pages, cx| pages.load_page("one".into(), cx));
    assert_eq!(asked(cx), ["one"]);
}

#[gpui_kit::test]
fn the_bytes_of_what_is_no_page_on_show_are_handed_back(cx: &mut TestAppContext) {
    let (pages, cx) = empty(cx);
    show(&pages, &["one", "two"], cx);
    // A page whose row went is let go, and asked for anew if it comes back.
    show(&pages, &["two"], cx);
    pages.update(cx, |pages, cx| {
        let bytes = Ok(b"<p>One</p>".to_vec());
        let image = Ok(vec![1, 2, 3]);
        assert_eq!(pages.take_bytes("one", bytes.clone(), cx), Some(bytes));
        assert_eq!(pages.take_bytes("image", image.clone(), cx), Some(image));
    });
    assert_eq!(show(&pages, &["one", "two"], cx), ["one"]);
}

/// How large the rows draw a page in a window 640px wide.
const PAGE: Size<Pixels> = size(px(616.), px(300.));

/// A window that shows the pages `shown`, the newest at the bottom.
fn window<'a>(
    shown: &[&'static str],
    cx: &'a mut TestAppContext,
) -> (Entity<Pages>, &'a mut VisualTestContext) {
    let (pages, cx) = empty(cx);
    cx.simulate_resize(size(px(640.), px(480.)));
    show(&pages, shown, cx);
    pages.update(cx, |pages, cx| {
        for page in shown {
            let taken = pages.take_bytes(page, Ok(b"<p>Page</p>".to_vec()), cx);
            assert_eq!(taken, None);
        }
    });
    cx.run_until_parked();
    (pages, cx)
}

/// A window that shows the picture of the page `one`, and that picture.
fn pictured(cx: &mut TestAppContext) -> (Entity<Pages>, Arc<RenderImage>, &mut VisualTestContext) {
    let (pages, cx) = window(&["one"], cx);
    let image = keep_picture(&pages, cx);
    assert!(holds(&image, cx));
    (pages, image, cx)
}

/// Takes a new picture of the page `one` while the window handles an event.
fn keep_picture(pages: &Entity<Pages>, cx: &mut VisualTestContext) -> Arc<RenderImage> {
    let image = pixels(2, 2);
    keep(pages, "one", image.clone(), cx);
    image
}

fn pixels(width: u32, height: u32) -> Arc<RenderImage> {
    let pixels = image::RgbaImage::new(width, height);
    Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]))
}

/// Takes `image` as the picture of `page` while the window handles an event.
fn keep(
    pages: &Entity<Pages>,
    page: &'static str,
    image: Arc<RenderImage>,
    cx: &mut VisualTestContext,
) {
    pages.update_in(cx, |pages, _, cx| {
        let picture = Picture::test(image, PAGE, cx);
        pages.keep_picture(page.into(), picture, cx);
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
    pages: &Entity<Pages>,
    page: &'static str,
    before: Arc<RenderImage>,
    cx: &mut VisualTestContext,
) {
    pages.update_in(cx, |pages, window, cx| {
        let host = host(FakeWebView::new().0);
        let (_, events) = mpsc::unbounded_channel();
        let before = Picture::test(before, PAGE, cx);
        let frame = cx
            .new(|cx| PageFrame::over(host, events, "".into(), 300., window, cx).stands_in(before));
        pages.frames.push(Live {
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

fn scroll_to(pages: &Entity<Pages>, row: usize, cx: &mut VisualTestContext) {
    pages.update(cx, |pages, cx| {
        let scroller = &pages.scroller;
        scroller.update(cx, |scroller, cx| scroller.scroll_to_item(row, cx));
        cx.notify();
    });
    cx.run_until_parked();
    // What the frame let go of goes with the next update.
    cx.update(|_, _| {});
}

/// The pages that `have` a picture, or a web view, in the order of their rows.
fn pages_with(
    pages: &Entity<Pages>,
    have: impl Fn(&Pages, &str) -> bool,
    cx: &mut VisualTestContext,
) -> Vec<String> {
    pages.read_with(cx, |pages, _| {
        let rows = pages.rows.iter().map(|row| row.attachment.to_string());
        rows.filter(|page| have(pages, page)).collect()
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
    let (pages, cx) = window(&["one"], cx);
    let shown = |pages: &Pages, cx: &gpui_kit::App| {
        let picture = pages.shown_picture("one", cx);
        (picture.is_some(), pages.are_pictured(cx))
    };
    assert_eq!(pages.read_with(cx, shown), (false, false));
    let why = pages.read_with(cx, |pages, cx| pages.picture_waits_for("one", cx));
    assert!(why.contains("waits to be drawn"), "{why}");
    keep_picture(&pages, cx);
    assert_eq!(pages.read_with(cx, shown), (true, true));
    // Drawn where its row is: under the other thread, at the bottom.
    let drawn = |pages: &Pages, cx: &gpui_kit::App| {
        let bounds = pages.shown_picture("one", cx).unwrap().drawn_at();
        (bounds, pages.scroller.read(cx).item_bounds(0))
    };
    let (drawn, row) = pages.read_with(cx, drawn);
    assert_eq!(drawn.unwrap().top(), row.unwrap().top() + px(8.));
    // Its scripts still draw it.
    pages.update(cx, |pages, _| pages.unsettled.insert("one".into()));
    assert_eq!(pages.read_with(cx, shown), (true, false));
    // It grew: the row shows a placeholder until the page is pictured again.
    pages.update(cx, |pages, cx| {
        pages.unsettled.clear();
        pages.page_resized(&"one".into(), 500., cx);
    });
    assert_eq!(pages.read_with(cx, shown), (false, false));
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
    let (pages, before, cx) = pictured(cx);
    let now = keep_picture(&pages, cx);
    assert!(holds(&now, cx));
    assert!(!holds(&before, cx));
    let left = Arc::downgrade(&before);
    drop(before);
    assert!(left.upgrade().is_none());
}

/// Takes a picture of `page` cut into four strips, whose pictures it gives.
fn keep_strips(
    pages: &Entity<Pages>,
    page: &'static str,
    cx: &mut VisualTestContext,
) -> Vec<Arc<RenderImage>> {
    let images = pages.update_in(cx, |pages, _, cx| {
        let picture = Picture::cut(2, 4_096, PAGE, cx);
        let images = picture.images().to_vec();
        pages.keep_picture(page.into(), picture, cx);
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
    let (pages, cx) = window(&["one", "two", "three"], cx);
    scroll_to(&pages, 0, cx);
    let (one, two) = (
        keep_strips(&pages, "one", cx),
        keep_strips(&pages, "two", cx),
    );
    // The list is 440 tall: all of the first page, and the top of the second.
    assert_eq!(strips_held(&one, cx), [0, 1, 2, 3]);
    assert_eq!(strips_held(&two, cx), [0, 1]);
}

#[gpui_kit::test]
fn a_page_that_scrolls_away_stays_ready_until_it_goes(cx: &mut TestAppContext) {
    let (pages, cx) = window(&["one", "two", "three", "four", "five"], cx);
    scroll_to(&pages, 0, cx);
    let strips = keep_strips(&pages, "one", cx);
    scroll_to(&pages, 4, cx);
    // Coming back, it is drawn without a copy.
    assert_eq!(strips_held(&strips, cx), [0, 1, 2, 3]);
    // Pictured anew while it is out of view, as when it has changed.
    let again = keep_strips(&pages, "one", cx);
    assert!(strips_held(&strips, cx).is_empty());
    assert!(strips_held(&again, cx).is_empty());
    scroll_to(&pages, 0, cx);
    scroll_to(&pages, 4, cx);
    assert_eq!(strips_held(&again, cx), [0, 1, 2, 3]);
    // The reader leaves the thread.
    pages.update(cx, |pages, cx| pages.set_rows(Vec::new(), cx));
    cx.run_until_parked();
    assert!(strips_held(&again, cx).is_empty());
}

/// #1738: what pages out of view kept in the GPU's memory once made tern grow
/// with every page the reader scrolled past.
#[gpui_kit::test]
fn a_reader_who_scrolls_past_many_pages_leaves_a_bounded_number_ready(cx: &mut TestAppContext) {
    let names = [
        "one", "two", "three", "four", "five", "six", "seven", "eight",
    ];
    let (pages, cx) = window(&names, cx);
    let strips: Vec<_> = names.map(|page| keep_strips(&pages, page, cx)).into();
    for row in 0..names.len() {
        scroll_to(&pages, row, cx);
    }
    let held = strips.iter().map(|strips| strips_held(strips, cx).len());
    let held: Vec<_> = held.collect();
    // Twelve strips of 4 MiB out of view, and those of the last two pages in it.
    assert_eq!(held[0], 0, "{held:?}");
    assert!(held.iter().sum::<usize>() <= 12 + 8, "{held:?}");
}

#[gpui_kit::test]
fn the_pictures_farthest_from_the_reader_go_past_the_limit(cx: &mut TestAppContext) {
    let (pages, cx) = window(&["one", "two", "three", "four", "five"], cx);
    scroll_to(&pages, 0, cx);
    // Two fit, and a third does not.
    let side = 3_400;
    let takes = 4 * side as usize * side as usize;
    assert!(2 * takes < PICTURES && 3 * takes > PICTURES);
    let large = |page, cx: &mut VisualTestContext| {
        keep(&pages, page, pixels(side, side), cx);
        pages_with(&pages, has_picture, cx)
    };
    large("one", cx);
    assert_eq!(large("three", cx), ["one", "three"]);
    // Kept last, it is farther away than those there are.
    assert_eq!(large("five", cx), ["one", "three"]);
    assert_eq!(large("two", cx), ["one", "two"]);
    // One that went is pictured again only once it is in view.
    let waits = |pages: &Pages, page: &str| pages.crowded.contains(page);
    assert_eq!(pages_with(&pages, waits, cx), ["three", "five"]);

    // What a page with a web view holds of itself counts too.
    pages.update(cx, |pages, _| pages.pictures.clear());
    leave(&pages, "five", pixels(side, side), cx);
    assert_eq!(large("three", cx), ["three"]);
    assert_eq!(large("one", cx), ["one"]);

    // Those in view stay, whatever they take.
    keep(&pages, "one", pixels(2 * side, 2 * side), cx);
    assert_eq!(large("two", cx), ["one", "two"]);
}

#[gpui_kit::test]
fn a_page_out_of_view_gives_its_web_view_back_as_its_picture_comes(cx: &mut TestAppContext) {
    let (pages, cx) = window(&["one", "two", "three", "four", "five"], cx);
    scroll_to(&pages, 0, cx);
    leave(&pages, "one", pixels(2, 2), cx);
    let picture = |pages: &Entity<Pages>, cx: &mut VisualTestContext| {
        let image = pixels(2, 2);
        let taken = image.clone();
        pages.update_in(cx, |pages, _, cx| {
            let picture = Picture::test(taken, PAGE, cx);
            pages.live_pictured("one", Some(picture), cx);
        });
        image
    };

    // In view, the web view stays until the picture was drawn over it.
    picture(&pages, cx);
    let leaves =
        |pages: &Pages, page: &str| (pages.live(page)).is_some_and(|live| live.leaving.is_some());
    assert_eq!(pages_with(&pages, leaves, cx), ["one"]);
    pages.update(cx, |pages, _| pages.frames.clear());

    // Out of view, nothing would draw it.
    leave(&pages, "one", pixels(2, 2), cx);
    scroll_to(&pages, 4, cx);
    let image = picture(&pages, cx);
    assert!(pages_with(&pages, has_web_view, cx).is_empty());
    assert_eq!(pages_with(&pages, has_picture, cx), ["one"]);
    cx.run_until_parked();
    assert!(!holds(&image, cx));

    // While the reader scrolls no web view goes, and it goes once they rest.
    leave(&pages, "one", pixels(2, 2), cx);
    pages.update(cx, |pages, cx| {
        pages.resting = Some(cx.spawn(async |_, _| {}));
    });
    picture(&pages, cx);
    assert_eq!(pages_with(&pages, has_web_view, cx), ["one"]);
    pages.update_in(cx, |pages, window, cx| {
        pages.resting = None;
        pages.leave_pages(window, cx);
    });
    assert!(pages_with(&pages, has_web_view, cx).is_empty());
}

#[gpui_kit::test]
fn a_page_over_the_window_gives_the_keys_back_as_it_closes(cx: &mut TestAppContext) {
    let (pages, cx) = window(&["one"], cx);
    let home = pages.read_with(cx, |pages, _| pages.home.clone());
    let before = cx.update(|_, cx| cx.focus_handle());
    // To what had them, or, where nothing had, to what the pages were given.
    for (had, gets) in [(Some(&before), &before), (None, &home)] {
        pages.update_in(cx, |pages, window, cx| {
            match had {
                Some(had) => had.focus(window, cx),
                None => window.blur(cx),
            }
            pages.expand_page("one", window, cx);
        });
        let viewer = pages.read_with(cx, |pages, _| pages.viewer().unwrap());
        let has_keys = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| viewer.focus_handle(cx).contains_focused(window, cx))
        };
        assert!(has_keys(cx));
        viewer.update(cx, |_, cx| cx.emit(ViewerEvent::Close));
        assert!(pages.read_with(cx, |pages, _| pages.viewer().is_none()));
        assert!(!has_keys(cx));
        assert!(cx.update(|window, _| gets.is_focused(window)));
    }
}
