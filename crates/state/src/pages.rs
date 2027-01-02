//! The pages over the conversation: which are open and which lies over which. Their views
//! are the window's, by the [`LayerId`], and so is where the keys were before each opened.

use tern_connections::no_node::NoNode;
use tern_core::Unique;
use tern_scheduled::workflows::sidebar::{Fold, Folds};
use tern_scheduled::workflows::step_of;
use tern_usage::limits::ResetStatus;

use super::archive::Archive;
use super::settings_page::OpenSettings;
use super::{Out, State};

/// A page that lies over the conversation, in the order they lie over one another. The
/// archive, a listing and the workflows have the conversation's place, one at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Archive,
    Listing(ListingKind),
    Workflows,
    /// In place of the sidebar too.
    Settings,
    Usage,
}

/// Which list of the server on screen's repositories a page has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ListingKind {
    Pulls,
    Issues,
}

/// A page, from when it opens until it closes. Opened again it is another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LayerId(Unique);

impl LayerId {
    fn fresh() -> Self {
        Self(Unique::fresh())
    }
}

pub enum PageChange {
    /// The user opens it. It takes the place of the one that has its place.
    Open(Layer),
    Close(Layer),
    /// The user goes to something else that shows in the conversation's place or beside it.
    Leave,
    /// The page of the workflows led to the thread on screen. Where that is the thread of a
    /// step, which is on no list but the page's, the page stays with its list in the
    /// sidebar. It names the page, as that left for the thread.
    StaysBehind(LayerId),
    /// The user shows or hides what is in this fold of the list of workflows.
    Fold {
        fold: Fold,
        open: bool,
    },
    /// The panel opens beside the listing, or is put away.
    ListingPanel(bool),
    /// The user has the archive read again.
    ReadArchive,
    /// The user redeems a reset credit of this provider instance on the page of the usage.
    ResetAsked {
        instance: String,
    },
    /// What the server said of that.
    ResetAnswered(String),
}

/// The pages that outlast the server on screen.
pub(super) struct OverServers {
    workflows: Option<Workflows>,
    settings: Option<(LayerId, OpenSettings)>,
    usage: Option<Usage>,
    /// What the user folded in the list of the workflows, which outlasts the page.
    folds: Folds,
    /// Why tern is held to its start screen, while it is. That shows in the conversation's
    /// place, and nothing of the server on screen does.
    lock: Option<NoNode>,
}

struct Workflows {
    id: LayerId,
    /// Whether a thread that the page led to has its place. Its list stays in the sidebar.
    behind: bool,
}

struct Usage {
    id: LayerId,
    /// The reset credit that was redeemed on it last.
    reset: Option<ResetStatus>,
}

/// The page in the conversation's place that is of the server on screen.
pub(super) enum OfServer {
    Archive(LayerId, Archive),
    Listing(Listing),
}

pub(super) struct Listing {
    id: LayerId,
    kind: ListingKind,
    /// Whether the panel shows beside it.
    panel_open: bool,
}

impl OverServers {
    pub(super) fn none() -> Self {
        Self {
            workflows: None,
            settings: None,
            usage: None,
            folds: Folds::default(),
            lock: None,
        }
    }
}

impl OfServer {
    fn layer(&self) -> (Layer, LayerId) {
        match self {
            Self::Archive(id, _) => (Layer::Archive, *id),
            Self::Listing(listing) => (Layer::Listing(listing.kind), listing.id),
        }
    }

    pub(super) fn archive_mut(&mut self) -> Option<&mut Archive> {
        match self {
            Self::Archive(_, archive) => Some(archive),
            Self::Listing(_) => None,
        }
    }
}

