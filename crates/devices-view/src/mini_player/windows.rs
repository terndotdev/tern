//! GPUI uses a regular app window for WindowKind::Floating on Windows.

use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
};

// SetWindowPos needs the HWND of the live GPUI window on its UI thread.
#[allow(unsafe_code)]
pub(super) fn stay_shown(window: &Window) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: the borrowed window owns this HWND throughout the call.
    // Only change its stacking order. A click can still focus the window.
    unsafe {
        SetWindowPos(
            handle.hwnd.get() as *mut _,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
    }
}
