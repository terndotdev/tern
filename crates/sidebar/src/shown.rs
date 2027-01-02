//! What the card of a thread shows, as a value of its own. Whoever draws the list asks for
//! those of the rows in sight, and can tell which are others by comparing them.

use jiff::Timestamp;
use tern_protocol::shell::{ProjectShell, ThreadShell};

use crate::SidebarSettings;
use crate::badge::Badge;
use crate::card::{Line, Shows, pull_request_label};
use crate::groups::group_key;
use crate::hover_card::{Branch, Checkout};
use crate::status::{self, Status};

/// What the card of a thread shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownThread {
    pub title: String,
    pub pinned: bool,
    pub lines: Vec<Line>,
    /// The title of its project, or nothing where its server has none for it.
    pub project: String,
    /// Whether that is the No project.
    pub no_project: bool,
    /// The group that its project is in, within which the user can put it elsewhere.
    pub group: Option<String>,
    /// What its server is called.
    pub machine: String,
    pub branch: Option<Branch<String>>,
    pub pull_request: Option<String>,
    /// The driver of the agent that runs it, whose mark it has.
    pub driver: Option<String>,
    pub when: When,
    /// What it costs its computer, while that is a lot.
    pub pressure: Option<String>,
    pub selected: bool,
    /// Whether the user has not seen yet what it notified of.
    pub unseen: bool,
}

impl ShownThread {
    pub fn badge(&self) -> Badge<'_> {
        if self.no_project {
            Badge::NoProject
        } else {
            Badge::Project(&self.project)
        }
    }
}

/// What the place of the time says. How long ago something was goes by when it is drawn,
/// so that the value stays the same while the time passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Status(Status),
    /// It was last active then, if that is known.
    Active(Option<Timestamp>),
}

/// What the card of a thread goes by.
pub struct AroundThread<'a> {
    pub thread: &'a ThreadShell,
    pub project: Option<&'a ProjectShell>,
    /// Whether that is the No project.
    pub no_project: bool,
    pub settings: &'a SidebarSettings,
    /// Whether the card is in the group of its project, which has the project's name.
    pub grouped: bool,
    pub machine: String,
    pub checkout: Checkout<'a>,
    pub driver: Option<&'a str>,
    pub pressure: Option<String>,
    pub selected: bool,
    pub unseen: bool,
}

impl AroundThread<'_> {
    pub fn shown(self) -> ShownThread {
        let Self {
            thread,
            project,
            no_project,
            settings,
            grouped,
            machine,
            checkout,
            driver,
            pressure,
            selected,
            unseen,
        } = self;
        let branch = Branch::of(thread, checkout).map(Branch::owned);
        let pinned = thread.pinned_at.is_some();
        let shows = Shows::of(thread, branch.is_some());
        let when = match Status::of(thread) {
            Some(status) => When::Status(status),
            None => When::Active(status::active_at(thread)),
        };
        ShownThread {
            title: thread.title.clone(),
            pinned,
            lines: shows.lines(&settings.row_layout, grouped, pinned),
            project: project.map_or_else(String::new, |project| project.title.clone()),
            no_project,
            group: project.map(|project| group_key(project, settings)),
            machine,
            branch,
            pull_request: pull_request_label(thread),
            driver: driver.map(str::to_owned),
            when,
            pressure,
            selected,
            unseen,
        }
    }
}
