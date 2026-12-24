//! The window's text selection, where the kit leaves a gap in it.

use gpui_kit::base::TextSelection;
use gpui_kit::*;

#[cfg(test)]
mod tests;

/// Ends the drag that selects text as the left button comes up, whoever takes
/// the release. The window's selection hears of it last, so a click that acts
/// and stops the event there, as one on an answer's image does, would leave
/// the drag going with no button held: the next scroll would select what
/// moves under the pointer. Add once at the window root.
pub(super) fn release_listener() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |_, (), window, _| {
            window.on_mouse_event(|event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    // Once every listener has had the release, as the
                    // selection ends when nothing stops it.
                    window.defer(cx, TextSelection::end);
                }
            });
        },
    )
    .absolute()
    .size_full()
}
