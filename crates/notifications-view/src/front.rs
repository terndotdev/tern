//! Whether tern is the frontmost app, which keeps its notifications back.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSRunningApplication};

/// Whether tern is the frontmost app, whichever of its windows, sheets or
/// panels is in front. It can be asked from any thread: off the main thread,
/// where AppKit's application may not be touched, it asks the running
/// application, which AppKit keeps in step from the main thread.
pub fn is_active() -> bool {
    match MainThreadMarker::new() {
        Some(main) => NSApplication::sharedApplication(main).isActive(),
        None => NSRunningApplication::currentApplication().isActive(),
    }
}
