//! The web view each platform gives a preview tab, behind
//! [`tern_preview::host::WebView`].
//!
//! macOS has `WKWebView` (`host/mac.rs`), which the window draws beneath
//! tern's own content through GPUI's [`NativeView`]. Linux (#487) and
//! Windows (`WebView2`, #488) plug in here: a module of their own beside
//! `mac.rs`, a branch in [`open`], and [`SUPPORTED`] turned on for them. A
//! web view the window can hold as a [`NativeView`] comes with one; one it
//! cannot, such as a child window of the platform's own, comes without and
//! places and shows itself from the calls the tab makes, and [`COMPOSITED`]
//! stays off for it so the page hides while tern draws something over it.
//! Nothing above this file changes: the tab's state, address bar, find bar
//! and local servers are the same on every platform. Until a platform has
//! one, the tab opens [`Unavailable`] and says so.

#[cfg(target_os = "macos")]
mod mac;
mod unavailable;

use gpui_kit::{App, NativeView, Window};
use tern_preview::host::{HostEvents, WebView};

pub use unavailable::Unavailable;

/// This platform has a web view tern can show, so the panel offers the
/// browser.
pub const SUPPORTED: bool = cfg!(target_os = "macos");

/// The window draws tern's menus, popovers and dialogs over the page, so
/// the page shows under them. Elsewhere the page sits over the window and
/// hides while one is open.
pub const COMPOSITED: bool = cfg!(target_os = "macos");

/// A tab's web view, and the handle that shows it in the window when the
/// window holds it.
pub struct Host {
    pub web_view: Box<dyn WebView>,
    /// Painted where the page goes; none for a web view that places itself.
    pub page: Option<NativeView>,
}

/// A web view for a tab in `window`, reporting to `events`. It reports
/// [`tern_preview::host::HostEvent::Ready`] once it can take calls, or
/// [`tern_preview::host::HostEvent::Unavailable`].
pub fn open(window: &mut Window, cx: &mut App, events: HostEvents) -> Host {
    #[cfg(target_os = "macos")]
    if let Some((web_view, page)) = mac::MacWebView::open(window, cx, events.clone()) {
        return Host {
            web_view: Box::new(web_view),
            page: Some(page),
        };
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (window, cx);
    Host {
        web_view: Box::new(Unavailable::new(events)),
        page: None,
    }
}