impl State {
    pub(super) fn change_pages(&mut self, change: PageChange) -> Out {
        let mut out = Out::nothing();
        match change {
            PageChange::Open(layer) => self.open_page(layer, &mut out),
            PageChange::Close(layer) => self.close_page(layer, &mut out),
            PageChange::Leave => self.leave_page(&mut out),
            PageChange::StaysBehind(id) => {
                let step = self.selected_thread().and_then(step_of);
                if step.is_some() && !self.page_shows() {
                    let behind = true;
                    self.window.pages_mut().workflows = Some(Workflows { id, behind });
                }
            }
            PageChange::Fold { fold, open } => self.window.pages_mut().folds.set(fold, open),
            PageChange::ListingPanel(open) => {
                if let Some(OfServer::Listing(listing)) = self.on_screen.page_mut() {
                    listing.panel_open = open;
                }
            }
            PageChange::ReadArchive => {
                let page = self.on_screen.page_mut().as_mut();
                if let Some(archive) = page.and_then(OfServer::archive_mut) {
                    archive.forget_read();
                }
            }
            PageChange::ResetAsked { instance } => {
                if let Some(usage) = &mut self.window.pages_mut().usage {
                    usage.reset = Some(ResetStatus {
                        instance,
                        outcome: None,
                    });
                }
            }
            PageChange::ResetAnswered(says) => {
                let usage = self.window.pages_mut().usage.as_mut();
                let reset = usage.and_then(|usage| usage.reset.as_mut());
                if let Some(reset) = reset.filter(|reset| reset.outcome.is_none()) {
                    reset.outcome = Some(says);
                }
            }
        }
        out
    }

    fn open_page(&mut self, layer: Layer, out: &mut Out) {
        // Before the look whether it is open: one that is shows then.
        if self.usage_makes_way(layer) {
            self.window.pages_mut().usage = None;
        }
        if layer == Layer::Workflows {
            self.window.pages_mut().settings = None;
        }
        if self.is_open(layer) {
            return;
        }
        let id = LayerId::fresh();
        match layer {
            Layer::Settings => {
                let page = OpenSettings::open(self.lock_reason().is_some());
                self.window.pages_mut().settings = Some((id, page));
            }
            Layer::Usage => self.window.pages_mut().usage = Some(Usage { id, reset: None }),
            Layer::Workflows => {
                // The one that a thread has the place of comes back as it was.
                let behind = self.window.pages_mut().workflows.take();
                self.make_room(out);
                let id = behind.map_or(id, |page| page.id);
                let behind = false;
                self.window.pages_mut().workflows = Some(Workflows { id, behind });
            }
            Layer::Archive => {
                self.make_room(out);
                *self.on_screen.page_mut() = Some(OfServer::Archive(id, Archive::new()));
            }
            Layer::Listing(kind) => {
                self.make_room(out);
                let listing = Listing {
                    id,
                    kind,
                    panel_open: false,
                };
                *self.on_screen.page_mut() = Some(OfServer::Listing(listing));
            }
        }
    }

    /// Whether the usage is open and closes as the user opens `layer`, open or not, as that
    /// shows then. Under the settings it would not, so the usage stays: only the workflows
    /// have those close too.
    pub fn usage_makes_way(&self, layer: Layer) -> bool {
        let shows = match layer {
            Layer::Archive | Layer::Listing(_) => !self.is_open(Layer::Settings),
            Layer::Workflows | Layer::Settings => true,
            Layer::Usage => false,
        };
        shows && self.is_open(Layer::Usage)
    }

    /// Has the user go on with another page in the conversation's place.
    fn make_room(&mut self, out: &mut Out) {
        self.on_screen.actions_mut().stay();
        self.on_screen.fail(None);
        self.leave_page(out);
    }

    fn close_page(&mut self, layer: Layer, out: &mut Out) {
        match layer {
            Layer::Archive | Layer::Listing(_) => {
                if self.is_open(layer) {
                    *self.on_screen.page_mut() = None;
                }
            }
            Layer::Workflows => self.leave_workflows(out),
            Layer::Settings => self.window.pages_mut().settings = None,
            Layer::Usage => self.window.pages_mut().usage = None,
        }
    }

    /// Closes the page in the conversation's place for something that shows there.
    pub(super) fn leave_page(&mut self, out: &mut Out) {
        *self.on_screen.page_mut() = None;
        self.leave_workflows(out);
    }

    fn leave_workflows(&mut self, out: &mut Out) {
        let left = self.window.pages_mut().workflows.take();
        if left.is_some_and(|page| !page.behind) {
            self.let_go_of_workflows(out);
        }
    }

    /// The window leaves the server on screen. The page of the workflows goes on to the
    /// next one's, but not the thread that has its place.
    pub(super) fn leave_page_behind(&mut self) {
        let workflows = &mut self.window.pages_mut().workflows;
        workflows.take_if(|page| page.behind);
    }

