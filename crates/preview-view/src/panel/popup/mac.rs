//! A window a page opened, as AppKit keeps it: over tern's and moving with it,
//! never over another app's.
// Reading AppKit's window from GPUI's raw view handle needs `unsafe`.
#![allow(unsafe_code)]

use gpui_kit::Window;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization as _, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSView, NSWindow, NSWindowCollectionBehavior, NSWindowOrderingMode,
};
use raw_window_handle::RawWindowHandle;

/// Keeps `window` over the one behind the handle `over`, if there is one.
pub(super) fn keep_over(window: &Window, over: Option<RawWindowHandle>) {
    let (Some(child), Some(parent)) = (ns_window(window), over.and_then(behind)) else {
        return;
    };
    // Beside tern in full screen, and never full screen itself.
    child.setCollectionBehavior(NSWindowCollectionBehavior::FullScreenAuxiliary);
    // SAFETY: two live windows on the main thread, and a window just made is no
    // parent of the one it goes over.
    unsafe { parent.addChildWindow_ordered(&child, NSWindowOrderingMode::Above) };
}

/// Takes `window` off the screen at once, so macOS lets go of the key window
/// before GPUI tears it down.
pub(super) fn hide(window: &Window) {
    if let Some(window) = ns_window(window) {
        window.orderOut(None);
    }
}

/// Draws `window`'s title bar as tern's theme is rather than as macOS is.
pub(super) fn set_dark(window: &Window, dark: bool) {
    // SAFETY: names AppKit has had since macOS 10.14.
    let name = unsafe {
        if dark {
            NSAppearanceNameDarkAqua
        } else {
            NSAppearanceNameAqua
        }
    };
    if let Some(window) = ns_window(window) {
        window.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
    }
}

fn ns_window(window: &Window) -> Option<Retained<NSWindow>> {
    behind(super::window_handle(window)?)
}

fn behind(handle: RawWindowHandle) -> Option<Retained<NSWindow>> {
    let RawWindowHandle::AppKit(handle) = handle else {
        return None;
    };
    // SAFETY: the handle names the content view of a GPUI window that is alive:
    // it was read from one in the update this runs in, on the main thread.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    view.window()
}
