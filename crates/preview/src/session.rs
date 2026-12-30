//! One preview tab's state over its web view, as upstream's `PreviewView`
//! keeps it: what it was asked to load, what the page reports, a load that
//! failed, and the find bar.
//!
//! The tab decides here when the page shows: once the web view is ready,
//! while the tab shows and is not covered, with a page loaded and no
//! failure in its place. The empty tab, a failure and the platform's want
//! of a web view are drawn by the tab itself.

mod history;
mod window;

use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::SystemTime;

use tern_protocol::preview_automation::{Dialog, Screenshot};
use tokio::sync::oneshot;

use crate::access::{Pending, Question, Wants, origin};
use crate::address::Target;
use crate::automation::World;
use crate::failure::Failure;
use crate::find::{Find, FindBar, Marks};
use crate::host::{Detail, Edit, FileRequest, Frame, HostEvent, Navigation, WebView};
use crate::reopen::{Reopen, place, same_page};

/// Whether the web view can take calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    Starting,
    Ready,
    /// The platform has no web view tern can show.
    Unavailable,
    /// The browser engine must be installed before the tab can load.
    WebView2Missing,
}

/// A call the tab made before its web view was ready.
#[derive(Debug, Clone)]
enum Call {
    Load(Target),
    Back,
    Forward,
    Reload,
    Stop,
    Find(Find, Marks),
    Focus,
}

/// How far the load the tab started last is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// The web view has not begun, or turned the address down.
    Idle,
    /// It asks the site, with the page before it still there.
    Loading,
    /// The page came and is not whole yet.
    Committed,
    Loaded,
}

/// Where the load the tab started last came out.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Landing {
    /// It is on its way, or it failed.
    Pending,
    /// Its page came at this address, which need not be the one asked for: a
    /// site sends a link elsewhere, and WebKit spells a file's name its own
    /// way, such as a Korean one in decomposed letters.
    At(String),
    /// No page came for it, and the tab has another: it moved within the page
    /// that is there, was a download, or was left by going back.
    Nowhere,
}

/// How far the web view is to its first page, or the first since one did not
/// load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum First {
    /// None came yet.
    Awaited,
    /// Its load ended with none, as when it is stopped.
    Missed,
    Came,
}

pub struct Session {
    view: Box<dyn WebView>,
    readiness: Readiness,
    pending: Vec<Call>,
    frame: Option<Frame>,
    /// A selected tab still gets layout passes under a menu.
    shown: bool,
    covered: bool,
    dark: Option<bool>,
    /// Whether the page shows now, as last told to the web view.
    visible: Option<bool>,
    /// What the tab loaded last, from the address bar or a local server.
    target: Option<Target>,
    navigation: Navigation,
    /// The address of the page that came last ([`Session::shown_address`]).
    arrived: Option<String>,
    history: history::History,
    /// The page the last load asked for came.
    committed: bool,
    landing: Landing,
    /// When the file the tab loaded was last written, as it was read.
    written: Option<SystemTime>,
    /// Some page came and is still there, whatever a later load came to.
    document: bool,
    /// Unlike `document`, starts over with a new web view.
    first: First,
    /// The page was given the keys while its web view hid until it came.
    focus_waits: bool,
    /// The size the page has of its own, and how large it is drawn.
    viewport: (Option<(u32, u32)>, f64),
    failure: Option<(String, Failure)>,
    /// What the page waits on, and runs no script until it is answered.
    dialog: Option<Dialog>,
    question: Pending,
    /// The files the page asks for, until they are picked or it is left.
    files: Option<Rc<FileRequest>>,
    find: FindBar,
    /// The page moved on since the find bar searched it, so it searches
    /// again once the page loads.
    search_again: bool,
}

