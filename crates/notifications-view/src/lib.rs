//! Notifications' views: desktop delivery, sounds, and what of it the user has
//! not seen, for the app icon's count and the sidebar's dots (`notify`), in-app
//! alerts (`toast`), muted threads (`mutes`), the Notifications settings
//! section's rows (`settings`), and the settings and text they share (`prefs`
//! and `text`).

#[cfg(target_os = "macos")]
mod dock;
#[cfg(target_os = "macos")]
mod front;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod linux_activation;
pub mod mutes;
pub mod notify;
pub mod prefs;
pub mod settings;
#[cfg(target_os = "macos")]
mod sound;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod text;
pub mod toast;
#[cfg(target_os = "macos")]
mod user_notifications;
#[cfg(windows)]
mod windows;
