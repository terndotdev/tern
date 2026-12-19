//! The Notifications settings section's rows: how tern says a thread
//! finished or needs the user, and whether the focused window shows alerts
//! from other threads.

use gpui_kit::component::button::Button;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_notifications::mode::NotificationMode;
use tern_ui::look;

use crate::notify::{self, DesktopDelivery, Permission};
use crate::prefs;
use crate::text::t;

/// One setting of the section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Notifications,
    InApp,
}

impl Item {
    /// The section's settings, in the order it lists them.
    pub const ALL: [Item; 2] = [Item::Notifications, Item::InApp];

    /// A label, what the setting does, and words it is also found by.
    pub fn texts(self, cx: &App) -> [&'static str; 3] {
        let t = t(cx);
        match self {
            Item::Notifications => [
                t.setting_notifications,
                t.setting_notifications_help,
                t.setting_notifications_keywords,
            ],
            Item::InApp => [
                t.setting_in_app,
                t.setting_in_app_help,
                t.setting_in_app_keywords,
            ],
        }
    }
}

/// `item`'s row, over the settings in [`prefs`].
pub fn row(item: Item, cx: &App) -> AnyElement {
    let prefs = prefs::get(cx);
    let [label, help, _] = item.texts(cx);
    let (help, control) = match item {
        Item::Notifications => {
            let n = t(cx);
            let denied = notify::permission(cx) == Some(Permission::Denied);
            let help = if denied {
                n.notifications_denied
            } else if prefs.mode.has_notifications()
                && notify::desktop_delivery(cx) == Some(DesktopDelivery::Unavailable)
            {
                n.desktop_delivery_unavailable
            } else {
                help
            };
            let control = look::picker(
                "notifications",
                NotificationMode::ALL
                    .map(|mode| {
                        let label = match mode {
                            NotificationMode::Off => n.mode_off,
                            NotificationMode::Notifications => n.mode_notifications,
                            NotificationMode::Sound => n.mode_sound,
                            NotificationMode::NotificationsAndSound => {
                                n.mode_notifications_and_sound
                            }
                        };
                        let label = if !notify::SOUND_AVAILABLE
                            && matches!(
                                mode,
                                NotificationMode::Sound | NotificationMode::NotificationsAndSound
                            ) {
                            (n.sound_unavailable)(label).into()
                        } else {
                            label.into()
                        };
                        (mode, label)
                    })
                    .to_vec(),
                prefs.mode,
                choose_mode,
            );
            let control = h_flex()
                .gap_2()
                .when(denied, |this| {
                    this.child(
                        Button::new("notification-settings")
                            .outline()
                            .small()
                            .label(n.open_system_settings)
                            .on_click(|_, _, cx| notify::open_settings(cx)),
                    )
                })
                .child(control)
                .into_any_element();
            (help, control)
        }
        Item::InApp => (
            help,
            Switch::new("in-app-notifications")
                .checked(prefs.in_app)
                .on_change(|on, _, cx| {
                    let save = prefs::get(cx).save_in_app;
                    save(*on, cx)
                })
                .into_any_element(),
        ),
    };
    look::setting_row(label, Some(look::with_code(help, cx)), control, cx)
}

/// Sets the notification mode the user picked. A mode that shows
/// notifications first asks whether tern may, as upstream asks the browser,
/// and stays as it was when the user declined, which the setting's help then
/// says.
fn choose_mode(mode: NotificationMode, cx: &mut App) {
    let save = prefs::get(cx).save_mode;
    let asked = mode
        .has_notifications()
        .then(notify::request_permission)
        .flatten();
    let Some(answer) = asked else {
        save(mode, cx);
        return;
    };
    cx.spawn(async move |cx| {
        let granted = answer.await.unwrap_or(false);
        cx.update(|cx| {
            if granted {
                save(mode, cx);
            }
            notify::refresh_permission(cx);
        });
    })
    .detach();
}
