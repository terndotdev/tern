//! What the sidebar lists, top to bottom: the working shelf, the pinned
//! threads, each project group's threads, then the snoozed and settled
//! shelves.
//!
//! The list is plain data, so the app draws only the entries on screen and
//! the shortcuts that step through threads follow the same order.
//!
//! `spot` works out what places each thread and project, and `order` sorts
//! them by that alone.
//!
//! `rows` puts the lists of the servers tern follows together, with the
//! threads found by their messages, into the rows the sidebar draws.
//!
//! The crate also holds what the sidebar does to threads: pins and their
//! order, snoozes, settles and their undo, which of these still wait for the
//! server's answer, the archive, the threads picked together, title
//! regeneration, which threads the user saw, what a thread's hover card lists,
//! which project is the No project, the search of the threads' messages, and the
//! sidebar's text (`text`). It knows nothing about the UI.

pub mod archive;
pub mod awaited;
pub mod badge;
pub mod card;
pub mod command;
pub mod groups;
pub mod hover_card;
pub mod menus;
pub mod no_project;
pub mod order;
pub mod pin_order;
pub mod row_layout;
pub mod rows;
pub mod search;
pub mod selection;
pub mod settings;
pub mod shown;
pub mod snooze;
pub mod spot;
pub mod status;
#[cfg(feature = "testing")]
pub mod testing;
pub mod text;
pub mod thread_order;
pub mod title;
pub mod undo;
pub mod visits;
pub mod width;

use std::collections::BTreeSet;

use jiff::Timestamp;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::ThreadShell;

use order::Arrangement;
pub use settings::SidebarSettings;
use spot::{Around, Spot, Spots};
use tern_core::Shell;
use tern_core::shell::Shelves;

/// What the list depends on besides the shell.
#[derive(Debug, Clone, Copy)]
pub struct View<'a> {
    /// The server whose thread order applies to this listing.
    pub origin: &'a str,
    pub settings: &'a SidebarSettings,
    /// Narrows the list to the threads whose title matches.
    pub query: &'a str,
    /// The shelves the user opened.
    pub shelves: Shelves,
    /// The keys of the groups the user folded.
    pub collapsed: &'a BTreeSet<String>,
    pub now: Timestamp,
}

impl View<'_> {
    fn around(&self) -> Around<'_> {
        Around {
            origin: self.origin,
            settings: self.settings,
            query: self.query,
            now: self.now,
            // It says how tall a card is, which no listing tells.
            has_branch: &|_| false,
        }
    }

    fn arrangement(&self) -> Arrangement {
        Arrangement {
            orders: self.settings.orders().cloned(),
            collapsed: self.collapsed.clone(),
            shelves: self.shelves,
            searching: !self.query.trim().is_empty(),
            layout: self.settings.row_layout.clone(),
        }
    }
}

/// One line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// A thread at work, as a card on the shelf at the top.
    Working(ThreadId),
    Heading(Heading),
    /// A project group's header.
    Group(Group),
    /// A thread under a heading or a group. `grouped` when its group's
    /// header already names its project.
    Thread {
        id: ThreadId,
        grouped: bool,
    },
}

/// The header over a shelf of threads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heading {
    Pinned,
    Snoozed { count: usize, open: bool },
    Settled { count: usize, open: bool },
}

/// A part of the list that is folded until the user opens it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shelf {
    Snoozed,
    Settled,
}

impl Shelf {
    /// Whether it is among `opened`.
    pub fn of(self, opened: &mut Shelves) -> &mut bool {
        match self {
            Self::Snoozed => &mut opened.snoozed,
            Self::Settled => &mut opened.settled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub key: String,
    /// The project that stands for the group, whose name and badge it shows.
    pub project: ProjectId,
    pub title: String,
    /// The threads listed under it, folded or not.
    pub count: usize,
    pub collapsed: bool,
}

/// The sidebar's entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<Entry>,
}

impl Listing {
    /// The threads in the order the list shows them.
    pub fn threads(&self) -> impl Iterator<Item = &ThreadId> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Working(id) | Entry::Thread { id, .. } => Some(id),
            _ => None,
        })
    }

    /// The thread `step` places from `current`, stopping at either end.
    /// With none selected, the first or the last.
    pub fn step(&self, current: Option<&ThreadId>, step: isize) -> Option<ThreadId> {
        let order: Vec<&ThreadId> = self.threads().collect();
        let last = order.len().checked_sub(1)?;
        let index = match current.and_then(|id| order.iter().position(|thread| *thread == id)) {
            Some(index) => index.saturating_add_signed(step).min(last),
            None if step < 0 => last,
            None => 0,
        };
        Some(order[index].clone())
    }
}

/// The sidebar's list of a server's shell.
pub trait ShellSidebar {
    /// The sidebar's entries under `view`.
    fn sidebar(&self, view: &View) -> Listing;

    /// The thread to open once `current` and `also` are settled. See
    /// [`Shell`]'s implementation.
    fn after_settling_in(
        &self,
        current: &ThreadShell,
        also: &[ThreadId],
        view: &View,
    ) -> Option<ThreadId>;
}

impl ShellSidebar for Shell {
    fn sidebar(&self, view: &View) -> Listing {
        Spots::of(self, &view.around()).listing(&view.arrangement())
    }

    /// The thread to open once `current` and `also` are settled: the next
    /// one the sidebar lists that is neither settled nor snoozed, wrapping
    /// round to the top. `None` when there is none, or `current` is not
    /// listed. `current` is the thread's row from before it was settled, which
    /// says where it was in the list, as its row here may be settled already.
    ///
    /// Ported from `planForwardNavigation` in
    /// `upstream/apps/web/src/components/Sidebar.tsx`.
    fn after_settling_in(
        &self,
        current: &ThreadShell,
        also: &[ThreadId],
        view: &View,
    ) -> Option<ThreadId> {
        let around = view.around();
        let mut spots = Spots::of(self, &around);
        let mut threads = spots.threads.iter_mut();
        let spot = threads.find(|spot| spot.id == current.id)?;
        *spot = Spot::of(current, &around)?;
        let listing = spots.listing(&view.arrangement());
        let order: Vec<&ThreadId> = listing.threads().collect();
        let index = order.iter().position(|thread| *thread == &current.id)?;
        let is_open = |id: &ThreadId| {
            let mut threads = spots.threads.iter();
            threads.any(|spot| &spot.id == id && !spot.place.is_put_away())
        };
        let mut others = order[index + 1..].iter().chain(&order[..index]);
        others
            .find(|id| !also.contains(id) && is_open(id))
            .map(|id| (*id).clone())
    }
}

#[cfg(test)]
mod tests;
