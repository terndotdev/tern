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

/// The middle of the button `id` of the card's remote, which shows once the pointer is on
/// the card. It comes from the right, and the remote with it where that has room.
pub fn button(id: &'static str, cx: &mut VisualTestContext) -> Point<Pixels> {
    let card = cx.debug_bounds("mini-player").unwrap();
    for x in [card.right() + px(20.), card.center().x] {
        let at = point(x, card.center().y);
        cx.simulate_mouse_move(at, None, Modifiers::default());
        draw(cx);
    }
    cx.debug_bounds(id).unwrap().center()
}

/// Where its top left corner is.
pub fn corner(cx: &mut VisualTestContext) -> Point<Pixels> {
    cx.debug_bounds("mini-player").unwrap().origin
}

/// Presses the grip the card is moved by and moves it by `by`. Gives where the pointer is then.
pub fn drag(by: Point<Pixels>, cx: &mut VisualTestContext) -> Point<Pixels> {
    let from = button("remote-grip", cx);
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
