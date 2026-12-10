//! The boundary between a preview tab and the platform's web view: what the
//! tab tells a web view and what a web view reports back. Everything above
//! it, the tab's state, the address bar, find in page and the local
//! servers, is the same on every platform.
//!
//! A platform plugs in one [`WebView`] and nothing else. On macOS it is
//! `WKWebView` (`tern-preview-view`'s `host/mac.rs`). Linux (#487) and
//! Windows (`WebView2`, #488) add theirs beside it, in `tern-preview-view`'s
//! `host.rs`, and every other platform gets its stand-in, which reports
//! [`HostEvent::Unavailable`].
//!
//! A web view may take a while to come up, as `WebView2`'s controller
//! does: it reports [`HostEvent::Ready`] once it can take calls, and
//! [`crate::session::Session`] holds what the tab asks until then. One
//! that is ready at once, as `WKWebView` is, reports it as it starts.

use crate::address::Target;
use crate::failure::Failure;
use crate::find::{Find, Found, Marks};

/// Where the page is drawn, in the window's points from its top left.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Frame {
    pub fn is_empty(&self) -> bool {
        self.width <= 0. || self.height <= 0.
    }
}

/// An editing command for the page's field or selection, as a browser's
/// Edit menu sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// A platform's web view, made for one tab and dropped with it. Dropping it
/// takes the page off the window and frees it.
///
/// Every call comes on the UI thread, and only after the web view reported
/// [`HostEvent::Ready`]. A web view the window holds and draws beneath
/// tern's own content, as macOS's is, is placed, shown and focused by the
/// window, and takes [`WebView::set_frame`], [`WebView::set_visible`],
/// [`WebView::focus`] and [`WebView::blur`] as nothing to do.
pub trait WebView {
    /// Moves the page to `frame` in the window.
    fn set_frame(&mut self, frame: Frame);
    /// Shows or hides the page, keeping what it loaded.
    fn set_visible(&mut self, visible: bool);
    /// Draws pages that follow the system's appearance dark or light, as
    /// tern's theme is.
    fn set_dark(&mut self, dark: bool);
    /// Loads `target` in place of what shows.
    fn load(&mut self, target: &Target);
    fn go_back(&mut self);
    fn go_forward(&mut self);
    fn reload(&mut self);
    /// Stops the load under way.
    fn stop(&mut self);
    /// Runs [`crate::find::script`] for `find` and reports
    /// [`HostEvent::Found`].
    fn find(&mut self, find: &Find, marks: &Marks);
    /// Gives the page the keyboard.
    fn focus(&mut self);
    /// Gives the keyboard back to the window, for one of the tab's own
    /// fields.
    fn blur(&mut self);
    /// Runs `edit` in the page, for a key such as Cmd-C that the page saw
    /// first and left, as a browser does next.
    fn edit(&mut self, edit: Edit);
}

/// What a web view reports, on the UI thread, in the order it happened.
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    /// It can take calls now.
    Ready,
    /// The platform has no web view tern can show.
    Unavailable,
    /// What it shows changed: its address, title, load or history.
    Navigation(Navigation),
    /// A page did not load. A load that another replaced is no failure.
    Failed { url: String, failure: Failure },
    /// The page asked for a link only another app opens, such as
    /// `mailto:`, which the tab hands to macOS.
    OpenElsewhere(String),
    /// What a find answered. A page that could not run it answers nothing.
    Found(Option<Found>),
    /// The page took the keyboard, as when it is clicked. The tab takes
    /// the window's focus with it, so its shortcuts reach it.
    Focused,
}

/// What a web view shows, read whole each time anything in it changes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Navigation {
    /// Its address, none for a blank page.
    pub url: Option<String>,
    pub title: String,
    pub loading: bool,
    /// How far the load is, from 0 to 1.
    pub progress: f64,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

/// Where a web view sends what it reports. The tab reads them on the UI
/// thread in the order they were sent.
pub type HostEvents = tokio::sync::mpsc::UnboundedSender<HostEvent>;
