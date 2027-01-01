//! What the sidebar lists, top to bottom: the working shelf, the pinned
//! threads, each project group's threads, then the snoozed and settled
//! shelves.
//!
//! The list is plain data, so the app draws only the entries on screen and
//! the shortcuts that step through threads follow the same order.
//!
//! `rows` puts the lists of the servers tern follows together, with the
//! threads found by their messages, into the rows the sidebar draws.
//!
//! The crate also holds what the sidebar does to threads: pins and their
//! order, snoozes, settles and their undo, which of these still wait for the
//! server's answer, the archive, the threads picked together, title
//! regeneration, which threads the user saw, what a thread's hover card lists,
//! which project is the No project, and the search of the threads' messages. It
//! knows nothing about the UI.

pub mod archive;
pub mod awaited;
pub mod badge;
pub mod card;
pub mod command;
pub mod groups;
pub mod hover_card;
pub mod menus;
pub mod no_project;
pub mod pin_order;
pub mod row_layout;
pub mod rows;
pub mod search;
pub mod sections;
pub mod selection;
pub mod settings;
pub mod snooze;
pub mod status;
#[cfg(feature = "testing")]
pub mod testing;
pub mod thread_order;
pub mod title;
pub mod undo;
pub mod visits;
pub mod width;

use std::collections::BTreeSet;

use jiff::Timestamp;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::ThreadShell;

use sections::{pinned_threads, settled_threads, snoozed_threads};
pub use settings::SidebarSettings;
use tern_core::shell::{Section, Shelves, section};
use tern_core::{Shell, matches_query};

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
    fn searching(&self) -> bool {
        !self.query.trim().is_empty()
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

/// Whether `thread` sits on the working shelf under `view`.
fn on_shelf(thread: &ThreadShell, view: &View) -> bool {
    view.settings.working_shelf && status::is_working(thread)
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
    /// The sidebar's entries under `view`.
    ///
    /// Each thread shows once. A snooze outranks Settled, Settled a pin,
    /// and a pin the working shelf. While searching, every shelf and group
    /// opens, and a group with no match is left out.
    fn sidebar(&self, view: &View) -> Listing {
        let searching = view.searching();
        let listed: Vec<(&ThreadShell, Section)> = self
            .threads
            .iter()
            .filter(|thread| thread.lineage.is_listed() && matches_query(&thread.title, view.query))
            .map(|thread| (thread, section(thread, view.now)))
            .collect();
        let in_section = |wanted: Section| {
            listed
                .iter()
                .filter(move |(_, section)| *section == wanted)
                .map(|(thread, _)| *thread)
        };
        let mut entries = Vec::new();

        let mut working: Vec<&ThreadShell> = in_section(Section::Active)
            .filter(|thread| on_shelf(thread, view))
            .collect();
        // Newest first by when the user last asked for work.
        working.sort_by_cached_key(|thread| {
            let asked = thread
                .latest_user_authored_message_at
                .as_deref()
                .or(thread.latest_run_requested_at.as_deref())
                .and_then(|at| at.parse::<Timestamp>().ok());
            let created = thread.created_at.parse::<Timestamp>().ok();
            (std::cmp::Reverse(asked.max(created)), thread.id.0.clone())
        });
        entries.extend(
            working
                .iter()
                .map(|thread| Entry::Working(thread.id.clone())),
        );

        let pinned: Vec<&ThreadShell> = pinned_threads(self, view.now)
            .into_iter()
            .filter(|thread| matches_query(&thread.title, view.query))
            .collect();
        if !pinned.is_empty() {
            entries.push(Entry::Heading(Heading::Pinned));
            entries.extend(pinned.iter().map(|thread| Entry::Thread {
                id: thread.id.clone(),
                grouped: false,
            }));
        }

        let active: Vec<&ThreadShell> = in_section(Section::Active)
            .filter(|thread| !on_shelf(thread, view))
            .collect();
        let mut project_groups = groups::group_projects(&self.projects, view.settings);
        groups::sort_groups(
            &mut project_groups,
            &self.threads,
            view.settings.project_sort,
        );
        for group in project_groups {
            let mut threads: Vec<&ThreadShell> = active
                .iter()
                .copied()
                .filter(|thread| group.contains(&thread.project_id))
                .collect();
            // While searching, a group with no match is noise.
            if searching && threads.is_empty() {
                continue;
            }
            groups::sort_threads(
                &mut threads,
                view.settings.thread_sort,
                view.settings.order(view.origin, &group.key),
            );
            let collapsed = !searching && view.collapsed.contains(&group.key);
            let representative = group.representative();
            entries.push(Entry::Group(Group {
                key: group.key.clone(),
                project: representative.id.clone(),
                title: representative.title.clone(),
                count: threads.len(),
                collapsed,
            }));
            if !collapsed {
                entries.extend(threads.iter().map(|thread| Entry::Thread {
                    id: thread.id.clone(),
                    grouped: true,
                }));
            }
        }

        let shelf = |entries: &mut Vec<Entry>,
                     threads: Vec<&ThreadShell>,
                     heading: fn(usize, bool) -> Heading,
                     open: bool| {
            let threads: Vec<&ThreadShell> = threads
                .into_iter()
                .filter(|thread| matches_query(&thread.title, view.query))
                .collect();
            let open = open || searching;
            entries.push(Entry::Heading(heading(threads.len(), open)));
            if open {
                entries.extend(threads.iter().map(|thread| Entry::Thread {
                    id: thread.id.clone(),
                    grouped: false,
                }));
            }
            threads.len()
        };
        let snoozed = snoozed_threads(self, view.now);
        if snoozed
            .iter()
            .any(|thread| matches_query(&thread.title, view.query))
        {
            shelf(
                &mut entries,
                snoozed,
                |count, open| Heading::Snoozed { count, open },
                view.shelves.snoozed,
            );
        }
        // The settled threads close the list under their heading, which
        // always shows with how many there are, as upstream's
        // `settled-header`. A search shows it only with a match.
        let settled = settled_threads(self, view.now);
        if !searching
            || settled
                .iter()
                .any(|thread| matches_query(&thread.title, view.query))
        {
            shelf(
                &mut entries,
                settled,
                |count, open| Heading::Settled { count, open },
                view.shelves.settled,
            );
        }
        Listing { entries }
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
        let mut before = self.clone();
        let row = before.threads.iter_mut().find(|row| row.id == current.id)?;
        row.clone_from(current);
        let listing = before.sidebar(view);
        let order: Vec<&ThreadId> = listing.threads().collect();
        let index = order.iter().position(|thread| *thread == &current.id)?;
        order[index + 1..]
            .iter()
            .chain(&order[..index])
            .find(|id| {
                !also.contains(id)
                    && self.threads.iter().any(|thread| {
                        &&thread.id == *id
                            && !matches!(
                                section(thread, view.now),
                                Section::Settled | Section::Snoozed
                            )
                    })
            })
            .map(|id| (*id).clone())
    }
}

#[cfg(test)]
mod tests;
