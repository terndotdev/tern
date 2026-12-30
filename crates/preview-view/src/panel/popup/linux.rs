//! Where a window a page opened is, on X11. GPUI does not tell the window manager
//! that the place it makes a window at is meant, so each puts it where it likes,
//! and GPUI may be told of a place within the frame around it. On Wayland no
//! window knows or says where it is, so there is nothing here for one.
// Asking over GPUI's own XCB connection needs its raw pointer.
#![allow(unsafe_code)]

use gpui_kit::{Bounds, Pixels, Point, Window, point, px, size};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use x11rb::connection::Connection as _;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{AtomEnum, ConfigureWindowAux, ConnectionExt as _};
use x11rb::xcb_ffi::XCBConnection;

x11rb::atom_manager! {
    Atoms: AtomCookies {
        _NET_FRAME_EXTENTS,
        _NET_WORKAREA,
    }
}

/// GPUI's connection, `window` in it and the window of the whole screen.
fn x11(window: &Window) -> Option<(XCBConnection, u32, u32)> {
    let display = window.display_handle().ok()?.as_raw();
    let handle = HasWindowHandle::window_handle(window).ok()?.as_raw();
    let (RawDisplayHandle::Xcb(display), RawWindowHandle::Xcb(handle)) = (display, handle) else {
        return None;
    };
    // SAFETY: the connection is that of a live window. `false` leaves it open
    // for GPUI once this goes away, before the update it is read in ends.
    let connection =
        unsafe { XCBConnection::from_raw_xcb_connection(display.connection?.as_ptr(), false) };
    let connection = connection.ok()?;
    let screen = usize::try_from(display.screen).ok()?;
    let root = connection.setup().roots.get(screen)?.root;
    Some((connection, handle.window.get(), root))
}

/// Moves `window`, which GPUI has shown, so that its title bar starts at `at`.
pub(super) fn put(window: &Window, at: Point<Pixels>) -> Option<()> {
    let (connection, id, _) = x11(window)?;
    let there = |side: Pixels| (f32::from(side) * window.scale_factor()).round() as i32;
    let there = ConfigureWindowAux::new().x(there(at.x)).y(there(at.y));
    let moved = connection.configure_window(id, &there).ok()?;
    moved.check().ok()
}

/// The numbers `id` has as its property `name`, or none.
fn numbers(connection: &XCBConnection, id: u32, name: u32) -> Vec<u32> {
    let asked = connection.get_property(false, id, name, AtomEnum::CARDINAL, 0, 4);
    let answer = asked.ok().and_then(|asked| asked.reply().ok());
    let numbers = answer.as_ref().and_then(|answer| answer.value32());
    numbers.into_iter().flatten().collect()
}

/// Where the frame of `window` starts, or its page while it has no frame yet.
pub(super) fn standing(window: &Window) -> Option<Point<Pixels>> {
    let (connection, id, root) = x11(window)?;
    let page = connection.translate_coordinates(id, root, 0, 0).ok()?;
    let page = page.reply().ok()?;
    let name = Atoms::new(&connection).ok()?.reply().ok()?;
    let sides = numbers(&connection, id, name._NET_FRAME_EXTENTS);
    // Left, right, top and bottom.
    let (left, top) = match sides[..] {
        [left, _, top, _] => (left, top),
        _ => (0, 0),
    };
    let start = |page: i16, side: u32| px((f32::from(page) - side as f32) / window.scale_factor());
    Some(point(start(page.dst_x, left), start(page.dst_y, top)))
}

/// Where `window` is, and what windows have of the monitor it is on. GPUI takes
/// all monitors for one screen, with the desktop's panels.
pub(super) fn around(window: &Window) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
    let over = Bounds::new(standing(window)?, window.bounds().size);
    let (connection, _, root) = x11(window)?;
    let points = |x: f32, y: f32, width: f32, height: f32| {
        let scale = window.scale_factor();
        let at = point(px(x / scale), px(y / scale));
        Bounds::new(at, size(px(width / scale), px(height / scale)))
    };
    let monitors = connection.randr_get_monitors(root, true).ok()?;
    let mut monitors = monitors.reply().ok()?.monitors.into_iter().map(|it| {
        let (x, y) = (f32::from(it.x), f32::from(it.y));
        points(x, y, f32::from(it.width), f32::from(it.height))
    });
    let monitor = monitors.find(|monitor| monitor.contains(&over.center()))?;
    let name = Atoms::new(&connection).ok()?.reply().ok()?;
    // Of every monitor together, and once for each desktop, of which this is the
    // first: panels are the same on all.
    let free = match numbers(&connection, root, name._NET_WORKAREA)[..] {
        [x, y, width, height] => points(x as f32, y as f32, width as f32, height as f32),
        _ => monitor,
    };
    let free = Some(monitor.intersect(&free)).filter(|free| !free.is_empty());
    Some((over, free.unwrap_or(monitor)))
}
