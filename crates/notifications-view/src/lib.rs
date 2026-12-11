//! Notifications' views: the macOS notifications, the sounds and the Dock
//! badge that tell the user a thread finished or needs them (`notify`), the
//! threads the user muted (`mutes`), the setting the app keeps in step
//! (`prefs`), and their text (`text`).

#[cfg(target_os = "macos")]
mod dock;
#[cfg(target_os = "macos")]
mod front;
pub mod mutes;
pub mod notify;
pub mod prefs;
#[cfg(target_os = "macos")]
mod sound;
pub mod text;
#[cfg(target_os = "macos")]
mod user_notifications;
