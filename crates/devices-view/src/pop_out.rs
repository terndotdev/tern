//! A screen's separate window stays above other apps' windows, on every
//! Space and over an app in full screen, as upstream's preview window does,
//! and keeps showing while tern is in the background. Its title bar is light
//! or dark as tern is, and it hides at once when tern lets go of it.
// Sending AppKit messages through GPUI's raw view handle needs `unsafe`.
// We borrow the window on the main thread and use the signatures
// AppKit declares for the selectors below.
#![allow(unsafe_code)]

use gpui_kit::Window;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{class, msg_send};
use objc2_foundation::NSString;
use raw_window_handle::RawWindowHandle;

/// `NSWindowCollectionBehaviorCanJoinAllSpaces`.
const ALL_SPACES: usize = 1 << 0;
/// `NSWindowCollectionBehaviorFullScreenAuxiliary`: shown beside an app in
/// full screen, and never full screen itself.
const FULL_SCREEN_AUXILIARY: usize = 1 << 8;

/// Keeps `window` on screen when tern is not the active app and on the
/// Space the user is on. GPUI floats a window as an AppKit panel, which
/// hides on deactivation unless told not to.
pub fn stay_shown(window: &Window) {
    with_ns_window(window, |ns_window| {
        // SAFETY: `setHidesOnDeactivate:` and `setCollectionBehavior:` are
        // NSWindow methods taking a BOOL and an NSUInteger.
        unsafe {
            let _: () = msg_send![ns_window, setHidesOnDeactivate: Bool::NO];
            let _: () = msg_send![
                ns_window,
                setCollectionBehavior: ALL_SPACES | FULL_SCREEN_AUXILIARY
            ];
        }
    });
}

/// Takes `window` off the screen at once, as AppKit's `orderOut:` does, so
/// it stops being the key window and macOS moves what watches the key
/// window elsewhere before GPUI tears the window down.
pub fn hide(window: &Window) {
    with_ns_window(window, |ns_window| {
        // SAFETY: `orderOut:` is an NSWindow method taking the sender, an
        // object or nil.
        unsafe {
            let _: () = msg_send![ns_window, orderOut: std::ptr::null::<AnyObject>()];
        }
    });
}

/// Draws `window`'s title bar light or dark, as tern's theme is rather
/// than as macOS is.
pub fn set_dark(window: &Window, dark: bool) {
    let name = NSString::from_str(if dark {
        "NSAppearanceNameDarkAqua"
    } else {
        "NSAppearanceNameAqua"
    });
    with_ns_window(window, |ns_window| {
        let appearance_class: &AnyClass = class!(NSAppearance);
        // SAFETY: `appearanceNamed:` is an NSAppearance class method taking
        // an NSString and returning an autoreleased appearance or nil, and
        // `setAppearance:` an NSWindow method taking one or nil.
        unsafe {
            let appearance: *mut AnyObject = msg_send![appearance_class, appearanceNamed: &*name];
            let _: () = msg_send![ns_window, setAppearance: appearance];
        }
    });
}

/// Runs `f` with the AppKit window behind `window`.
fn with_ns_window(window: &Window, f: impl FnOnce(&AnyObject)) {
    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    let view = handle.ns_view.as_ptr().cast::<AnyObject>();
    // SAFETY: the handle names the live content view of `window`, on the
    // main thread, where GPUI builds and draws windows; `window` is an
    // NSView method returning its window or nil.
    let ns_window: *mut AnyObject = unsafe { msg_send![view, window] };
    // SAFETY: a non-nil window outlives this call, as its view does.
    if let Some(ns_window) = unsafe { ns_window.as_ref() } {
        f(ns_window);
    }
}
