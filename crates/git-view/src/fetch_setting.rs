//! Whether the server fetches from the remote before it reads a repository's
//! status, a row of the Source Control settings.

use gpui_kit::component::switch::Switch;
use gpui_kit::*;
use tern_ui::look;

use crate::text::t;

/// The row's label, what it does, and words it is also found by.
pub fn texts(cx: &App) -> [&'static str; 3] {
    t(cx).setting_fetch
}

/// The row of a server that fetches while `on`, which `save` changes.
pub fn row(on: bool, save: impl Fn(bool, &mut App) + 'static, cx: &App) -> AnyElement {
    let [label, help, _] = texts(cx);
    let control = Switch::new("git-fetch")
        .accessibility_label(label)
        .checked(on)
        .on_change(move |on, _, cx| save(*on, cx))
        .into_any_element();
    look::setting_row(label, Some(look::with_code(help, cx)), control, cx)
}
