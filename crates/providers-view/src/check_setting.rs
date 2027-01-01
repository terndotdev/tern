//! How often the server checks its agents' sign-ins, models and usage limits, a
//! row under the cards of the Providers settings.

use gpui_kit::*;
use tern_protocol::limits::PROVIDER_CHECK_MINUTES;
use tern_ui::number_setting::{NumberSetting, Save};

use crate::text::t;

/// The row's label, what it does, and words it is also found by.
pub fn texts(cx: &App) -> [&'static str; 3] {
    t(cx).setting_check_every
}

/// The row of the server that `id` names, which checks them every `minutes`.
pub fn row(id: ElementId, minutes: u32, save: Save, cx: &App) -> AnyElement {
    let [label, help, _] = texts(cx);
    NumberSetting {
        id,
        label,
        help,
        value: Some(minutes),
        range: PROVIDER_CHECK_MINUTES.range,
        default: PROVIDER_CHECK_MINUTES.default,
        step: 1,
        unit: Some(t(cx).minutes),
        can_be_off: false,
        save,
    }
    .into_any_element()
}