impl Session {
    pub fn new(view: Box<dyn WebView>) -> Self {
        Self {
            view,
            readiness: Readiness::Starting,
            pending: Vec::new(),
            frame: None,
            shown: false,
            covered: false,
            dark: None,
            visible: None,
            target: None,
            navigation: Navigation::default(),
            arrived: None,
            history: history::History::default(),
            committed: false,
            landing: Landing::Nowhere,
            written: None,
            document: false,
            first: First::Awaited,
            focus_waits: false,
            viewport: (None, 1.),
            failure: None,
            dialog: None,
            question: Pending::default(),
            files: None,
            find: FindBar::default(),
            search_again: false,
        }
    }

    /// Disconnects a hidden browser. Keep the address, title and last
    /// landing for tab matching while no document is attached.
    pub fn replace_view(&mut self, view: Box<dyn WebView>) {
        self.question.clear();
        self.view = view;
        self.readiness = Readiness::Starting;
        self.pending.clear();
        self.visible = None;
        self.first = First::Awaited;
        self.committed = false;
        self.history.discard();
        self.navigation.loading = false;
        self.find.found = None;
        self.search_again = self.find.open && !self.find.query.is_empty();
    }

    /// A new signed address for the same file replaces the old link.
    pub fn renew(&mut self, target: Target) {
        self.target = Some(target.clone());
        self.landing = Landing::Pending;
        self.resume(target);
    }

    /// Reload the page where the user left it. Keep the original requested
    /// address as well, so a link which redirected still finds this tab.
    pub fn resume(&mut self, target: Target) {
        self.document = false;
        self.first = First::Awaited;
        self.failure = None;
        self.written = written(&target);
        self.call(Call::Load(target));
        self.sync_visible();
    }

    /// Takes what the web view reported. Returns a link the page asked
    /// another app to open, for the tab to hand to macOS.
    pub fn apply(&mut self, event: HostEvent, marks: &Marks) -> Option<String> {
        match event {
            HostEvent::Ready => {
                if self.readiness != Readiness::Starting {
                    return None;
                }
                self.readiness = Readiness::Ready;
                if let Some(dark) = self.dark {
                    self.view.set_dark(dark);
                }
                if self.viewport.0.is_some() {
                    self.apply_viewport();
                } else if let Some(frame) = self.frame {
                    self.view.set_frame(frame);
                }
                let mut focus = false;
                for call in std::mem::take(&mut self.pending) {
                    if matches!(call, Call::Focus) {
                        focus = true;
                    } else {
                        self.run(call);
                    }
                }
                self.sync_visible();
                if focus {
                    self.run(Call::Focus);
                }
            }
            HostEvent::Unavailable | HostEvent::WebView2Missing => {
                self.question.clear();
                self.readiness = if event == HostEvent::WebView2Missing {
                    Readiness::WebView2Missing
                } else {
                    Readiness::Unavailable
                };
                self.pending.clear();
            }
            HostEvent::Navigation(navigation) => {
                if navigation.url != self.navigation.url {
                    if let Some(question) = self.question.get()
                        && matches!(question.wants, Wants::Permission(_))
                        && navigation.url.as_deref().and_then(origin).as_ref()
                            != Some(&question.site)
                    {
                        self.question.clear();
                    }
                    self.find.found = None;
                    self.search_again = self.find.open && !self.find.query.is_empty();
                }
                if navigation.loading && !self.navigation.loading {
                    self.question.clear();
                    // A load the page started itself, as a link, clears an
                    // earlier failure.
                    self.failure = None;
                }
                self.first = match (self.first, self.navigation.loading, navigation.loading) {
                    (First::Awaited, true, false) => First::Missed,
                    (First::Missed, false, true) => First::Awaited,
                    (first, ..) => first,
                };
                self.navigation = navigation;
                self.move_within_site();
                if !self.navigation.loading
                    && self.document
                    && self.failure.is_none()
                    && let Some(page) = self.resume_target()
                {
                    self.history.visit(page, &self.navigation);
                }
                self.history.buttons(&mut self.navigation);
                if !self.navigation.loading && self.document {
                    self.leave_load();
                }
                if self.search_again && !self.navigation.loading {
                    self.search_again = false;
                    let query = self.find.query.clone();
                    self.call(Call::Find(Find::Search(query), marks.clone()));
                }
                self.sync_visible();
            }
            HostEvent::Question(question) => {
                let current = match question.wants {
                    Wants::Permission(_) => {
                        self.document
                            && self.failure.is_none()
                            && self.navigation.url.as_deref().and_then(origin).as_ref()
                                == Some(&question.site)
                    }
                    Wants::Certificate(_) => self.failure().is_some_and(|(url, why)| {
                        *why == Failure::Certificate
                            && url::Url::parse(url)
                                .is_ok_and(|u| u.host_str() == Some(&question.site))
                    }),
                };
                if current && self.dialog.is_none() {
                    self.question.show(question);
                } else {
                    question.cancel();
                }
            }
            HostEvent::Dialog(dialog) => {
                self.question.clear();
                self.dialog = Some(dialog);
            }
            HostEvent::Files(request) => self.files = Some(request),
            HostEvent::NonGet => self.history.keep_native(),
            HostEvent::Committed => {
                self.question.clear();
                self.files = None;
                if self.landing == Landing::Pending {
                    let url = self.navigation.url.clone();
                    self.landing = url.map_or(Landing::Nowhere, Landing::At);
                }
                self.arrived.clone_from(&self.navigation.url);
                self.committed = true;
                self.document = true;
                self.first = First::Came;
                if !self.navigation.loading
                    && let Some(page) = self.resume_target()
                {
                    self.history.visit(page, &self.navigation);
                    self.history.buttons(&mut self.navigation);
                }
                self.sync_visible();
            }
            HostEvent::Failed { url, failure } => {
                self.question.clear();
                self.answer_dialog(false, None);
                self.files = None;
                self.failure = Some((url, failure));
                self.document = false;
                self.first = First::Awaited;
                self.navigation.loading = false;
                self.sync_visible();
            }
            HostEvent::OpenElsewhere(url) => return Some(url),
            // The tab answers these: they change nothing of its page.
            HostEvent::Focused
            | HostEvent::Wheel(_)
            | HostEvent::Opened(_)
            | HostEvent::NewTab { .. } => {}
            HostEvent::Closed => self.question.clear(),
            HostEvent::Found(found) => {
                if self.find.open {
                    self.find.found = Some(found.unwrap_or_default());
                }
            }
        }
        None
    }

