//! The web view each platform gives a preview tab, behind
//! [`tern_preview::host::WebView`].
//!
//! macOS hosts WKWebView as a GPUI `NativeView`. Linux renders WebKitGTK into
//! an offscreen window and the panel paints its pixels. Both let GPUI draw
//! its own UI above the page. Windows shows tabs in a child HWND and
//! draws private pages from the hidden controller's pixels.

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(any(windows, test))]
mod png;
mod unavailable;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub(crate) use linux as raster;
#[cfg(windows)]
pub(crate) use windows::inline as raster;

/// WebView2 uses a private profile for inline pages and media emulation for tabs.
pub(crate) const INLINE_APPEARANCE: bool = PAGE_APPEARANCE;

/// A WebView2 controller keeps the same private profile for its entire
/// lifetime, including navigations to other attachments at PAGE_URL.
pub(crate) const REUSE_PAINTER: bool = !cfg!(windows);

use gpui_kit::{App, NativeView, Window};
use tern_preview::host::{HostEvent, HostEvents, WebView};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// For `tests/mac_web_view.rs`, which has web views of its own.
#[cfg(target_os = "macos")]
#[doc(hidden)]
pub use mac::{MacWebView, page_delegate, page_view};
pub use unavailable::Unavailable;

/// This platform has a web view tern can show, so the panel offers the
/// browser.
pub const SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "macos", windows));

/// The window draws tern's menus, popovers and dialogs over the page, so
/// the page shows under them. Elsewhere the page sits over the window and
/// hides while one is open.
pub const COMPOSITED: bool = cfg!(any(target_os = "linux", target_os = "macos"));

/// Each supported engine takes a frame even before its tab first shows.
pub const SIZED_HIDDEN: bool = SUPPORTED;

/// WebKitGTK reads page media queries from the default GTK display even
/// when each view has its own display. Never use that setting for a tab.
pub const PAGE_APPEARANCE: bool = cfg!(any(target_os = "macos", windows));

/// The two kinds of shared data the person can clear. A site's own Cache
/// Storage (used by service workers) belongs to the site, not the HTTP cache.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BrowserData {
    Sites,
    Cache,
}

/// Starts clearing only the browser tabs' store. The engine may need a live
/// event loop or controller even when the last tab has closed.
pub(crate) fn clear(
    data: BrowserData,
    window: &mut Window,
    cx: &mut App,
) -> Option<gpui_kit::Task<bool>> {
    #[cfg(not(windows))]
    let _ = window;
    #[cfg(target_os = "linux")]
    return linux::clear(data, cx);
    #[cfg(target_os = "macos")]
    return mac::clear(data, cx);
    #[cfg(windows)]
    return windows::clear(data, window, cx);
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (data, cx);
        None
    }
}

/// A tab's web view, and the handle that shows it in the window when the
/// window holds it.
pub struct Host {
    pub web_view: Box<dyn WebView>,
    /// Painted where the page goes; none for a web view that places itself.
    pub page: Option<NativeView>,
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) raster: Option<raster::PendingPage>,
}

impl Host {
    /// One that shows `web_view`, which places itself.
    pub fn over(web_view: Box<dyn WebView>) -> Self {
        Self {
            web_view,
            page: None,
            #[cfg(any(target_os = "linux", windows))]
            raster: None,
        }
    }
}

/// Makes a [`Host`] in a window, or none where the window gives it no place.
type Attach = Box<dyn FnOnce(&mut Window, &mut App) -> Option<Host>>;

/// The web view of a window a page opened, in no window yet, made for the page
/// that asked. Its page loads already, and what it reports waits here.
pub struct Opened {
    attach: Attach,
    events: UnboundedReceiver<HostEvent>,
    /// Its window shows. One of a page out of sight stays out of sight.
    pub shows: bool,
}

impl Opened {
    pub fn new(
        events: UnboundedReceiver<HostEvent>,
        shows: bool,
        attach: impl FnOnce(&mut Window, &mut App) -> Option<Host> + 'static,
    ) -> Self {
        Self {
            attach: Box::new(attach),
            events,
            shows,
        }
    }

