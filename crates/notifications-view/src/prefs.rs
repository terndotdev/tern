//! The setting notifications read. The app keeps it in step with its own
//! settings.

use gpui_kit::{App, Global};
use tern_notifications::mode::NotificationMode;

/// The notification settings as the app last set them.
#[derive(Clone)]
pub struct Prefs {
    /// How tern says a thread finished or needs the user.
    pub mode: NotificationMode,
    /// Whether the focused window shows alerts from other threads.
    pub in_app: bool,
}

impl Global for Prefs {}

pub fn get(cx: &App) -> Prefs {
    cx.global::<Prefs>().clone()
}
