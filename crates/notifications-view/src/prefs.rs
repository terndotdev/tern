//! The settings notifications read and the settings section changes. The
//! app keeps them in step with its own settings and saves what the section
//! changes.

use gpui_kit::{App, Global};
use tern_notifications::mode::NotificationMode;

/// The notification settings as the app last set them, and how to save a
/// change.
#[derive(Clone)]
pub struct Prefs {
    /// How tern says a thread finished or needs the user.
    pub mode: NotificationMode,
    /// Whether the focused window shows alerts from other threads.
    pub in_app: bool,
    /// Saves a change to `mode`.
    pub save_mode: fn(NotificationMode, &mut App),
    /// Saves a change to `in_app`.
    pub save_in_app: fn(bool, &mut App),
}

impl Global for Prefs {}

pub fn get(cx: &App) -> Prefs {
    cx.global::<Prefs>().clone()
}
