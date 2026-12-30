//! The boundary between a preview tab and the platform's web view: what the
//! tab tells a web view and what a web view reports back. Everything above
//! it, the tab's state, the address bar, find in page and the local
//! servers, is the same on every platform.
//!
//! A platform plugs in one [`WebView`] and nothing else. On macOS it is
//! `WKWebView` (`tern-preview-view`'s `host/mac.rs`). Linux uses WebKitGTK
//! (`host/linux.rs`) and Windows uses WebView2 (`host/windows.rs`).
//! Other platforms get a stand-in that reports
//! [`HostEvent::Unavailable`].
//!
//! A web view may take a while to come up, as `WebView2`'s controller
//! does: it reports [`HostEvent::Ready`] once it can take calls, and
//! [`crate::session::Session`] holds what the tab asks until then. One
//! that is ready at once, as `WKWebView` is, reports it as it starts.

use std::cell::Cell;
use std::fmt;
use std::path::PathBuf;
use std::rc::Rc;

use crate::address::Target;
use crate::automation::World;
use crate::failure::Failure;
use crate::find::{Find, Found, Marks};
use crate::opening::NewWindow;
use crate::wheel::SharedWheel;
use tern_protocol::preview_automation::{Dialog, Screenshot};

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
    /// Whether it sits over all that tern draws, so nothing of tern's shows in
    /// its place while it is visible.
    fn covers(&self) -> bool {
        false
    }
    /// A native child above the window stops taking input and returns a PNG
    /// of the current viewport before the window hides it. None releases it.
    /// A page drawn by the window needs no stand-in.
    fn cover(&mut self, _picture: Option<Answer<Vec<u8>>>) {}
    /// Leave the page visible around a script dialog but give the window
    /// the keys and pointer. A child may be unable to capture a paused page.
    fn clip_dialog(&mut self, _card: Frame, _radius: f32, _menu: Option<Frame>) -> bool {
        false
    }
    /// Draws pages that follow the system's appearance dark or light, as
    /// tern's theme is.
    fn set_dark(&mut self, dark: bool);
    /// A tab override requested by an agent. Engines that apply the change
    /// asynchronously answer only after they have accepted it.
    fn request_dark(&mut self, dark: bool, answer: Answer<()>) {
        self.set_dark(dark);
        let _ = answer.send(Ok(()));
    }
    /// Loads `target` in place of what shows.
    fn load(&mut self, target: &Target);
    /// Loads `html` as the page at [`crate::navigation::PAGE_URL`], which the web
    /// view then stays on: no link or script of it leads anywhere else.
    fn load_page(&mut self, html: &str);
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
    /// Lays the page out at `size` in CSS pixels, drawn `scale` times as large
    /// so it fits where the tab has less room, or at the tab's own size.
    fn set_viewport(&mut self, size: Option<(u32, u32)>, scale: f64);
    /// An asynchronous host can refuse the change, including a return
    /// to the tab's own size. Other hosts apply it during layout.
    fn viewport_ready(&self) -> Result<bool, &'static str> {
        Ok(true)
    }
    /// Sends the wheel over the page where `wheel` says, to the page or to
    /// what the page is in ([`crate::wheel`]), or all of it to the page without
    /// one. A web view that takes the wheel from the system reports what is
    /// not the page's as [`HostEvent::Wheel`].
    fn share_wheel(&mut self, wheel: Option<SharedWheel>);
    /// Presses, drags or releases the left button in the page, for a press the
    /// window took while the page did not show yet.
    fn point(&mut self, pointer: Pointer);
    /// Runs the function with body `script` in the page and answers the text it
    /// returns, once any promise in it settles. A page that could not run it
    /// answers why.
    fn evaluate(&mut self, script: &str, world: World, answer: Answer<String>);
    /// Takes a picture of what shows of the page.
    fn picture(&mut self, detail: Detail, answer: Answer<Screenshot>);
    /// Reads the pixels of `part` of the page, in points from its top left, as
    /// many as the screen has for it. Past where the web view lays the page
    /// out there is nothing drawn to read, so the still holds less then, and
    /// says so in [`Still::part`].
    fn still(&mut self, part: Frame, answer: Answer<Still>);
    /// Answers once what the page drew so far shows on screen. A web view
    /// whose page tern draws itself shows it at once.
    fn presented(&mut self, answer: Answer<()>) {
        let _ = answer.send(Ok(()));
    }
    /// Answers the dialog the page waits on, the last [`HostEvent::Dialog`], if
    /// it still does. `text` is what a prompt gets.
    fn answer_dialog(&mut self, accept: bool, text: Option<&str>);
    /// Runs `edit` in the page, for a key such as Cmd-C that the page saw
    /// first and left, as a browser does next.
    fn edit(&mut self, edit: Edit);
}

