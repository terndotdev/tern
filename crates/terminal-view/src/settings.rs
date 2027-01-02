//! How many lines a terminal keeps, a row of the Performance settings.

use gpui_kit::*;
use tern_protocol::limits::{Limit, TERMINAL_LINES};
use tern_ui::number_setting::{NumberSetting, Save};

use crate::text::t;

/// The row's label, what it does, and words it is also found by.
pub fn texts(cx: &App) -> [&'static str; 3] {
    t(cx).setting_lines
}

/// The row of the server that `id` names, whose terminals keep `lines`.
pub fn row(id: ElementId, lines: u32, save: Save, cx: &App) -> AnyElement {
    let [label, help, _] = texts(cx);
    let Limit { range, default } = TERMINAL_LINES;
    NumberSetting {
        id,
        label,
        help,
        value: Some(lines),
        range,
        default,
        step: 1_000,
        unit: Some(t(cx).lines),
        can_be_off: false,
        save,
    }
    .into_any_element()
}
