//! When every control's tooltip shows and hides.

use gpui_kit::App;
use gpui_kit::base::TooltipDefaults;

/// Sets it for the whole app, once the kit is ready.
///
/// A tooltip shows after the pointer rests on its control, and goes as soon as
/// the pointer leaves it. Soon after, another control's shows without the wait,
/// in its own place at once, so its text and key binding do not slide.
pub fn install(cx: &mut App) {
    TooltipDefaults::new()
        .with_hide_on_leave(true)
        .with_move_transition(false)
        .install(cx);
}

#[cfg(test)]
mod tests;
