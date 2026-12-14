//! Uses the compositor's activation token from a notification click on
//! Wayland. X11 uses the normal window activation request.

// Wrapping GPUI's raw Wayland display and surface pointers needs `unsafe`.
// Both come from the same window, and the wrappers stay within its borrow.
#![allow(unsafe_code)]

use gpui_kit::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry::WlRegistry, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

struct State;
delegate_noop!(State: ignore XdgActivationV1);

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

pub(super) fn activate(window: &Window, token: Option<&str>) {
    let Ok(handle) = window.display_handle() else {
        return;
    };
    match handle.as_raw() {
        RawDisplayHandle::Wayland(display) => {
            if let Some(token) = token.filter(|token| !token.is_empty()) {
                activate_wayland(window, display, token);
            }
        }
        RawDisplayHandle::Xcb(_) | RawDisplayHandle::Xlib(_) => window.activate_window(),
        _ => {}
    }
}

fn activate_wayland(
    window: &Window,
    display: raw_window_handle::WaylandDisplayHandle,
    token: &str,
) -> Option<()> {
    let RawWindowHandle::Wayland(surface) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    // SAFETY: the display and surface belong to this live GPUI window.
    // The guest backend borrows the display, and all wrappers drop here.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    // SAFETY: the window handle points to a live wl_surface on this display.
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast()) }
        .ok()?;
    let surface = WlSurface::from_id(&connection, id).ok()?;
    let (globals, queue) = registry_queue_init::<State>(&connection).ok()?;
    let activation = globals.bind::<XdgActivationV1, _, _>(&queue.handle(), 1..=1, ());
    globals.destroy();
    let activation = activation.ok()?;
    activation.activate(token.to_owned(), &surface);
    activation.destroy();
    connection.flush().ok()
}
