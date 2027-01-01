//! The card of a device over the conversation, as the user moves it.

use gpui_kit::{
    App, Context, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, PlatformInput,
    Point, VisualTestContext, Window, point, px,
};
use tern_devices::apart::CardAct;

use crate::state::DevicesChange;
use crate::workspace::Workspace;

impl Workspace {
    /// The user presses a button on the card as it is now.
    pub(in crate::workspace) fn press_card(&mut self, act: CardAct, cx: &mut Context<Self>) {
        let source = self.state.card().unwrap().source.clone();
        let thread = self.state.thread_key().unwrap();
        let pressed = DevicesChange::OfCard {
            thread,
            source,
            act,
        };
        self.change_devices(pressed, cx);
    }
}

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

/// The middle of the button `n` of the card, from the left.
pub fn button(n: usize, cx: &mut VisualTestContext) -> Point<Pixels> {
    let pill = cx.debug_bounds("mini-player-pill").unwrap();
    // The close button is the last, each as wide as it is high.
    let side = pill.size.height - px(6.);
    let from_right = px(3.) + side * (2 - n) as f32 + side / 2. + px(2.) * (2 - n) as f32;
    point(pill.right() - from_right, pill.center().y)
}

/// Clicks at `at` on what was drawn last, before what changed since is drawn.
pub fn click_as_drawn(at: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let (button, modifiers) = (MouseButton::Left, Modifiers::default());
    let down = MouseDownEvent {
        button,
        position: at,
        modifiers,
        click_count: 1,
        first_mouse: false,
    };
    window.dispatch_event(PlatformInput::MouseDown(down), cx);
    let up = MouseUpEvent {
        button,
        position: at,
        modifiers,
        click_count: 1,
    };
    window.dispatch_event(PlatformInput::MouseUp(up), cx);
}