    pub fn readiness(&self) -> Readiness {
        self.readiness
    }

    /// Loads `target`, from the address bar or a local server.
    pub fn load(&mut self, target: Target) {
        self.history.new_load();
        self.target = Some(target.clone());
        self.failure = None;
        self.committed = false;
        self.landing = Landing::Pending;
        self.written = written(&target);
        self.call(Call::Load(target));
        self.sync_visible();
    }

    /// How far the last [`Session::load`] is. A failed one says so in
    /// [`Session::failure`].
    pub fn progress(&self) -> Progress {
        match (self.committed, self.navigation.loading) {
            (true, false) => Progress::Loaded,
            (true, true) => Progress::Committed,
            (false, true) => Progress::Loading,
            (false, false) => Progress::Idle,
        }
    }

    /// Whether the first page of the web view is on its way, or the first since
    /// one did not load. The tab has none to show meanwhile.
    pub fn awaits_page(&self) -> bool {
        let coming = match self.readiness {
            Readiness::Starting => true,
            Readiness::Ready => self.navigation.loading,
            Readiness::Unavailable | Readiness::WebView2Missing => false,
        };
        coming && !self.is_blank() && self.failure.is_none() && self.first == First::Awaited
    }

    /// Whether loading `target` only moves within the page that is there, to
    /// another `#fragment`, which starts no load.
    pub fn moves_within(&self, target: &Target) -> bool {
        let there = self
            .navigation
            .url
            .as_deref()
            .filter(|_| self.document && !self.navigation.loading && self.failure.is_none());
        let asked = target.address();
        let Some((page, _)) = asked.split_once('#') else {
            return false;
        };
        there.is_some_and(|there| there.split('#').next() == Some(page))
    }

