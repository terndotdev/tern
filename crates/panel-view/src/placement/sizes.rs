//! The size of the tool panel beside each thread, each project's new thread
//! and each page, and with no thread on screen. Beside a thread, each kind of
//! tab has a size of its own as well ([`TabKind`]). Where the user never
//! resized it, the panel has its default size ([`Surface::default_extent`]).

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tern_protocol::ids::{ProjectId, ThreadId};

use super::{Dock, PanelLayouts, Surface, saved_extent};

mod tab_kind;

pub use tab_kind::TabKind;

#[cfg(test)]
mod tests;

/// How many threads, new ones among them, a size is kept for. Those resized
/// longest ago go first, so what a server that tern no longer follows had does
/// not stay for good.
const MAX_THREADS: usize = 200;

/// The key that marks the entry for [`Beside::Nothing`], which has no thread
/// or page to name.
const NO_THREAD: &str = "noThread";

/// The key of an entry's sizes for the kinds of tab, by [`TabKind::key`].
const TABS: &str = "tabs";

/// A page that shows in place of the conversation and has a panel beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    PullRequests,
    Issues,
    Workflows,
}

impl Page {
    fn key(self) -> &'static str {
        match self {
            Self::PullRequests => "pullRequests",
            Self::Issues => "issues",
            Self::Workflows => "workflows",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        [Self::PullRequests, Self::Issues, Self::Workflows]
            .into_iter()
            .find(|page| page.key() == key)
    }
}

/// What the tool panel shows beside.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Beside {
    /// No thread is on screen. The size the panel has then is no other's
    /// either.
    #[default]
    Nothing,
    Page(Page),
    Thread {
        /// The origin of its server, whose ids mean nothing to another.
        server: String,
        thread: ThreadId,
        /// For a subagent's thread that the thread list leaves out, the listed
        /// one it was opened from, which it goes with.
        opened_from: Option<ThreadId>,
    },
    /// The new thread of a project, until its first message starts it.
    NewThread {
        server: String,
        project: ProjectId,
    },
}

impl Beside {
    /// Whether both are one thread, new thread or page, wherever a thread was
    /// opened from.
    pub fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Thread { server, thread, .. },
                Self::Thread {
                    server: other_server,
                    thread: other_thread,
                    ..
                },
            ) => (server, thread) == (other_server, other_thread),
            _ => self == other,
        }
    }

    /// Whether each kind of tab has a size of its own there. A page's panel
    /// shows one kind of thing, and with no thread on screen the panel has one
    /// size.
    fn tells_tabs_apart(&self) -> bool {
        match self {
            Self::Nothing | Self::Page(_) => false,
            Self::Thread { .. } | Self::NewThread { .. } => true,
        }
    }

    /// `entry`'s, as [`Self::write`] wrote it.
    fn read(entry: &Value) -> Option<Self> {
        let text = |key: &str| entry.get(key).and_then(Value::as_str).map(str::to_owned);
        if entry.get(NO_THREAD).and_then(Value::as_bool) == Some(true) {
            return Some(Self::Nothing);
        }
        if let Some(page) = text("page") {
            return Page::from_key(&page).map(Self::Page);
        }
        let server = text("server")?;
        if let Some(thread) = text("thread") {
            return Some(Self::Thread {
                server,
                thread: ThreadId(thread),
                opened_from: text("openedFrom").map(ThreadId),
            });
        }
        let project = ProjectId(text("project")?);
        Some(Self::NewThread { server, project })
    }

    fn write(&self, entry: &mut Map<String, Value>) {
        let mut put = |key: &str, value: &str| entry.insert(key.to_owned(), json!(value));
        match self {
            Self::Nothing => {
                entry.insert(NO_THREAD.to_owned(), json!(true));
            }
            Self::Page(page) => {
                put("page", page.key());
            }
            Self::Thread {
                server,
                thread,
                opened_from,
            } => {
                put("server", server);
                put("thread", thread.as_str());
                if let Some(parent) = opened_from {
                    put("openedFrom", parent.as_str());
                }
            }
            Self::NewThread { server, project } => {
                put("server", server);
                put("project", project.as_str());
            }
        }
    }
}

