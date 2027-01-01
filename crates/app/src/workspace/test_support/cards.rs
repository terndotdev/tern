//! The card of a device over the conversation, as the user moves it.

use gpui_kit::{Modifiers, MouseButton, Pixels, Point, VisualTestContext, point, px};

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// The middle of the card's grip, which the card is moved by.
fn grip(cx: &mut VisualTestContext) -> Point<Pixels> {
    let pill = cx.debug_bounds("mini-player-pill").unwrap();
    point(pill.left() + px(8.), pill.center().y)
}

/// Where its top left corner is.
pub fn corner(cx: &mut VisualTestContext) -> Point<Pixels> {
    cx.debug_bounds("mini-player").unwrap().origin
}

/// Presses the card's grip and moves it by `by`. Gives where the pointer is then.
pub fn drag(by: Point<Pixels>, cx: &mut VisualTestContext) -> Point<Pixels> {
    let from = grip(cx);
    cx.simulate_mouse_move(from, None, Modifiers::default());
    draw(cx);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    let to = from + by;
    for _ in 0..3 {
        // The first one begins the drag.
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        draw(cx);
    }
    to
}

/// Goes on with the pointer as if the card were still dragged, and lets go.
pub fn go_on(from: Point<Pixels>, cx: &mut VisualTestContext) {
    let to = from + point(px(-50.), px(-20.));
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    draw(cx);
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    draw(cx);
}
