//! The device views: the device tab and its setup, the device's screen in its
//! frame, the Xcode tern reads simulator art from, the debug tab that mirrors
//! another Mac app, where a screen's picture is drawn, the player that floats
//! a screen over the conversation or in a window of its own, and the rows of
//! the device settings (`settings`).

mod corners;
#[cfg(target_os = "macos")]
pub mod device_art;
pub mod device_list;
pub mod device_panel;
pub mod device_setup;
mod input_language;
#[cfg(target_os = "macos")]
pub mod mac_app;
#[cfg(target_os = "macos")]
pub mod mac_app_panel;
pub mod mini_player;
pub mod place;
#[cfg(target_os = "macos")]
pub mod pop_out;
pub mod prefs;
mod remote;
pub mod settings;
pub mod text;
pub mod xcode;
