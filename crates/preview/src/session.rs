//! One preview tab's state over its web view, as upstream's `PreviewView`
//! keeps it: what it was asked to load, what the page reports, a load that
//! failed, and the find bar.
//!
//! The tab decides here when the page shows: once the web view is ready,
//! while the tab shows and is not covered, with a page loaded and no
//! failure in its place. The empty tab, a failure and the platform's want
//! of a web view are drawn by the tab itself.

use crate::address::Target;
use crate::failure::Failure;
use crate::find::{Find, FindBar, Marks};
use crate::host::{Edit, Frame, HostEvent, Navigation, WebView};

/// Whether the web view can take calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    Starting,
    Ready,
    /// The platform has no web view tern can show.
    Unavailable,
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

pub struct Session {
    view: Box<dyn WebView>,
    readiness: Readiness,
    pending: Vec<Call>,
    frame: Option<Frame>,
    /// The tab shows and nothing covers it.
    shown: bool,
    dark: Option<bool>,
    /// Whether the page shows now, as last told to the web view.
    visible: Option<bool>,
    /// What the tab loaded last, from the address bar or a local server.
    target: Option<Target>,
    navigation: Navigation,
    failure: Option<(String, Failure)>,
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
            dark: None,
            visible: None,
            target: None,
            navigation: Navigation::default(),
            failure: None,
            find: FindBar::default(),
            search_again: false,
        }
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
                if let Some(frame) = self.frame {
                    self.view.set_frame(frame);
                }
                for call in std::mem::take(&mut self.pending) {
                    self.run(call);
                }
                self.sync_visible();
            }
            HostEvent::Unavailable => {
                self.readiness = Readiness::Unavailable;
                self.pending.clear();
            }
            HostEvent::Navigation(navigation) => {
                if navigation.url != self.navigation.url {
                    self.find.found = None;
                    self.search_again = self.find.open && !self.find.query.is_empty();
                }
                if navigation.loading && !self.navigation.loading {
                    // A load the page started itself, as a link, clears an
                    // earlier failure.
                    self.failure = None;
                }
                self.navigation = navigation;
                if self.search_again && !self.navigation.loading {
                    self.search_again = false;
                    let query = self.find.query.clone();
                    self.call(Call::Find(Find::Search(query), marks.clone()));
                }
                self.sync_visible();
            }
            HostEvent::Failed { url, failure } => {
                self.failure = Some((url, failure));
                self.navigation.loading = false;
                self.sync_visible();
            }
            HostEvent::OpenElsewhere(url) => return Some(url),
            HostEvent::Focused => {}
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
        self.target = Some(target.clone());
        self.failure = None;
        self.call(Call::Load(target));
        self.sync_visible();
    }

    pub fn go_back(&mut self) {
        if self.navigation.can_go_back {
            self.failure = None;
            self.call(Call::Back);
        }
    }

    pub fn go_forward(&mut self) {
        if self.navigation.can_go_forward {
            self.failure = None;
            self.call(Call::Forward);
        }
    }

    /// Loads the page again. After a failure it tries the address that
    /// failed, as upstream's "Try again".
    pub fn reload(&mut self) {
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
        if self.readiness == Readiness::Ready {
            self.view.blur();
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
        if let (Readiness::Ready, Some(frame)) = (self.readiness, frame) {
            self.view.set_frame(frame);
        }
        self.sync_visible();
    }

    /// Whether the tab shows with nothing over it, such as a menu or a
    /// dialog, which the page would cover.
    pub fn set_shown(&mut self, shown: bool) {
        self.shown = shown;
        self.sync_visible();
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
            Readiness::Unavailable => {}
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
            Call::Focus => self.view.focus(),
        }
    }

    fn sync_visible(&mut self) {
        if self.readiness != Readiness::Ready {
            return;
        }
        let visible = self.shown
            && self.target.is_some()
            && self.failure.is_none()
            && self.frame.is_some_and(|frame| !frame.is_empty());
        if self.visible != Some(visible) {
            self.visible = Some(visible);
            self.view.set_visible(visible);
        }
    }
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
