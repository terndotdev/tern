//! A window a page opened, as Windows keeps it: over tern's, which owns it,
//! and minimized with it.
// Windows takes a window's owner and look by its HWND.
#![allow(unsafe_code)]

use gpui_kit::Window;
use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::{GWLP_HWNDPARENT, SetWindowLongPtrW};

/// Keeps `window` over the one behind the handle `over`, if there is one.
pub(super) fn keep_over(window: &Window, over: Option<RawWindowHandle>) {
    let (Some(RawWindowHandle::Win32(owned)), Some(RawWindowHandle::Win32(owner))) =
        (super::window_handle(window), over)
    else {
        return;
    };
    // SAFETY: both windows are GPUI's and alive in the update this runs in, on
    // the thread that made them. For a window with no parent this sets its
    // owner, which Windows keeps it over.
    unsafe {
        SetWindowLongPtrW(
            HWND(owned.hwnd.get() as *mut _),
            GWLP_HWNDPARENT,
            owner.hwnd.get(),
        );
    }
}

/// Draws `window`'s title bar as tern's theme is rather than as Windows is.
pub(super) fn set_dark(window: &Window, dark: bool) {
    let Some(RawWindowHandle::Win32(handle)) = super::window_handle(window) else {
        return;
    };
    let (window, dark) = (HWND(handle.hwnd.get() as *mut _), i32::from(dark));
    let look = DWMWA_USE_IMMERSIVE_DARK_MODE;
    // SAFETY: a live window, and a BOOL that is read before the call returns.
    let _ = unsafe { DwmSetWindowAttribute(window, look, (&raw const dark).cast(), 4) };
}