    /// How the tab shows `asked` again when it has that page, or none when it
    /// is blank or has another one. The page it has is the one there now,
    /// wherever the user went in the tab. That page also counts as the one the
    /// tab was asked for while it is still where that load came out.
    pub fn reopens(&self, asked: &Target) -> Option<Reopen> {
        if matches!(
            self.readiness,
            Readiness::Unavailable | Readiness::WebView2Missing
        ) {
            // This tab gets no web view any more. A new one asks for it again,
            // as after the user installed WebView2.
            return None;
        }
        let address = asked.address();
        let here = self.page_url();
        let still_there = match &self.landing {
            Landing::Pending => true,
            Landing::At(landed) => here.is_some_and(|here| same_page(landed, here)),
            Landing::Nowhere => false,
        };
        let loaded = self
            .target
            .as_ref()
            .filter(|_| still_there)
            .map(Target::address);
        let mut names = here.into_iter().chain(loaded.as_deref());
        if !names.any(|name| same_page(name, &address)) {
            return None;
        }
        let no_page = !self.document && !self.navigation.loading;
        let elsewhere = place(&address)
            .is_some_and(|asked| here.or(loaded.as_deref()).and_then(place) != Some(asked));
        Some(if no_page || elsewhere || self.rereads(asked) {
            Reopen::Load
        } else {
            Reopen::Show
        })
    }

    /// The page that comes next is not the last load's.
    fn leave_load(&mut self) {
        if self.landing == Landing::Pending {
            self.landing = Landing::Nowhere;
        }
    }

    /// Whether the file `asked` names, which the tab has, shows as asked only
    /// once it is read again: it was written since, as by an agent, or its
    /// page may read another folder now.
    fn rereads(&self, asked: &Target) -> bool {
        let Target::File { path, root } = asked else {
            return false;
        };
        match &self.target {
            Some(Target::File {
                path: loaded,
                root: allowed,
            }) => allowed != root || (loaded == path && self.written != written(asked)),
            _ => true,
        }
    }

    /// The address that failed, else the page's. Unlike [`Self::address`], a
    /// load that came to nothing does not count as one.
    pub fn page_url(&self) -> Option<&str> {
        match &self.failure {
            Some((url, _)) => Some(url),
            None => self.navigation.url.as_deref(),
        }
    }

    /// Runs `script` in the page ([`WebView::evaluate`]).
    pub fn evaluate(
        &mut self,
        script: &str,
        world: World,
    ) -> oneshot::Receiver<Result<String, String>> {
        let (answer, answered) = oneshot::channel();
        if self.readiness == Readiness::Ready {
            self.view.evaluate(script, world, answer);
        } else {
            let _ = answer.send(Err("The tab is still starting.".to_owned()));
        }
        answered
    }

    /// Takes a picture of the page ([`WebView::picture`]).
    pub fn picture(&mut self, detail: Detail) -> oneshot::Receiver<Result<Screenshot, String>> {
        let (answer, answered) = oneshot::channel();
        if self.readiness == Readiness::Ready {
            self.view.picture(detail, answer);
        } else {
            let _ = answer.send(Err("The tab is still starting.".to_owned()));
        }
        answered
    }

    /// Answers once what the page drew so far shows ([`WebView::presented`]).
    pub fn presented(&mut self) -> oneshot::Receiver<Result<(), String>> {
        let (answer, answered) = oneshot::channel();
        self.view.presented(answer);
        answered
    }

    pub fn question(&self) -> Option<&Rc<Question>> {
        self.question.get()
    }

    /// Check what the button was drawn for again at the time of the click.
    pub fn answer_question(&mut self, drawn: &Question, allow: bool) -> std::io::Result<()> {
        if self.question.answer(drawn, allow)?
            && allow
            && matches!(drawn.wants, Wants::Certificate(_))
            && let Some((url, Failure::Certificate)) = self.failure.take()
        {
            self.load(Target::Web(url));
        }
        Ok(())
    }