    /// Puts it in `window`.
    pub(crate) fn attach(
        self,
        window: &mut Window,
        cx: &mut App,
    ) -> (Host, UnboundedReceiver<HostEvent>) {
        if let Some(host) = (self.attach)(window, cx) {
            return (host, self.events);
        }
        let (sender, events) = unbounded_channel();
        (Host::over(Box::new(Unavailable::new(sender))), events)
    }
}

/// What a web view is for, which every platform's follows alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shows {
    /// A tab of the browser panel.
    Tab,
    /// A page of an agent's among the text of the conversation.
    Conversation,
    /// A page of an agent's over the whole window.
    WholeWindow,
    /// A page of an agent's out of sight, for the agent to look at.
    Unseen,
}

impl Shows {
    /// Whether a pinch makes all that it shows larger, as in a browser, where
    /// nothing but the page is there to be made larger. A page among the text
    /// of the conversation looks like part of it, so it keeps its size.
    #[cfg(target_os = "macos")]
    fn grows(self) -> bool {
        match self {
            Self::Tab | Self::WholeWindow => true,
            Self::Conversation | Self::Unseen => false,
        }
    }

    /// Where its pages keep what they store, such as cookies.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn storage(self) -> Storage {
        match self {
            Self::Tab => Storage::Shared,
            Self::Conversation | Self::WholeWindow | Self::Unseen => Storage::None,
        }
    }
}

/// Where a web view keeps what its pages store, such as cookies.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Storage {
    /// With every tab's.
    Shared,
    /// Nowhere: it starts with nothing and leaves nothing.
    None,
}

/// A web view in `window` for what it `shows`, reporting to `events`. It
/// reports [`tern_preview::host::HostEvent::Ready`] once it can take calls, or
/// [`tern_preview::host::HostEvent::Unavailable`].
pub fn open(window: &mut Window, cx: &mut App, events: HostEvents, shows: Shows) -> Host {
    #[cfg(target_os = "macos")]
    if let Some((web_view, page)) = mac::MacWebView::open(window, cx, events.clone(), shows) {
        return Host {
            web_view: Box::new(web_view),
            page: Some(page),
        };
    }
    #[cfg(target_os = "linux")]
    if let Some((web_view, raster)) = linux::LinuxWebView::open(cx, events.clone(), shows) {
        return Host {
            web_view: Box::new(web_view),
            page: None,
            raster: Some(raster),
        };
    }
    #[cfg(windows)]
    let web_view: Box<dyn WebView> = {
        use windows::{OpenError, WindowsWebView};

        let event = match WindowsWebView::open(window, cx, events.clone(), shows, None) {
            Ok(mut view) => {
                return Host {
                    raster: view.raster.take(),
                    web_view: Box::new(view),
                    page: None,
                };
            }
            Err(OpenError::MissingRuntime) => HostEvent::WebView2Missing,
            Err(OpenError::Unavailable) => HostEvent::Unavailable,
        };
        Box::new(Unavailable::with_event(events, event))
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = (window, cx, shows);
    #[cfg(not(windows))]
    let web_view = Box::new(Unavailable::new(events));
    Host::over(web_view)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
#[test]
fn only_browser_tabs_share_storage() {
    assert_eq!(Shows::Tab.storage(), Storage::Shared);
    for shows in [Shows::Unseen, Shows::Conversation, Shows::WholeWindow] {
        assert_eq!(shows.storage(), Storage::None);
    }
}

#[cfg(windows)]
pub use windows::clear_certificate_actions;

/// The cookies are already gone. Report separately what could not be reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetError {
    Storage,
    Restart,
}

/// Finish a successful site-data clear on the UI thread, even with no tabs.
/// On Windows await clear_certificate_actions first. Notify tabs and report
/// success only after this task succeeds.
pub fn forget_certificates(cx: &mut App) -> gpui_kit::Task<Result<(), ResetError>> {
    if tern_preview::access::clear_certificates().is_err() {
        return gpui_kit::Task::ready(Err(ResetError::Storage));
    }
    #[cfg(target_os = "linux")]
    return linux::reset::release(cx);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        gpui_kit::Task::ready(Ok(()))
    }
}
