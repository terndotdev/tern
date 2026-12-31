//! The browser tabs of a panel, and which page an agent of its thread works in. What the
//! tabs show, the window holds by their number, also while they are off screen: a tab that
//! is there keeps its page. Whether its web view is loaded, the view decides.

use std::sync::LazyLock;
use std::time::Instant;

use tern_core::Unique;
use tern_core::panel::owners::Owner;
use tern_core::panel::{PanelTab, ToolLayout};
use tern_preview::profiles::Profile;
use tern_protocol::ids::ThreadId;
use tern_protocol::preview_automation::{ReportInput, ReportedTab};

use super::panels::Panel;
use super::{Out, Reply, Request, Server, ServerId, State};

/// A page an agent works in: a browser tab's, or that of a window the tab's page
/// opened, such as a sign-in's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserPage {
    pub tab: Unique,
    /// The window's number in the tab.
    pub window: Option<u64>,
}

impl BrowserPage {
    pub fn of_tab(tab: Unique) -> Self {
        Self { tab, window: None }
    }

    /// What agents call it, by which run of tern it is of: an agent may remember one from
    /// before tern started again, and the numbers start again then too.
    pub fn name(self) -> String {
        static RUN: LazyLock<u64> = LazyLock::new(|| {
            use std::hash::{BuildHasher, Hasher};
            std::hash::RandomState::new().build_hasher().finish() >> 32
        });
        let tab = format!("preview-{:x}-{}", *RUN, self.tab);
        match self.window {
            Some(window) => format!("{tab}-window-{window}"),
            None => tab,
        }
    }
}

struct BrowserTab {
    /// What its [`PanelTab::Preview`] names.
    id: Unique,
    /// The browser profile it opened in, which it keeps.
    profile: Profile,
    /// The windows its page has open, by their numbers in the tab.
    windows: Vec<u64>,
}

/// The browser tabs of one panel.
pub(super) struct Browsers {
    /// In the order they opened, which is not that of the strip.
    tabs: Vec<BrowserTab>,
    /// The tab that the user opened last by naming its profile, while it is open. The tabs
    /// that the thread's agent opens are in that profile.
    picked: Option<Unique>,
    /// The page the thread's agent worked in last.
    worked: Option<BrowserPage>,
}

impl Browsers {
    pub(super) fn none() -> Self {
        Self {
            tabs: Vec::new(),
            picked: None,
            worked: None,
        }
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = Unique> {
        self.tabs.iter().map(|tab| tab.id)
    }

    /// The pages, those of a tab's windows after its own.
    fn pages(&self) -> impl Iterator<Item = BrowserPage> {
        self.tabs.iter().flat_map(|tab| {
            let windows = tab.windows.iter().map(|window| BrowserPage {
                tab: tab.id,
                window: Some(*window),
            });
            std::iter::once(BrowserPage::of_tab(tab.id)).chain(windows)
        })
    }

    fn open(&mut self, profile: Profile) -> Unique {
        let id = Unique::fresh();
        self.tabs.push(BrowserTab {
            id,
            profile,
            windows: Vec::new(),
        });
        id
    }

    pub(super) fn close(&mut self, tab: &PanelTab) {
        if let PanelTab::Preview(id) = tab {
            self.tabs.retain(|tab| tab.id != *id);
            self.picked.take_if(|picked| picked == id);
        }
    }

    fn profile(&self, id: Unique) -> Option<Profile> {
        let tab = self.tabs.iter().find(|tab| tab.id == id)?;
        Some(tab.profile)
    }
}

/// What becomes of the browser tabs of one panel, besides one that closes or comes forward.
pub enum BrowserChange {
    /// The user, or a page of theirs, opens one more. [`Reply::Browser`] says which.
    Open {
        profile: Profile,
        /// Whether the user named that profile, which the thread's agent then uses too.
        picked: bool,
        in_front: bool,
    },
    /// The agent of the panel's thread opens one or goes on in the one at `kept`, and works
    /// there from now on. [`Reply::Browser`] says in which.
    OpenForAgent {
        /// It takes another one all the same if this is in another profile than its new
        /// tabs are.
        kept: Option<Unique>,
        /// The profile that new tabs open in, unless the user named one for this thread.
        chosen: Profile,
        in_front: bool,
    },
    /// The agent works in this page from now on.
    Worked(BrowserPage),
    /// The page of this tab has these windows open.
    Windows { tab: Unique, windows: Vec<u64> },
}

/// The browser tab that [`BrowserChange::Open`] or [`BrowserChange::OpenForAgent`] opened or
/// took.
#[derive(Debug, PartialEq, Eq)]
pub struct OpenedBrowser {
    pub tab: Unique,
    /// The profile that a new one is to be made in.
    pub new_in: Option<Profile>,
}

/// Why an agent cannot do in the panel of its thread what it asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentRefusal {
    /// The window works on another server than the agent's.
    OtherServer,
    /// The agent's server was paired again, and the tabs from before went with the
    /// connection from before.
    NewConnection,
    /// The time that its request had is up.
    TooLate,
    /// The thread has no browser tab.
    NoTab,
    /// It has none by this name.
    NoSuchTab(String),
    /// The page is in a window that another one opened and may be waiting for.
    InWindow,
}