    pub fn dialog(&self) -> Option<&Dialog> {
        self.dialog.as_ref()
    }

    /// Answers the dialog the page waits on, if any. Says whether one was.
    pub fn answer_dialog(&mut self, accept: bool, text: Option<&str>) -> bool {
        let waited = self.dialog.take().is_some();
        if waited {
            self.view.answer_dialog(accept, text);
        }
        waited
    }

    /// Whether the page waits for files to be picked. Unlike with a dialog, its
    /// scripts still run.
    pub fn asks_for_files(&self) -> bool {
        self.files.is_some()
    }

    /// Hands the page the `files` picked for `request`, none when the user
    /// canceled. A page that was left since, or asked again, gets nothing.
    pub fn answer_files(&mut self, request: &Weak<FileRequest>, files: &[PathBuf]) {
        let open = self
            .files
            .take_if(|open| std::ptr::eq(Rc::as_ptr(open), request.as_ptr()));
        if let Some(open) = open {
            open.answer(files);
        }
    }

    /// Gives the page a size of its own ([`WebView::set_viewport`]).
    pub fn set_viewport(&mut self, size: Option<(u32, u32)>, scale: f64) {
        if self.viewport != (size, scale) {
            self.request_viewport(size, scale);
        }
    }

    /// An explicit request can retry a rejected size. Layout passes above
    /// only update a size or scale that changed.
    pub fn request_viewport(&mut self, size: Option<(u32, u32)>, scale: f64) {
        self.viewport = (size, scale);
        if self.readiness == Readiness::Ready {
            self.apply_viewport();
        }
    }