    /// With no server left the form that adds one shows where the workflows did.
    pub(super) fn close_without_servers(&mut self) {
        if self.servers.is_empty() {
            self.window.pages_mut().workflows = None;
        }
    }

    /// Holds tern to its start screen, or lets it go. The start screen has the place of what
    /// is open but the settings, which stay on a section that works without Node.
    pub(super) fn lock(&mut self, lock: Option<NoNode>, out: &mut Out) {
        if lock.is_some() && self.lock_reason().is_none() {
            self.leave_page(out);
            let pages = self.window.pages_mut();
            pages.usage = None;
            pages.settings.take_if(|(_, page)| !page.stays_locked());
            self.close_screen_window();
        }
        self.window.pages_mut().lock = lock;
    }

    /// The pages that are open, the lowest first.
    pub fn layers(&self) -> impl Iterator<Item = (Layer, LayerId)> {
        let OverServers {
            workflows,
            settings,
            usage,
            folds: _,
            lock: _,
        } = self.window.pages();
        let workflows = workflows.as_ref().filter(|page| !page.behind);
        let layers = [
            self.on_screen.page().map(OfServer::layer),
            workflows.map(|page| (Layer::Workflows, page.id)),
            settings.as_ref().map(|(id, _)| (Layer::Settings, *id)),
            usage.as_ref().map(|page| (Layer::Usage, page.id)),
        ];
        layers.into_iter().flatten()
    }

    /// Whether it is open, though another may lie over it.
    pub fn is_open(&self, layer: Layer) -> bool {
        self.layer_id(layer).is_some()
    }

    pub fn layer_id(&self, layer: Layer) -> Option<LayerId> {
        let mut layers = self.layers();
        layers.find_map(|(open, id)| (open == layer).then_some(id))
    }

    /// The settings, while they are open.
    pub fn settings_page(&self) -> Option<&OpenSettings> {
        self.window.pages().settings.as_ref().map(|(_, page)| page)
    }

    pub(super) fn settings_page_mut(&mut self) -> Option<&mut OpenSettings> {
        let settings = self.window.pages_mut().settings.as_mut();
        settings.map(|(_, page)| page)
    }

    /// The page of the workflows, whether it is open or a thread has its place.
    pub fn workflows_page(&self) -> Option<LayerId> {
        self.window.pages().workflows.as_ref().map(|page| page.id)
    }

    /// The listing that is open.
    pub fn listing(&self) -> Option<ListingKind> {
        match self.on_screen.page()? {
            OfServer::Listing(listing) => Some(listing.kind),
            OfServer::Archive(..) => None,
        }
    }

    /// Whether the panel was opened beside the listing.
    pub fn listing_panel_open(&self) -> bool {
        matches!(self.on_screen.page(), Some(OfServer::Listing(listing)) if listing.panel_open)
    }

    /// Whether something has the conversation's place: a page, or the start screen that tern
    /// is held to.
    pub fn page_shows(&self) -> bool {
        self.lock_reason().is_some()
            || self.on_screen.page().is_some()
            || self.is_open(Layer::Workflows)
    }

    /// Whether that or the settings show in place of the thread.
    pub fn covers_thread(&self) -> bool {
        self.page_shows() || self.is_open(Layer::Settings)
    }

    /// Why tern is held to its start screen, while it is.
    pub fn lock_reason(&self) -> Option<&NoNode> {
        self.window.pages().lock.as_ref()
    }

    /// Whether the server on screen runs workflows, as its settings say.
    fn runs_workflows(&self) -> bool {
        let config = self.servers.active().and_then(|server| server.config());
        config.is_some_and(|config| config.settings.workflows_enabled)
    }

    /// Whether the sidebar lists the workflows in the threads' place, also while it is
    /// hidden.
    pub fn lists_workflows(&self) -> bool {
        self.workflows_page().is_some() && self.runs_workflows()
    }

    pub fn workflow_folds(&self) -> &Folds {
        &self.window.pages().folds
    }

    /// The reset credit that was redeemed last on the page of the usage that is open.
    pub fn usage_reset(&self) -> Option<&ResetStatus> {
        self.window.pages().usage.as_ref()?.reset.as_ref()
    }
}