/// The left button over a page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pointer {
    pub does: Does,
    /// Where on the page, in CSS pixels from the top left of what shows of it.
    pub at: (f32, f32),
    /// How many clicks in a row a press makes: 2 for a double click.
    pub clicks: usize,
    pub keys: Keys,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Does {
    Press,
    Drag,
    Release,
}

/// The keys held with the button.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Keys {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    /// Command on a Mac, and the Windows or Super key elsewhere.
    pub command: bool,
}

/// Where a web view sends what a call came to. The tab gives up on one that
/// takes too long.
pub type Answer<T> = tokio::sync::oneshot::Sender<Result<T, String>>;

/// The pixels of a part of a page: rows of blue, green, red and alpha bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct Still {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    /// The part of the page they hold, in points from its top left: the part
    /// asked for, cut to where the web view lays the page out.
    pub part: Frame,
}

/// How many pixels a picture has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    /// All the screen has.
    Full,
    /// At most [`PICTURE`] on a side.
    Capped,
    /// One to a CSS pixel.
    Css,
}

/// The longest side of a picture a model reads, in pixels.
pub const PICTURE: u32 = 1_280;

/// A page's request for files, from an `<input type="file">`. The web view
/// hears exactly once what was picked. A request that is dropped, as when the
/// page is left or the tab closes, tells it that nothing was.
pub struct FileRequest {
    /// Whether more than one may be picked.
    pub multiple: bool,
    /// Whether a folder is picked instead of files.
    pub folders: bool,
    answer: Cell<Option<Picked>>,
}

/// What the web view does with the files that were picked, or with none.
type Picked = Box<dyn FnOnce(&[PathBuf])>;

impl FileRequest {
    pub fn new(multiple: bool, folders: bool, answer: impl FnOnce(&[PathBuf]) + 'static) -> Self {
        Self {
            multiple,
            folders,
            answer: Cell::new(Some(Box::new(answer))),
        }
    }

    /// Hands the page `files`, or tells it that nothing was picked.
    pub fn answer(&self, files: &[PathBuf]) {
        if let Some(answer) = self.answer.take() {
            answer(files);
        }
    }
}

impl Drop for FileRequest {
    fn drop(&mut self) {
        self.answer(&[]);
    }
}

impl PartialEq for FileRequest {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl fmt::Debug for FileRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileRequest")
            .field("multiple", &self.multiple)
            .field("folders", &self.folders)
            .finish_non_exhaustive()
    }
}

/// What a web view reports, on the UI thread, in the order it happened.
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    /// It can take calls now.
    Ready,
    /// The platform has no web view tern can show.
    Unavailable,
    /// Windows has no installed WebView2 Runtime.
    WebView2Missing,
    /// What it shows changed: its address, title, load or history.
    Navigation(Navigation),
    /// The page waits for an answer ([`WebView::answer_dialog`]).
    Dialog(Dialog),
    /// Only the person may answer, never a script or a dialog command.
    Question(Rc<crate::access::Question>),
    /// The page asks for files. It goes on meanwhile.
    Files(Rc<FileRequest>),
    /// The page a load asked for came in place of the one before it.
    Committed,
    /// A document request cannot be repeated by opening its address.
    /// The browser alone owns its history entry, including any form data.
    NonGet,
    /// A page did not load. A load that another replaced is no failure.
    Failed { url: String, failure: Failure },
    /// The page asked for a link only another app opens, such as
    /// `mailto:`, which the tab hands to the desktop.
    OpenElsewhere(String),
    /// The page opened a window, and waits to hear from it.
    Opened(Rc<NewWindow>),
    /// The page asked for `url` in a tab of its own, behind it when
    /// `background` says so.
    NewTab { url: String, background: bool },
    /// The page closed the window it is in.
    Closed,
    /// The wheel turned this far over a page that left it, in points, down the
    /// page when negative.
    Wheel(f32),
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
