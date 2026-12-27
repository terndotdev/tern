//! GPUI makes a floating window transient for its parent. X11 window
//! managers can also keep it above windows of other applications.

use gpui_kit::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ClientMessageEvent, ConnectionExt, EventMask};
use x11rb::xcb_ffi::XCBConnection;

x11rb::atom_manager! {
    Atoms: AtomCookies {
        _NET_WM_STATE,
        _NET_WM_STATE_ABOVE,
    }
}

// Borrowing the native XCB connection requires a raw pointer. The borrow
// ends here, on the UI thread, while GPUI still owns the display.
#[allow(unsafe_code)]
pub(super) fn stay_shown(window: &Window) -> Option<()> {
    let display = window.display_handle().ok()?;
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let (RawDisplayHandle::Xcb(display), RawWindowHandle::Xcb(handle)) =
        (display.as_raw(), handle.as_raw())
    else {
        // A Wayland xdg_toplevel has no request for this. Keep GPUI's
        // parent relationship and let the compositor decide the order.
        return None;
    };
    // SAFETY: the handle belongs to this live window. Passing false leaves
    // the connection open for GPUI when the wrapper drops.
    let connection =
        unsafe { XCBConnection::from_raw_xcb_connection(display.connection?.as_ptr(), false) }
            .ok()?;
    let root = connection
        .setup()
        .roots
        .get(usize::try_from(display.screen).ok()?)?
        .root;
    let atoms = Atoms::new(&connection).ok()?.reply().ok()?;
    // GPUI has already mapped the window. Ask the manager to add ABOVE
    // without replacing any other state or requesting activation.
    let event = ClientMessageEvent::new(
        32,
        handle.window.get(),
        atoms._NET_WM_STATE,
        [1, atoms._NET_WM_STATE_ABOVE, 0, 1, 0],
    );
    connection
        .send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        )
        .ok()?
        .check()
        .ok()
}