/// What an agent wants of the page it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserUse {
    /// To lead it elsewhere, or to run a script in it, which could do the same or type a
    /// password there.
    Lead,
    /// Anything else, as a person at the page could do it.
    Act,
}

impl Panel {
    pub(super) fn change_browsers(
        &mut self,
        change: BrowserChange,
        hidden: &ToolLayout,
    ) -> Option<Reply> {
        let (tabs, browsers) = self.tabs_and_browsers();
        let (opened, in_front) = match change {
            BrowserChange::Open {
                profile,
                picked,
                in_front,
            } => {
                let tab = browsers.open(profile);
                if picked {
                    browsers.picked = Some(tab);
                    // The agent goes on in the profile that the user named.
                    browsers.worked = None;
                }
                let new_in = Some(profile);
                (OpenedBrowser { tab, new_in }, in_front)
            }
            BrowserChange::OpenForAgent {
                kept,
                chosen,
                in_front,
            } => {
                let picked = browsers.picked.and_then(|id| browsers.profile(id));
                let profile = picked.unwrap_or(chosen);
                let kept = kept.filter(|id| browsers.profile(*id) == Some(profile));
                let opened = match kept {
                    Some(tab) => OpenedBrowser { tab, new_in: None },
                    None => OpenedBrowser {
                        tab: browsers.open(profile),
                        new_in: Some(profile),
                    },
                };
                browsers.worked = Some(BrowserPage::of_tab(opened.tab));
                (opened, in_front)
            }
            BrowserChange::Worked(page) => {
                browsers.worked = Some(page);
                return None;
            }
            BrowserChange::Windows { tab, windows } => {
                if let Some(tab) = browsers.tabs.iter_mut().find(|open| open.id == tab) {
                    tab.windows = windows;
                }
                return None;
            }
        };
        let tab = PanelTab::Preview(opened.tab);
        if in_front {
            tabs.open(tab, hidden);
        } else {
            tabs.open_behind(tab);
        }
        Some(Reply::Browser(opened))
    }

    /// The pages of its browser tabs, in the order the tabs opened, each before those of the
    /// windows it opened.
    pub fn browser_pages(&self) -> impl Iterator<Item = BrowserPage> {
        self.browsers().pages()
    }

    /// The page that an agent works in without naming one: the one it worked in last, the
    /// tab that shows, or the last that opened. A window that closed leaves its agent on the
    /// tab it came from.
    fn agents_page(&self) -> Option<BrowserPage> {
        let browsers = self.browsers();
        let is_open = |page: &BrowserPage| browsers.pages().any(|open| open == *page);
        let worked = browsers.worked.and_then(|worked| {
            let mut pages = [worked, BrowserPage::of_tab(worked.tab)].into_iter();
            pages.find(is_open)
        });
        let shown = || {
            let Some(PanelTab::Preview(id)) = self.tabs().active() else {
                return None;
            };
            Some(BrowserPage::of_tab(*id))
        };
        let last = || browsers.ids().last().map(BrowserPage::of_tab);
        worked.or_else(shown).or_else(last)
    }
}

