use gpui_kit::{
    AppContext as _, Context, InteractiveElement as _, IntoElement, MouseExitEvent,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, TestAppContext,
    VisualTestContext, Window, div, point, px,
};

use super::{
    CLOSE_GRACE, OPEN_DELAY, SIDE_OFFSET, Side, dismiss_window, hover_card_on, hover_card_on_side,
    show, window_exit_listener,
};

#[derive(Default)]
struct Rows {
    clicked: bool,
}

impl Render for Rows {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let on_click = cx.listener(|this, _, _, _| this.clicked = true);
        div()
            .size_full()
            .child(window_exit_listener(|_, _, _| {}))
            .child(hover_card_on(
                div().id("row").w(px(100.)).h(px(32.)),
                "row",
                None,
                move |_| {
                    Some(
                        div()
                            .id("card-content")
                            .debug_selector(|| "card".into())
                            .w(px(90.))
                            .h(px(40.))
                            .on_click(on_click)
                            .into_any_element(),
                    )
                },
                cx,
            ))
    }
}

fn card_is_drawn(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.debug_bounds("card").is_some()
}

#[gpui_kit::test]
fn pointer_exit_cancels_pending_and_visible_cards(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, _| Rows::default());
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert!(!card_is_drawn(cx));

    let row = point(px(15.), px(15.));
    let exit = MouseExitEvent {
        position: row,
        modifiers: Default::default(),
        pressed_button: None,
    };
    cx.simulate_mouse_move(row, None, Default::default());
    cx.simulate_event(exit.clone());
    cx.executor().advance_clock(OPEN_DELAY);
    cx.run_until_parked();
    assert!(!card_is_drawn(cx));

    // The same row is still at GPUI's last pointer position.
    cx.simulate_mouse_move(row, None, Default::default());
    cx.executor().advance_clock(OPEN_DELAY);
    cx.run_until_parked();
    assert!(card_is_drawn(cx));

    // Crossing the gap and then staying on the card keeps it open.
    cx.simulate_mouse_move(point(px(102.), px(15.)), None, Default::default());
    cx.simulate_mouse_move(point(px(120.), px(15.)), None, Default::default());
    cx.executor().advance_clock(CLOSE_GRACE);
    cx.run_until_parked();
    assert!(card_is_drawn(cx));
    cx.simulate_click(point(px(120.), px(15.)), Default::default());
    assert!(cx.update(|_, cx| view.read(cx).clicked));

    cx.simulate_event(exit);
    assert!(!card_is_drawn(cx));
    cx.executor().advance_clock(OPEN_DELAY);
    cx.run_until_parked();
    assert!(!card_is_drawn(cx));
}

#[gpui_kit::test]
fn dismissal_is_scoped_to_the_window_even_when_row_ids_match(cx: &mut TestAppContext) {
    let first = cx.update(|cx| {
        cx.open_window(Default::default(), |_, cx| cx.new(|_| Rows::default()))
            .unwrap()
    });
    let mut first = VisualTestContext::from_window(*first, cx);
    let (_, second) = cx.add_window_view(|_, _| Rows::default());

    first.update(|window, cx| show("row".into(), window, cx));
    assert!(card_is_drawn(&mut first));
    assert!(!card_is_drawn(second));

    second.update(dismiss_window);
    assert!(card_is_drawn(&mut first));
    first.update(dismiss_window);
    assert!(!card_is_drawn(&mut first));
}

/// A row 100px wide and 32px tall at `top` in the window's right half,
/// with a card that opens under it, aligned by their right edges.
struct BelowRow {
    top: f32,
}

impl Render for BelowRow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = window.viewport_size().width;
        div().size_full().child(
            div()
                .absolute()
                .top(px(self.top))
                .left(width - px(140.))
                .child(hover_card_on_side(
                    div()
                        .id("row")
                        .debug_selector(|| "row".into())
                        .w(px(100.))
                        .h(px(32.)),
                    "row".into(),
                    None,
                    |_| {
                        Some(
                            div()
                                .debug_selector(|| "card".into())
                                .w(px(90.))
                                .h(px(40.))
                                .into_any_element(),
                        )
                    },
                    Side::BelowEnd,
                    cx,
                )),
        )
    }
}

/// Opens the row's card and draws until it has found where the row is.
fn open_below(cx: &mut VisualTestContext) {
    cx.update(|window, cx| show("row".into(), window, cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

#[gpui_kit::test]
fn a_card_below_its_row_lines_up_with_it_and_moves_above_without_room(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| BelowRow { top: 40. });
    open_below(cx);
    let row = cx.debug_bounds("row").unwrap();
    let card = cx.debug_bounds("card").unwrap();
    assert_eq!(card.top(), row.bottom() + px(SIDE_OFFSET));
    assert_eq!(card.right(), row.right());

    // At the bottom of the window it opens above, still clear of the row.
    let (_, cx) = cx.add_window_view(|window, _| BelowRow {
        top: f32::from(window.viewport_size().height) - 40.,
    });
    open_below(cx);
    let row = cx.debug_bounds("row").unwrap();
    let card = cx.debug_bounds("card").unwrap();
    assert_eq!(card.bottom(), row.top() - px(SIDE_OFFSET));
    assert_eq!(card.right(), row.right());
}
