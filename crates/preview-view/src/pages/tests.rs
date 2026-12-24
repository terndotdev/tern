use std::sync::Arc;

use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, Modifiers, MouseButton,
    ParentElement as _, Pixels, Render, RenderImage, Size, Styled as _, TestAppContext,
    VisualTestContext, Window, div, point, px, size,
};
use tern_ui::scroller::ScrollerState;

use super::{Host, PageRow, Pages, to_make_room};
use crate::frame::Picture;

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
                this.pages.set_rows(Vec::new(), cx);
                cx.notify();
            }),
        );
        let view = cx.entity();
        let pages = (self.pages.rows.iter()).map(|row| {
            let (page, title) = (&row.attachment, &row.title);
            self.pages.render_page(page, title, row.height, &view, cx)
        });
        div().size_full().child(other).children(pages)
    }
}

fn view(cx: &mut TestAppContext) -> Entity<View> {
    cx.new(|cx| View {
        pages: Pages::new(cx.new(|cx| ScrollerState::new(0, cx))),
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
    let rows = rows.collect();
    view.update(cx, |view, cx| view.pages.set_rows(rows, cx));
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
const PAGE: Size<Pixels> = size(px(632.), px(300.));

/// A window that shows the picture of the page `one`, and that picture.
fn pictured(cx: &mut TestAppContext) -> (Entity<View>, Arc<RenderImage>, &mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(|_, cx| View {
        pages: Pages::new(cx.new(|cx| ScrollerState::new(0, cx))),
    });
    cx.simulate_resize(size(px(640.), px(480.)));
    show(&view, &["one"], cx);
    view.update(cx, |view, cx| {
        let taken = view.pages.take_bytes("one", Ok(b"<p>One</p>".to_vec()), cx);
        assert_eq!(taken, None);
    });
    let image = keep_picture(&view, cx);
    assert!(holds(&image, cx));
    (view, image, cx)
}

/// Takes a new picture of the page `one` while the window handles an event.
fn keep_picture(view: &Entity<View>, cx: &mut VisualTestContext) -> Arc<RenderImage> {
    let pixels = image::RgbaImage::new(2, 2);
    let image = Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]));
    let taken = image.clone();
    view.update_in(cx, |view, _, cx| {
        let picture = Picture::test(taken, PAGE, cx);
        view.pages.keep_picture("one".into(), picture, cx);
        cx.notify();
    });
    cx.run_until_parked();
    image
}

/// Whether the window holds `image` in the GPU's memory.
fn holds(image: &RenderImage, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.has_image_atlas_entry(image))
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
