use std::time::Duration;

use gpui_kit::component::Theme;
use gpui_kit::{
    AnyView, AppContext as _, Background, Bounds, Context, Entity, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, StyleRefinement, Styled as _, TestAppContext,
    VisualTestContext, Window, div, point, px, rgb, size,
};

use super::LiveTooltip as _;

/// Rows 20px tall, each with a mark that has the same id in every row.
struct Rows(Vec<&'static str>);

impl Render for Rows {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .children(self.0.iter().enumerate().map(|(index, text)| {
                div()
                    .id(("row", index))
                    .child(div().id("mark").size(px(20.)).live_tooltip(*text))
            }))
    }
}

/// `texts` as rows, with the pointer resting on the first one's mark until its
/// tooltip is open.
fn open_first<'a>(
    texts: Vec<&'static str>,
    cx: &'a mut TestAppContext,
) -> (Entity<Rows>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (rows, cx) = cx.add_window_view(|_, _| Rows(texts));
    draw(cx);
    cx.simulate_mouse_move(point(px(10.), px(10.)), None, Default::default());
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    draw(cx);
    (rows, cx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn change(rows: &Entity<Rows>, texts: Vec<&'static str>, cx: &mut VisualTestContext) {
    rows.update(cx, |rows, cx| {
        rows.0 = texts;
        cx.notify();
    });
    draw(cx);
}

#[gpui_kit::test]
fn an_open_tooltip_follows_its_text(cx: &mut TestAppContext) {
    let (rows, cx) = open_first(vec!["Compiling a"], cx);
    assert!(cx.debug_bounds("Compiling a").is_some());

    // The pointer stays where it is from here on.
    for (before, now) in [("Compiling a", "Compiling b"), ("Compiling b", "Done")] {
        change(&rows, vec![now], cx);
        assert!(cx.debug_bounds(before).is_none());
        assert!(cx.debug_bounds(now).is_some());
    }

    change(&rows, vec![], cx);
    assert!(cx.debug_bounds("Done").is_none());
}

#[gpui_kit::test]
fn a_text_that_changes_before_the_tooltip_opens_is_the_one_it_opens_with(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let (rows, cx) = cx.add_window_view(|_, _| Rows(vec!["Compiling a"]));
    draw(cx);
    cx.simulate_mouse_move(point(px(10.), px(10.)), None, Default::default());
    change(&rows, vec!["Compiling b"], cx);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("Compiling a").is_none());
    assert!(cx.debug_bounds("Compiling b").is_some());
}

#[gpui_kit::test]
fn rows_with_alike_parts_keep_their_own_text(cx: &mut TestAppContext) {
    let (rows, cx) = open_first(vec!["first", "second"], cx);
    assert!(cx.debug_bounds("first").is_some());
    assert!(cx.debug_bounds("second").is_none());

    change(&rows, vec!["first", "second, changed"], cx);
    assert!(cx.debug_bounds("first").is_some());
    assert!(cx.debug_bounds("second, changed").is_none());
}

/// The tooltip's fill, which nothing else in the window has.
const FILL: u32 = 0x7a135e;

/// A bordered control 40px square.
struct Control;

impl Render for Control {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("control")
            .size(px(40.))
            .border_1()
            .live_tooltip("tip")
    }
}

/// The control in the window's corner, drawn again only as it changes, and what
/// covers a part of the window, as a menu or a dialog does.
struct Covered {
    control: Entity<Control>,
    cover: Option<Bounds<Pixels>>,
}

impl Render for Covered {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let cover = self.cover.map(|cover| {
            div()
                .absolute()
                .left(cover.origin.x)
                .top(cover.origin.y)
                .w(cover.size.width)
                .h(cover.size.height)
                .occlude()
        });
        let control = AnyView::from(self.control.clone());
        div()
            .size_full()
            .child(control.cached(StyleRefinement::default().size(px(40.))))
            .children(cover)
    }
}

/// Covers the window with `cover`, and says whether the next frame has the
/// tooltip. The pointer does not move, and no timer runs.
fn shows_under(
    view: &Entity<Covered>,
    cover: Option<Bounds<Pixels>>,
    cx: &mut VisualTestContext,
) -> bool {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.cover = cover;
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let fill: Background = rgb(FILL).into();
        window
            .painted_quads()
            .iter()
            .any(|quad| quad.background == fill)
    })
}

// A tooltip stayed over the dialog, the menu or the image that opened on top
// of its element, until the pointer left the place of the element under it.
#[gpui_kit::test]
fn a_tooltip_shows_only_while_nothing_covers_its_element_under_the_pointer(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        Theme::global_mut(cx).tokens.popover = Hsla::from(rgb(FILL)).into();
    });
    let (view, cx) = cx.add_window_view(|_, cx| Covered {
        control: cx.new(|_| Control),
        cover: None,
    });
    draw(cx);
    let half = |left: f32| Some(Bounds::new(point(px(left), px(0.)), size(px(20.), px(40.))));

    // In the middle of the left half, and on the border.
    for pointer in [point(px(10.), px(20.)), point(px(0.5), px(20.))] {
        cx.simulate_mouse_move(pointer, None, Default::default());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(shows_under(&view, None, cx));
        assert!(shows_under(&view, half(20.), cx));
        assert!(!shows_under(&view, half(0.), cx));

        // A press puts the tooltip away before the next round.
        shows_under(&view, None, cx);
        cx.simulate_click(pointer, Default::default());
        cx.simulate_mouse_move(point(px(100.), px(100.)), None, Default::default());
    }
}