/// What the size of the tool panel goes by: what it shows beside and, there,
/// the kind of tab it shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SizedBy {
    beside: Beside,
    /// `None` with no tab open, and where the kinds share one size.
    tab: Option<TabKind>,
}

impl SizedBy {
    /// The size beside `beside` with a tab of the kind `tab` showing, or with
    /// none.
    pub fn new(beside: Beside, tab: Option<TabKind>) -> Self {
        let tab = tab.filter(|_| beside.tells_tabs_apart());
        Self { beside, tab }
    }

    /// Whether both have the same size, wherever a thread was opened from.
    pub fn is_same(&self, other: &Self) -> bool {
        self.tab == other.tab && self.beside.is_same(&other.beside)
    }
}

/// The extents the user gave the panel, each only for the edge it was docked
/// at then.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Size {
    width: Option<u16>,
    height: Option<u16>,
}

impl Size {
    /// What `value` has of a size. An extent that the panel cannot have is
    /// left out.
    fn read(value: &Value) -> Self {
        Self {
            width: saved_extent(value, "width", Surface::Tools, Dock::Right),
            height: saved_extent(value, "height", Surface::Tools, Dock::Bottom),
        }
    }

    fn write(self, object: &mut Map<String, Value>) {
        for (key, extent) in [("width", self.width), ("height", self.height)] {
            if let Some(extent) = extent {
                object.insert(key.to_owned(), json!(extent));
            }
        }
    }
}

/// The sizes the user gave the panel beside one thread or page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Sizes {
    /// The one with no tab open, which a kind of tab never resized there has
    /// too. It is the only one that earlier versions kept.
    base: Size,
    tabs: BTreeMap<TabKind, Size>,
}

impl Sizes {
    /// The size with a tab of the kind `tab` showing, or with none.
    fn get(&self, tab: Option<TabKind>) -> Size {
        let own = tab.and_then(|kind| self.tabs.get(&kind).copied());
        let own = own.unwrap_or_default();
        Size {
            width: own.width.or(self.base.width),
            height: own.height.or(self.base.height),
        }
    }

    fn get_mut(&mut self, tab: Option<TabKind>) -> &mut Size {
        match tab {
            Some(kind) => self.tabs.entry(kind).or_default(),
            None => &mut self.base,
        }
    }

    /// What `entry` has, as [`Self::write`] wrote it, with a size for each
    /// kind of tab if `tabs`. A kind that tern does not know, such as one a
    /// later version wrote, is left out.
    fn read(entry: &Value, tabs: bool) -> Self {
        let kept = entry.get(TABS).filter(|_| tabs).and_then(Value::as_object);
        let tabs = (kept.into_iter().flatten())
            .filter_map(|(key, size)| Some((TabKind::from_key(key)?, Size::read(size))))
            .filter(|(_, size)| *size != Size::default())
            .collect();
        Self {
            base: Size::read(entry),
            tabs,
        }
    }

    fn write(&self, entry: &mut Map<String, Value>) {
        self.base.write(entry);
        if self.tabs.is_empty() {
            return;
        }
        let tabs = self.tabs.iter().map(|(kind, size)| {
            let mut object = Map::new();
            size.write(&mut object);
            (kind.key().to_owned(), Value::Object(object))
        });
        entry.insert(TABS.to_owned(), Value::Object(tabs.collect()));
    }
}

/// The sizes the user gave the tool panel, those given last first. The
/// settings are copied often, so a copy shares them until it changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PanelSizes(Arc<Vec<(Beside, Sizes)>>);

impl PanelSizes {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn position(&self, beside: &Beside) -> Option<usize> {
        self.0.iter().position(|(kept, _)| kept.is_same(beside))
    }