    pub fn viewport_ready(&self) -> Result<bool, &'static str> {
        self.view.viewport_ready()
    }

    // A hidden tab gets no layout passes. Give it its own unscaled frame
    // without overwriting the last frame the window gave it.
    fn apply_viewport(&mut self) {
        self.view.set_viewport(self.viewport.0, self.scale());
        let frame = match (self.shown, self.viewport.0) {
            (false, Some((width, height))) => Some(Frame {
                width: width as f32,
                height: height as f32,
                ..Frame::default()
            }),
            _ => self.frame,
        };
        if let Some(frame) = frame {
            self.view.set_frame(frame);
        }
    }

    /// How large the page is drawn, against its own size.
    pub fn scale(&self) -> f64 {
        if self.shown { self.viewport.1 } else { 1. }
    }

    /// Loads the page again. After a failure it tries the address that
    /// failed, as upstream's "Try again".
    pub fn reload(&mut self) {
        self.written = self.target.as_ref().and_then(written);
        match self.failure.take() {
            Some((url, _)) if self.navigation.url.as_deref() != Some(url.as_str()) => {
                let target = match &self.target {
                    Some(target) if target.address() == url => target.clone(),
                    _ => Target::Web(url),
                };
                self.call(Call::Load(target));
            }
            _ if self.target.is_some() => self.call(Call::Reload),
            _ => {}
        }
        self.sync_visible();
    }

    pub fn stop(&mut self) {
        self.call(Call::Stop);
    }

    /// Gives the page the keyboard.
    pub fn focus(&mut self) {
        self.call(Call::Focus);
    }

    /// Takes the keyboard back from the page, for the address or find bar.
    pub fn blur(&mut self) {
        self.focus_waits = false;
        match self.readiness {
            Readiness::Ready => self.view.blur(),
            Readiness::Starting => self.pending.retain(|call| !matches!(call, Call::Focus)),
            Readiness::Unavailable | Readiness::WebView2Missing => {}
        }
    }

    /// Runs `edit` in the page, which only a page that shows has to run.
    pub fn edit(&mut self, edit: Edit) {
        if self.readiness == Readiness::Ready && self.target.is_some() {
            self.view.edit(edit);
        }
    }

    /// Where the tab draws the page, none while it is laid out nowhere.
    pub fn set_frame(&mut self, frame: Option<Frame>) {
        if frame == self.frame {
            return;
        }
        self.frame = frame;
        if let (Readiness::Ready, Some(frame)) = (self.readiness, frame)
            && (self.shown || self.viewport.0.is_none())
        {
            self.view.set_frame(frame);
        }
        self.sync_visible();
    }

    /// Hide only the child under an overlay. Keep the tab's layout and
    /// zoom until it actually leaves the screen.
    pub fn hide_for_overlay(&mut self) {
        self.covered = true;
        self.sync_visible();
    }

    /// Whether the tab shows without an overlay.
    pub fn set_shown(&mut self, shown: bool) {
        self.covered = false;
        if self.shown == shown {
            self.sync_visible();
            return;
        }
        self.shown = shown;
        if !shown {
            self.sync_visible();
        }
        if self.readiness == Readiness::Ready && self.viewport.0.is_some() {
            self.apply_viewport();
        }
        if shown {
            self.sync_visible();
        }
    }

    pub fn set_dark(&mut self, dark: bool) {
        if self.dark == Some(dark) {
            return;
        }
        self.dark = Some(dark);
        if self.readiness == Readiness::Ready {
            self.view.set_dark(dark);
        }
    }

    /// Ask the live browser even when the setting matches the last one.
    /// A previous request may have failed, or the browser may be new.
    pub fn request_dark(&mut self, dark: bool) -> oneshot::Receiver<Result<(), String>> {
        let (answer, result) = oneshot::channel();
        if self.readiness == Readiness::Ready {
            self.dark = Some(dark);
            self.view.request_dark(dark, answer);
        } else {
            let _ = answer.send(Err("The tab is still starting.".to_owned()));
        }
        result
    }

    /// Opens the find bar, keeping its query.
    pub fn open_find(&mut self) {
        self.find.open = true;
    }

    /// Searches the page for `query` as it is typed.
    pub fn search(&mut self, query: &str, marks: &Marks) {
        self.find.query = query.to_owned();
        self.search_again = false;
        if query.is_empty() {
            self.find.found = None;
            self.call(Call::Find(Find::Clear, marks.clone()));
        } else {
            self.call(Call::Find(Find::Search(query.to_owned()), marks.clone()));
        }
    }

    /// The next match, or the previous one.
    pub fn step(&mut self, forward: bool, marks: &Marks) {
        if !self.find.can_step() {
            return;
        }
        let find = if forward { Find::Next } else { Find::Previous };
        self.call(Call::Find(find, marks.clone()));
    }

    /// Closes the find bar and takes its marks away.
    pub fn close_find(&mut self, marks: &Marks) {
        if !self.find.open {
            return;
        }
        self.find.open = false;
        self.find.found = None;
        self.search_again = false;
        self.call(Call::Find(Find::Clear, marks.clone()));
    }

    pub fn find(&self) -> &FindBar {
        &self.find
    }

    /// The page shows now.
    pub fn page_shows(&self) -> bool {
        self.visible == Some(true)
    }

    /// A native child would sit over the window's own dialog.
    pub fn dialog_over_child(&self) -> bool {
        self.dialog().is_some() && self.view.covers()
    }

    /// Keep the viewport unchanged. If the child cannot make room, the
    /// user must still be able to answer the dialog.
    pub fn clip_dialog(&mut self, card: Frame, radius: f32, menu: Option<Frame>) {
        if self.page_shows()
            && self.dialog_over_child()
            && !self.view.clip_dialog(card, radius, menu)
        {
            self.hide_for_overlay();
        }
    }

    /// Hands input to the window while a menu or dialog covers a child
    /// view. Only a page already on screen can supply its picture.
    pub fn cover(&mut self, picture: Option<crate::host::Answer<Vec<u8>>>) {
        if self.readiness == Readiness::Ready && (picture.is_none() || self.page_shows()) {
            self.view.cover(picture);
        }
    }

    /// Nothing loaded yet, so the tab offers the local servers.
    pub fn is_blank(&self) -> bool {
        self.target.is_none()
    }

    /// A load that failed, with the address it failed at.
    pub fn failure(&self) -> Option<(&str, &Failure)> {
        self.failure
            .as_ref()
            .map(|(url, failure)| (url.as_str(), failure))
    }

    pub fn navigation(&self) -> &Navigation {
        &self.navigation
    }

    /// The address the bar shows: the one that failed, else the page's,
    /// else what the tab loaded.
    pub fn address(&self) -> String {
        if let Some((url, _)) = &self.failure {
            return url.clone();
        }
        if let Some(url) = &self.navigation.url {
            return url.clone();
        }
        self.target
            .as_ref()
            .map(Target::address)
            .unwrap_or_default()
    }

    /// What the tab is called: the page's title, else its host or file's
    /// name, as upstream's preview tab. None for a blank tab.
    pub fn title(&self) -> Option<String> {
        let title = self.navigation.title.trim();
        // A failed load names the tab by the address that failed.
        if self.failure.is_none() && !title.is_empty() {
            return Some(title.to_owned());
        }
        let address = self.address();
        let url = url::Url::parse(&address).ok()?;
        match url.scheme() {
            "file" => url
                .path_segments()?
                .rfind(|segment| !segment.is_empty())
                .map(percent_decoded),
            _ => url.host_str().map(|host| match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            }),
        }
    }

    fn call(&mut self, call: Call) {
        if !matches!(call, Call::Find(..) | Call::Focus) {
            self.question.clear();
            // A page that waits for an answer cannot be left.
            self.answer_dialog(false, None);
        }
        match self.readiness {
            Readiness::Ready => self.run(call),
            Readiness::Starting => {
                if matches!(call, Call::Load(_)) {
                    // A load replaces whatever moved the page before it.
                    self.pending.retain(|held| {
                        !matches!(
                            held,
                            Call::Load(_) | Call::Back | Call::Forward | Call::Reload | Call::Stop
                        )
                    });
                }
                self.pending.push(call);
            }
            Readiness::Unavailable | Readiness::WebView2Missing => {}
        }
    }

    fn run(&mut self, call: Call) {
        match call {
            Call::Load(target) => self.view.load(&target),
            Call::Back => self.view.go_back(),
            Call::Forward => self.view.go_forward(),
            Call::Reload => self.view.reload(),
            Call::Stop => self.view.stop(),
            Call::Find(find, marks) => self.view.find(&find, &marks),
            Call::Focus => {
                self.view.focus();
                self.focus_waits = self.hides_until_first();
            }
        }
    }

    /// Whether the web view hides until its first page comes, since the tab
    /// shows that one is on its way in its place.
    fn hides_until_first(&self) -> bool {
        self.first == First::Awaited && self.view.covers()
    }

    fn sync_visible(&mut self) {
        if self.readiness != Readiness::Ready {
            return;
        }
        let visible = self.shown
            && !self.covered
            && self.target.is_some()
            && self.failure.is_none()
            && !self.hides_until_first()
            && self.frame.is_some_and(|frame| !frame.is_empty());
        if self.visible != Some(visible) {
            self.visible = Some(visible);
            self.view.set_visible(visible);
            if visible && std::mem::take(&mut self.focus_waits) {
                self.view.focus();
            }
        }
    }
}

/// When the file `target` names was last written, none for a web page.
fn written(target: &Target) -> Option<SystemTime> {
    let Target::File { path, .. } = target else {
        return None;
    };
    std::fs::metadata(path).ok()?.modified().ok()
}

/// A path segment with its `%XX` escapes read, for a file's name.
fn percent_decoded(segment: &str) -> String {
    url::form_urlencoded::parse(format!("x={}", segment.replace('+', "%2B")).as_bytes())
        .next()
        .map(|(_, name)| name.into_owned())
        .unwrap_or_else(|| segment.to_owned())
}

#[cfg(test)]
mod tests;
