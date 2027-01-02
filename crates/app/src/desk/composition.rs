//! The text an input method is composing, where the kit leaves a gap in it.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::AnyInputState;
use gpui_kit::*;

#[cfg(test)]
mod tests;

/// Keeps the text the focused field still shows as being composed, as typed.
/// Call as the window comes back to the front.
///
/// An input method ends its composition when the window goes to the back, but
/// need not say so: macOS's Korean one says nothing when it was marking the
/// text it composed. The field would take the next syllable for more of the
/// last one, and write over it.
///
/// It waits for the window to come back because an input method that does
/// finish its text, or take it away, may do so after the window has left.
/// Kept before then, the text would be in the field twice.
pub(super) fn keep_left_behind(window: &mut Window, cx: &mut App) {
    match window.focused_input(cx) {
        Some(AnyInputState::Input(field)) => keep_composed(&field, window, cx),
        Some(AnyInputState::Textarea(field)) => keep_composed(&field, window, cx),
        Some(AnyInputState::Editor(field)) => keep_composed(&field, window, cx),
        // A one-time code takes digits, which nothing composes.
        Some(AnyInputState::Otp(_)) | None => {}
    }
}

fn keep_composed<T: EntityInputHandler>(field: &Entity<T>, window: &mut Window, cx: &mut App) {
    field.update(cx, |field, cx| {
        if field.marked_text_range(window, cx).is_some() {
            field.unmark_text(window, cx);
            cx.notify();
        }
    });
}
