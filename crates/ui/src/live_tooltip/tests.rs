use std::time::Duration;

use gpui_kit::{
    Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, px,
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
