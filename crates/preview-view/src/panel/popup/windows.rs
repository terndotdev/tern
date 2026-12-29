//! A window a page opened, as Windows keeps it: over tern's, which owns it,
//! and minimized with it.
// Giving a window its owner needs the HWNDs of two live GPUI windows.
#![allow(unsafe_code)]

use gpui_kit::Window;
use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::HWND;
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
