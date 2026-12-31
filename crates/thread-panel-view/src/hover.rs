//! Closing the panel's popover as the pointer leaves it. A moment passes
//! first, to move between the top bar's button and the card, and a menu or a
//! text input open in the card keeps it until that lets go of the focus.

use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::*;

use crate::card::{Card, Left};

#[cfg(test)]
mod tests;

/// Time to move between the top bar's button and its card.
const CLOSE_GRACE: Duration = Duration::from_millis(100);

/// What the popover waits for before it closes.
pub(crate) struct Hover {
    /// The card's focus, which the popover tracks.
    pub(crate) focus: FocusHandle,
    timer: Option<Task<()>>,
    guard_blur: Option<Subscription>,
}

impl Hover {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            timer: None,
            guard_blur: None,
        }
    }

    fn is_waiting(&self) -> bool {
        self.timer.is_some() || self.guard_blur.is_some()
    }
}

impl Card {
    /// Stops waiting to close, as the pointer came back or the panel opened,
    /// closed or was pinned.
    pub fn stay(&mut self) {
        self.hover.timer = None;
        self.hover.guard_blur = None;
    }

    /// Has the popover close in a moment, as the pointer left it or tern's window.
    /// A pinned card stays, and so does one a menu or a text input holds.
    pub fn leave(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.hover.is_waiting() || !self.flags.transient() {
            return;
        }
        self.hover.timer = Some(cx.spawn_in(window, async |card, cx| {
            cx.background_executor().timer(CLOSE_GRACE).await;
            let _ = card.update_in(cx, |card, window, cx| {
                card.hover.timer = None;
                if !card.flags.transient() {
                    return;
                }
                if let Some(guard) = focused_guard(&card.hover.focus, window, cx) {
                    card.hover.guard_blur =
                        Some(cx.on_focus_out(&guard, window, |card, _, window, cx| {
                            card.hover.guard_blur = None;
                            card.leave(window, cx);
                        }));
                } else {
                    card.asks.left.send(Left, cx);
                }
            });
        }));
    }
}

/// What has the focus in the card and keeps the popover open, if anything
/// does.
fn focused_guard(panel: &FocusHandle, window: &mut Window, cx: &mut App) -> Option<FocusHandle> {
    let focused = window.focused(cx)?;
    if !panel.contains(&focused, window) {
        return None;
    }
    // The panel's dropdowns and context menus use GPUI Kit's PopupMenu.
    // Ordinary buttons can take focus too, so only menus and text inputs
    // inside this card protect it from automatic dismissal.
    (window
        .context_stack()
        .iter()
        .any(|context| context.contains("PopupMenu"))
        || window.focused_input(cx).is_some())
    .then_some(focused)
}
