//! Where the page is drawn.
//!
//! A page the window holds ([`NativeView`]) is painted here as any element
//! is, and the window places it, shows it and draws what comes after it
//! over it. A web view that places itself instead is told its place in the
//! window each time the tab lays out, so the page follows the panel as it
//! resizes and the window as it does.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::*;
use tern_preview::host::Frame;
use tern_preview::session::Session;

pub(super) fn surface(session: Rc<RefCell<Session>>, page: Option<NativeView>) -> AnyElement {
    if let Some(page) = page {
        // The page's editing keys apply while it has the keys.
        return div()
            .key_context(super::PAGE_CONTEXT)
            .size_full()
            .child(page)
            .into_any_element();
    }
    canvas(
        move |bounds, window, _| {
            // Only the part the window shows: a tab laid out past the
            // window's edge, as while the panel slides, keeps its page in it.
            let visible = bounds.intersect(&window.content_mask().bounds);
            session.borrow_mut().set_frame(Some(Frame {
                x: f32::from(visible.origin.x),
                y: f32::from(visible.origin.y),
                width: f32::from(visible.size.width),
                height: f32::from(visible.size.height),
            }));
        },
        |_, _, _, _| {},
    )
    .size_full()
    .into_any_element()
}