    /// The layouts where the panel's size goes by `by`: `shared`, whose panel
    /// always has the default size, with the size the user gave it there.
    pub fn layouts(&self, shared: PanelLayouts, by: &SizedBy) -> PanelLayouts {
        let size = self
            .position(&by.beside)
            .map_or_else(Size::default, |at| self.0[at].1.get(by.tab));
        let mut layouts = shared;
        layouts.tools.width = size.width.unwrap_or(shared.tools.width);
        layouts.tools.height = size.height.unwrap_or(shared.tools.height);
        layouts
    }

    /// Changes the layouts as they are where the panel's size goes by `by`. A
    /// size this gives the panel is kept for there alone, except that the kinds
    /// of tab never resized have the one with no tab open. The rest goes to
    /// `shared`.
    pub fn change(
        &mut self,
        shared: &mut PanelLayouts,
        by: &SizedBy,
        change: impl FnOnce(&mut PanelLayouts),
    ) {
        let before = self.layouts(*shared, by);
        let mut after = before;
        change(&mut after);
        let (old, new) = (before.tools, after.tools);
        let width = (new.width != old.width).then_some(new.width);
        let height = (new.height != old.height).then_some(new.height);
        if width.is_some() || height.is_some() {
            let mut sizes = self
                .position(&by.beside)
                .map_or_else(Sizes::default, |at| self.0[at].1.clone());
            let size = sizes.get_mut(by.tab);
            size.width = width.or(size.width);
            size.height = height.or(size.height);
            self.keep(by.beside.clone(), sizes);
        }
        after.tools.width = shared.tools.width;
        after.tools.height = shared.tools.height;
        *shared = after;
    }

    /// Hands the sizes of the new thread of `project` to `thread`, which it
    /// was started as. The project's next new thread starts without any.
    pub fn start(&mut self, server: &str, project: ProjectId, thread: ThreadId) {
        let server = server.to_owned();
        let new = Beside::NewThread {
            server: server.clone(),
            project,
        };
        let Some(at) = self.position(&new) else {
            return;
        };
        let (_, sizes) = Arc::make_mut(&mut self.0).remove(at);
        let started = Beside::Thread {
            server,
            thread,
            opened_from: None,
        };
        self.keep(started, sizes);
    }

    /// Drops the sizes beside what `stays` does not keep.
    pub fn retain(&mut self, stays: impl Fn(&Beside) -> bool) {
        if !self.0.iter().all(|(beside, _)| stays(beside)) {
            Arc::make_mut(&mut self.0).retain(|(beside, _)| stays(beside));
        }
    }

    /// Keeps `sizes` as those given last, and lets go of those there is no
    /// room for. There are only a few pages, so they stay, as do the ones
    /// with no thread.
    fn keep(&mut self, beside: Beside, sizes: Sizes) {
        let all = Arc::make_mut(&mut self.0);
        all.retain(|(kept, _)| !kept.is_same(&beside));
        all.insert(0, (beside, sizes));
        let mut threads = 0;
        all.retain(|(kept, _)| {
            let is_thread = !matches!(kept, Beside::Page(_) | Beside::Nothing);
            threads += usize::from(is_thread);
            !is_thread || threads <= MAX_THREADS
        });
    }

    /// The sizes `value` lists, as [`Self::write`] writes them. One tern
    /// cannot read, or that the panel cannot have, is left out.
    pub fn read(value: Option<&Value>) -> Self {
        let mut sizes = Self::default();
        let entries = value.and_then(Value::as_array);
        // The one kept last comes first again.
        for entry in entries.into_iter().flatten().rev() {
            let Some(beside) = Beside::read(entry) else {
                continue;
            };
            let kept = Sizes::read(entry, beside.tells_tabs_apart());
            if kept != Sizes::default() {
                sizes.keep(beside, kept);
            }
        }
        sizes
    }

    pub fn write(&self) -> Value {
        self.0
            .iter()
            .map(|(beside, sizes)| {
                let mut entry = Map::new();
                beside.write(&mut entry);
                sizes.write(&mut entry);
                Value::Object(entry)
            })
            .collect()
    }
}
