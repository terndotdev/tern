//! The size of the tool panel beside each thread, each project's new thread
//! and each page, and with no thread on screen. Where the user never resized
//! it, the panel has its default size ([`Surface::default_extent`]).

use std::sync::Arc;

use serde_json::{Map, Value, json};
use tern_protocol::ids::{ProjectId, ThreadId};

use super::{Dock, PanelLayouts, Surface, saved_extent};

#[cfg(test)]
mod tests;

/// How many threads, new ones among them, a size is kept for. Those resized
/// longest ago go first, so what a server that tern no longer follows had does
/// not stay for good.
const MAX_THREADS: usize = 200;

/// The key that marks the entry for [`Beside::Nothing`], which has no thread
/// or page to name.
const NO_THREAD: &str = "noThread";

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

/// What the tool panel shows beside, which it has a size of its own for.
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

/// The extents the user gave the panel, each only for the edge it was docked
/// at then.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Size {
    width: Option<u16>,
    height: Option<u16>,
}

/// The sizes the user gave the tool panel, those given last first. The
/// settings are copied often, so a copy shares them until it changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PanelSizes(Arc<Vec<(Beside, Size)>>);

impl PanelSizes {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn position(&self, beside: &Beside) -> Option<usize> {
        self.0.iter().position(|(kept, _)| kept.is_same(beside))
    }

    fn get(&self, beside: &Beside) -> Size {
        self.position(beside)
            .map_or_else(Size::default, |at| self.0[at].1)
    }

    /// The layouts beside `beside`: `shared`, whose panel always has the
    /// default size, with the size the user gave it there.
    pub fn layouts(&self, shared: PanelLayouts, beside: &Beside) -> PanelLayouts {
        let size = self.get(beside);
        let mut layouts = shared;
        layouts.tools.width = size.width.unwrap_or(shared.tools.width);
        layouts.tools.height = size.height.unwrap_or(shared.tools.height);
        layouts
    }

    /// Changes the layouts as they are beside `beside`. A size this gives the
    /// panel is kept for there alone, and the rest goes to `shared`.
    pub fn change(
        &mut self,
        shared: &mut PanelLayouts,
        beside: &Beside,
        change: impl FnOnce(&mut PanelLayouts),
    ) {
        let before = self.layouts(*shared, beside);
        let mut after = before;
        change(&mut after);
        let (old, new) = (before.tools, after.tools);
        let mut size = self.get(beside);
        if new.width != old.width {
            size.width = Some(new.width);
        }
        if new.height != old.height {
            size.height = Some(new.height);
        }
        if size != self.get(beside) {
            self.keep(beside.clone(), size);
        }
        after.tools.width = shared.tools.width;
        after.tools.height = shared.tools.height;
        *shared = after;
    }

    /// Hands the size of the new thread of `project` to `thread`, which it
    /// was started as. The project's next new thread starts without one.
    pub fn start(&mut self, server: &str, project: ProjectId, thread: ThreadId) {
        let server = server.to_owned();
        let new = Beside::NewThread {
            server: server.clone(),
            project,
        };
        let Some(at) = self.position(&new) else {
            return;
        };
        let (_, size) = Arc::make_mut(&mut self.0).remove(at);
        let started = Beside::Thread {
            server,
            thread,
            opened_from: None,
        };
        self.keep(started, size);
    }

    /// Drops the sizes beside what `stays` does not keep.
    pub fn retain(&mut self, stays: impl Fn(&Beside) -> bool) {
        if !self.0.iter().all(|(beside, _)| stays(beside)) {
            Arc::make_mut(&mut self.0).retain(|(beside, _)| stays(beside));
        }
    }

    /// Keeps `size` as the one given last, and lets go of those there is no
    /// room for. There are only a few pages, so they stay, as does the one
    /// with no thread.
    fn keep(&mut self, beside: Beside, size: Size) {
        let sizes = Arc::make_mut(&mut self.0);
        sizes.retain(|(kept, _)| !kept.is_same(&beside));
        sizes.insert(0, (beside, size));
        let mut threads = 0;
        sizes.retain(|(kept, _)| {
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
            let size = Size {
                width: saved_extent(entry, "width", Surface::Tools, Dock::Right),
                height: saved_extent(entry, "height", Surface::Tools, Dock::Bottom),
            };
            if let Some(beside) = Beside::read(entry)
                && size != Size::default()
            {
                sizes.keep(beside, size);
            }
        }
        sizes
    }

    pub fn write(&self) -> Value {
        self.0
            .iter()
            .map(|(beside, size)| {
                let mut entry = Map::new();
                beside.write(&mut entry);
                for (key, extent) in [("width", size.width), ("height", size.height)] {
                    if let Some(extent) = extent {
                        entry.insert(key.to_owned(), json!(extent));
                    }
                }
                Value::Object(entry)
            })
            .collect()
    }
}
