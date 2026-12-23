//! Closing the panel's popover as the pointer leaves it. A moment passes
//! first, to move between the top bar's button and the card, and a menu or a
//! text input open in the card keeps it until that lets go of the focus.

use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::*;

use crate::card::Host;

#[cfg(test)]
mod tests;

/// Time to move between the top bar's button and its card.
const CLOSE_GRACE: Duration = Duration::from_millis(100);

/// What the popover waits for before it closes, which the host keeps.
pub struct Hover {
    /// The card's focus, which the popover tracks.
    pub(crate) focus: FocusHandle,
    timer: Option<Task<()>>,
    guard_blur: Option<Subscription>,
}

impl Hover {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            timer: None,
            guard_blur: None,
        }
    }

    /// Stops waiting to close, as the pointer came back or the panel opened,
    /// closed or was pinned.
    pub fn cancel(&mut self) {
        self.timer = None;
        self.guard_blur = None;
    }

    fn is_waiting(&self) -> bool {
        self.timer.is_some() || self.guard_blur.is_some()
    }
}

/// Closes the popover in a moment, as the pointer left it or tern's window.
/// A pinned card stays, and so does one a menu or a text input holds.
pub fn schedule_dismissal<H: Host>(host: &mut H, window: &Window, cx: &mut Context<H>) {
    if host.panel_hover().is_waiting() || !host.panel_flags(cx).transient() {
        return;
    }
    host.panel_hover_mut().timer = Some(cx.spawn_in(window, async |host, cx| {
        cx.background_executor().timer(CLOSE_GRACE).await;
        let _ = host.update_in(cx, |host, window, cx| {
            host.panel_hover_mut().timer = None;
            if !host.panel_flags(cx).transient() {
                return;
            }
            if let Some(guard) = focused_guard(&host.panel_hover().focus, window, cx) {
                host.panel_hover_mut().guard_blur =
                    Some(cx.on_focus_out(&guard, window, |host, _, window, cx| {
                        host.panel_hover_mut().guard_blur = None;
                        schedule_dismissal(host, window, cx);
                    }));
            } else {
                host.set_panel_open(false, cx);
            }
        });
    }));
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
