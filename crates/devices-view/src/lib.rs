//! The device views: the device tab and its setup, the device's screen in its
//! frame, the Xcode tern reads simulator art from, the debug tab that mirrors
//! another Mac app, and where a screen's picture is drawn.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(target_os = "macos")]
pub mod device_art;
pub mod device_list;
pub mod device_panel;
pub mod device_setup;
#[cfg(target_os = "macos")]
pub mod mac_app;
#[cfg(target_os = "macos")]
pub mod mac_app_panel;
pub mod place;
#[cfg(target_os = "macos")]
pub mod pop_out;
pub mod prefs;
pub mod text;
pub mod xcode;

gpui_kit::actions!(
    tern,
    [
        /// Opens the setup of the server's devices.
        SetUpDevices,
    ]
);
