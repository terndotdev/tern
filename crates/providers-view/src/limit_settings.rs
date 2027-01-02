//! The Usage limits settings section's rows: what a thread does when its
//! agent's usage limit stops it. They are the server's settings, so they stay
//! unknown until it sends them, and a switch shows a change once the server
//! confirms it.

use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::server::{ServerSettings, SettingsPatch};
use tern_ui::{Sends, look};

use crate::text::t;

/// One setting of the section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    /// Whether a thread goes on by itself once its limit resets.
    AutoResume,
    /// Whether a thread snoozes until its limit resets.
    Snooze,
}

impl Item {
    /// The section's settings, in the order it lists them.
    pub const ALL: [Item; 2] = [Item::AutoResume, Item::Snooze];

    /// A label, what the setting does, and words it is also found by.
    pub fn texts(self, cx: &App) -> [&'static str; 3] {
        let t = &t(cx).limits;
        match self {
            Item::AutoResume => [t.auto_resume, t.auto_resume_help, t.auto_resume_keywords],
            Item::Snooze => [t.snooze, t.snooze_help, t.snooze_keywords],
        }
    }

    fn of(self, settings: &ServerSettings) -> bool {
        match self {
            Item::AutoResume => settings.auto_resume_limited_threads,
            Item::Snooze => settings.snooze_limited_threads,
        }
    }

    fn patch(self, on: bool) -> SettingsPatch {
        match self {
            Item::AutoResume => SettingsPatch {
                auto_resume_limited_threads: Some(on),
                ..SettingsPatch::default()
            },
            Item::Snooze => SettingsPatch {
                snooze_limited_threads: Some(on),
                ..SettingsPatch::default()
            },
        }
    }
}

/// `item`'s row over the server's `settings`, which `save` changes.
pub fn row(
    item: Item,
    settings: Option<&ServerSettings>,
    save: &Sends<SettingsPatch>,
    cx: &App,
) -> AnyElement {
    let [label, help, _] = item.texts(cx);
    let on = settings.map(|settings| item.of(settings));
    let help = if on.is_some() {
        help
    } else {
        t(cx).limits.setting_unknown
    };
    let id = match item {
        Item::AutoResume => "auto-resume-limited",
        Item::Snooze => "snooze-limited",
    };
    let save = save.with(move |on| item.patch(on));
    let control = Switch::new(id)
        .checked(on == Some(true))
        .disabled(on.is_none())
        .on_change(move |on, _, cx| save.send(*on, cx))
        .into_any_element();
    look::setting_row(label, Some(look::with_code(help, cx)), control, cx)
}