impl State {
    /// Why nothing can be done any more, or right now, for an agent of `server` whose
    /// request has time until `deadline`.
    pub fn refuses_agent(
        &self,
        server: ServerId,
        deadline: Instant,
        now: Instant,
    ) -> Option<AgentRefusal> {
        if self.key_of(server).is_none() {
            Some(AgentRefusal::NewConnection)
        } else if self.servers.active().map(Server::id) != Some(server) {
            Some(AgentRefusal::OtherServer)
        } else if now >= deadline {
            Some(AgentRefusal::TooLate)
        } else {
            None
        }
    }

    /// Which browser tabs the threads of the server on screen have, for that to send what
    /// their agents ask to the window that has them.
    fn browser_report(&self) -> Option<(ServerId, ReportInput)> {
        let server = self.servers.active()?;
        let of_threads = self.panels().filter_map(|(owner, panel)| match owner {
            Owner::Thread(thread) => Some((thread, panel)),
            Owner::Nothing | Owner::Draft(_) => None,
        });
        let tabs = of_threads.flat_map(|(thread, panel)| {
            panel.browser_pages().map(|page| ReportedTab {
                thread_id: thread.clone(),
                tab_id: page.name(),
            })
        });
        let report = ReportInput {
            active: self.window.active(),
            thread_id: self.selected().cloned(),
            tabs: tabs.collect(),
        };
        Some((server.id(), report))
    }

    /// Whether a server knows of other browser tabs than there are, for which
    /// [`Input::UpdateEnded`](super::Input::UpdateEnded) is to come.
    pub(super) fn browsers_lag(&self) -> bool {
        *self.window.browsers_told() != self.browser_report()
    }

    /// Tells the server on screen of its browser tabs, and the one that the window left that
    /// it has none any more. It is looked at once an update is over, so a server that the
    /// window left and came back to within one only hears what is so in the end.
    pub(super) fn tell_browsers(&mut self, out: &mut Out) {
        let now = self.browser_report();
        if *self.window.browsers_told() == now {
            return;
        }
        let before = std::mem::replace(self.window.browsers_told_mut(), now.clone());
        let left = before.filter(|(server, _)| {
            // One that is removed or was paired again meanwhile is not there to hear.
            now.as_ref().map(|(now, _)| now) != Some(server) && self.key_of(*server).is_some()
        });
        let left = left.map(|(server, _)| (server, ReportInput::default()));
        let told = left.into_iter().chain(now);
        out.requests
            .extend(told.map(|(server, report)| Request::TellBrowsers { server, report }));
    }

    /// `server` began to follow the browser tabs anew, so it knows of none.
    pub(super) fn browsers_followed(&mut self, server: ServerId) {
        let told = self.window.browsers_told_mut();
        told.take_if(|(told, _)| *told == server);
    }

    /// The page of `thread` that its agent calls `name`, or else the one it works in, if the
    /// thread has any.
    pub fn browser_page(
        &self,
        thread: &ThreadId,
        name: Option<&str>,
    ) -> Result<Option<BrowserPage>, AgentRefusal> {
        let panel = self.panel_of(&Owner::Thread(thread.clone()));
        let Some(name) = name else {
            return Ok(panel.and_then(Panel::agents_page));
        };
        let mut pages = panel.into_iter().flat_map(Panel::browser_pages);
        let page = pages.find(|page| page.name() == name);
        page.map(Some)
            .ok_or_else(|| AgentRefusal::NoSuchTab(name.to_owned()))
    }

    /// The same for something that takes a page.
    pub fn browser_page_for(
        &self,
        thread: &ThreadId,
        name: Option<&str>,
        wanted: BrowserUse,
    ) -> Result<BrowserPage, AgentRefusal> {
        let page = self.browser_page(thread, name)?;
        let page = page.ok_or(AgentRefusal::NoTab)?;
        if page.window.is_some() && wanted == BrowserUse::Lead {
            return Err(AgentRefusal::InWindow);
        }
        Ok(page)
    }
}
