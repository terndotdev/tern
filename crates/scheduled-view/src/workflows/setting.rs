//! The switch that turns a server's workflows on, in the Labs settings. It is
//! the server's setting, so it stays unknown until the server sends it, and
//! shows a change once the server confirms it.

use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::server::{ServerSettings, SettingsPatch};
use tern_ui::look;

use super::text::t;

/// A label, what the setting does, and words it is also found by.
pub fn texts(cx: &App) -> [&'static str; 3] {
    let t = t(cx);
    [t.title, t.setting_help, t.palette_keywords]
}

/// The row over the server's `settings`, which `save` changes.
pub fn row(
    settings: Option<&ServerSettings>,
    save: fn(SettingsPatch, &mut App),
    cx: &App,
) -> AnyElement {
    let [label, help, _] = texts(cx);
    let on = settings.map(|settings| settings.workflows_enabled);
    let help = if on.is_some() {
        help
    } else {
        t(cx).setting_unknown
    };
    let control = Switch::new("workflows-enabled")
        .checked(on == Some(true))
        .disabled(on.is_none())
        .on_change(move |on, _, cx| {
            let patch = SettingsPatch {
                workflows_enabled: Some(*on),
                ..SettingsPatch::default()
            };
            save(patch, cx)
        })
        .into_any_element();
    look::setting_row(label, Some(look::with_code(help, cx)), control, cx)
}
