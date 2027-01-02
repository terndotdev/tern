//! How many times in a row comments alone may wake the agent that watches a pull
//! request, a row of the Source Control settings.

use gpui_kit::*;
use tern_protocol::limits::{Limit, WATCH_COMMENT_WAKES};
use tern_ui::number_setting::{NumberSetting, Save};

use crate::text::t;

/// The row's label, what it does, and words it is also found by.
pub fn texts(cx: &App) -> [&'static str; 3] {
    t(cx).setting_watch_comments
}

/// The row of the server that `id` names, which ends a watch after `wakes`.
pub fn row(id: ElementId, wakes: u32, save: Save, cx: &App) -> AnyElement {
    let [label, help, _] = texts(cx);
    let Limit { range, default } = WATCH_COMMENT_WAKES;
    NumberSetting {
        id,
        label,
        help,
        value: Some(wakes),
        range,
        default,
        step: 1,
        unit: Some(t(cx).times),
        can_be_off: false,
        save,
    }
    .into_any_element()
}
