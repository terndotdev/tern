//! Notifications' views: desktop delivery, sounds and the Dock badge
//! (`notify`), in-app alerts (`toast`), muted threads (`mutes`), and the
//! settings and text they share (`prefs` and `text`).

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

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
#[cfg(target_os = "macos")]
mod sound;
pub mod text;
pub mod toast;
#[cfg(target_os = "macos")]
mod user_notifications;
