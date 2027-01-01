//! What places a server's threads and projects in the sidebar's list, worked out of its
//! rows. [`order`](crate::order) goes by these values alone, so a row that changes and
//! keeps its spot moves nothing, and an order by something new has to be in here.

use std::cmp::Reverse;

use jiff::Timestamp;
use tern_core::shell::{Section, section};
use tern_core::{Shell, matches_query};
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::{ProjectShell, ThreadShell};

use crate::card::Shows;
use crate::groups::{group_key, is_at_root, project_time, thread_time};
use crate::settings::{ProjectSort, SidebarSettings, ThreadSort};
use crate::status::is_working;

/// What the spots go by besides the rows.
#[derive(Clone, Copy)]
pub struct Around<'a> {
    /// The server, whose threads the user has in an order of their own.
    pub origin: &'a str,
    pub settings: &'a SidebarSettings,
    /// What the user searches for.
    pub query: &'a str,
    pub now: Timestamp,
    /// Whether the card of a thread has a branch to show, which its folder says.
    pub has_branch: &'a dyn Fn(&ThreadShell) -> bool,
}

/// What places the threads and the projects of a server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spots {
    pub origin: String,
    /// Those that are not archived, in the server's order.
    pub projects: Vec<ProjectSpot>,
    /// Those that lists show, in the server's order, whether the search finds them or not.
    pub threads: Vec<Spot>,
}

/// What places a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spot {
    pub id: ThreadId,
    pub project: ProjectId,
    /// Whether its title has what the user searches for.
    pub found: bool,
    /// The time by which it counts for its project's group.
    pub group_time: Option<Timestamp>,
    pub place: Place,
    /// By which its card is as tall as it is.
    pub shows: Shows,
}

/// Where a thread is in the list, with what it is sorted by there. Of two in the same part
/// the lesser comes first. Two that are equal go by their ids on the working shelf, among
/// the pins and in a group, and keep the server's order on the other shelves.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    /// On the working shelf, by when the user last asked for work, else when it was made.
    Working(Reverse<Option<Timestamp>>),
    Pinned(Pin),
    /// In its project's group, which an order of the user's own goes before.
    Active(Reverse<Option<Timestamp>>),
    /// By when it wakes, then by its last change.
    Snoozed(Option<String>, Reverse<String>),
    /// By when it was settled, then by its last change.
    Settled(Reverse<Option<String>>, Reverse<String>),
}

/// Where a pinned thread is among the pins.
///
/// Ported from `sortPinnedThreadsByOrderKey` in
/// `upstream/packages/client-runtime/src/state/threadSort.ts`.
// A server writes its times in one fixed-width format in UTC, so the text of two compares
// as they do. So do those of the snoozed and the settled threads.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pin {
    /// Put there by hand, by its key.
    Arranged(String),
    /// By when it was made, below those.
    Made(Reverse<String>),
}

/// What places a project, and its group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSpot {
    pub id: ProjectId,
    /// The key of the group it joins.
    pub group: String,
    pub title: String,
    /// Whether its folder is the root of its repository, so it stands for the group.
    pub at_root: bool,
    /// What its group is sorted by while that has no thread.
    pub time: Option<Timestamp>,
}

impl Spots {
    pub fn of(shell: &Shell, around: &Around<'_>) -> Self {
        let projects = shell.projects.iter();
        let threads = shell.threads.iter();
        Self {
            origin: around.origin.to_owned(),
            projects: projects
                .filter_map(|project| ProjectSpot::of(project, around.settings))
                .collect(),
            threads: threads
                .filter_map(|thread| Spot::of(thread, around))
                .collect(),
        }
    }
}

impl Spot {
    /// That of `thread`, or `None` for one that no list shows, such as a subagent's.
    pub fn of(thread: &ThreadShell, around: &Around<'_>) -> Option<Self> {
        let Around {
            origin: _,
            settings,
            query,
            now,
            has_branch,
        } = *around;
        let counts_by = match settings.project_sort {
            ProjectSort::UpdatedAt => ThreadSort::UpdatedAt,
            ProjectSort::CreatedAt => ThreadSort::CreatedAt,
        };
        thread.lineage.is_listed().then(|| Self {
            id: thread.id.clone(),
            project: thread.project_id.clone(),
            found: matches_query(&thread.title, query),
            group_time: thread_time(thread, counts_by),
            place: Place::of(thread, settings, now),
            shows: Shows::of(thread, has_branch(thread)),
        })
    }
}

impl Place {
    fn of(thread: &ThreadShell, settings: &SidebarSettings, now: Timestamp) -> Self {
        let changed = || Reverse(thread.updated_at.clone());
        match section(thread, now) {
            Section::Snoozed => Self::Snoozed(thread.snoozed_until.clone(), changed()),
            Section::Settled => Self::Settled(Reverse(thread.settled_at.clone()), changed()),
            Section::Pinned => Self::Pinned(Pin::of(thread)),
            Section::Active if settings.working_shelf && is_working(thread) => {
                let parse = |at: &str| at.parse::<Timestamp>().ok();
                let wrote = thread.latest_user_authored_message_at.as_deref();
                let asked = wrote.or(thread.latest_run_requested_at.as_deref());
                Self::Working(Reverse(
                    asked.and_then(parse).max(parse(&thread.created_at)),
                ))
            }
            Section::Active => Self::Active(Reverse(thread_time(thread, settings.thread_sort))),
        }
    }

    /// Whether the thread waits below the groups, and is not gone on with.
    pub fn is_put_away(&self) -> bool {
        match self {
            Self::Snoozed(..) | Self::Settled(..) => true,
            Self::Working(_) | Self::Pinned(_) | Self::Active(_) => false,
        }
    }
}

impl Pin {
    fn of(thread: &ThreadShell) -> Self {
        match &thread.pin_order_key {
            Some(key) => Self::Arranged(key.clone()),
            None => Self::Made(Reverse(thread.created_at.clone())),
        }
    }
}

impl ProjectSpot {
    /// That of `project`, or `None` for one that is archived.
    fn of(project: &ProjectShell, settings: &SidebarSettings) -> Option<Self> {
        project.archived_at.is_none().then(|| Self {
            id: project.id.clone(),
            group: group_key(project, settings),
            title: project.title.clone(),
            at_root: is_at_root(project),
            time: project_time(project, settings.project_sort),
        })
    }
}

/// The pinned threads of every project, in the order of the list.
pub fn pinned_threads(shell: &Shell, now: Timestamp) -> Vec<&ThreadShell> {
    let threads = shell.threads.iter();
    let mut pinned: Vec<&ThreadShell> = threads
        .filter(|thread| thread.lineage.is_listed() && section(thread, now) == Section::Pinned)
        .collect();
    pinned.sort_by_cached_key(|thread| (Pin::of(thread), thread.id.clone()));
    pinned
}

#[cfg(test)]
mod tests;
