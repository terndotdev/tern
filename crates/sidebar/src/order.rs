//! The order of a server's list, from what places its rows.
//!
//! It sees the [`Spots`] and the [`Arrangement`] alone. So the list stays as it is while
//! these do, whatever else of a thread changes.

use std::collections::{BTreeSet, HashMap};

use tern_core::shell::Shelves;
use tern_protocol::ids::ThreadId;

use crate::groups::sorted_groups;
use crate::spot::{Place, Spot, Spots};
use crate::thread_order::ThreadOrders;
use crate::{Entry, Group, Heading, Listing};

/// How the user has the list arranged, apart from what sorts it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Arrangement {
    /// The orders of the user's own, unless the lists go by time alone.
    pub orders: Option<ThreadOrders>,
    /// The keys of the groups the user folded.
    pub collapsed: BTreeSet<String>,
    /// The shelves the user opened.
    pub shelves: Shelves,
    /// Whether the user searches, which opens every shelf and group and leaves out those
    /// with nothing found.
    pub searching: bool,
}

impl Spots {
    /// The list of the server at `origin`.
    ///
    /// Each thread shows once. A snooze outranks Settled, Settled a pin, and a pin the
    /// working shelf.
    pub fn listing(&self, origin: &str, arrangement: &Arrangement) -> Listing {
        let Arrangement {
            orders,
            collapsed,
            shelves,
            searching,
        } = arrangement;
        let parts = Parts::of(&self.threads);
        let row = |spot: &&Spot, grouped| Entry::Thread {
            id: spot.id.clone(),
            grouped,
        };
        let mut entries = Vec::new();

        let working = parts.working.iter();
        entries.extend(working.map(|spot| Entry::Working(spot.id.clone())));

        if !parts.pinned.is_empty() {
            entries.push(Entry::Heading(Heading::Pinned));
            entries.extend(parts.pinned.iter().map(|spot| row(spot, false)));
        }

        for group in sorted_groups(self) {
            let active = parts.active.iter().copied();
            let threads = active.filter(|spot| group.contains(&spot.project));
            let order = orders.as_ref().and_then(|all| all.get(origin, group.key));
            let threads = sorted_group(threads, order.unwrap_or_default());
            if *searching && threads.is_empty() {
                continue;
            }
            let collapsed = !searching && collapsed.contains(group.key);
            let representative = group.representative();
            entries.push(Entry::Group(Group {
                key: group.key.to_owned(),
                project: representative.id.clone(),
                title: representative.title.clone(),
                count: threads.len(),
                collapsed,
            }));
            if !collapsed {
                entries.extend(threads.iter().map(|spot| row(spot, true)));
            }
        }

        let mut shelf = |threads: &[&Spot], heading: fn(usize, bool) -> Heading, open: bool| {
            let open = open || *searching;
            entries.push(Entry::Heading(heading(threads.len(), open)));
            if open {
                entries.extend(threads.iter().map(|spot| row(spot, false)));
            }
        };
        if !parts.snoozed.is_empty() {
            let heading = |count, open| Heading::Snoozed { count, open };
            shelf(&parts.snoozed, heading, shelves.snoozed);
        }
        // The settled threads close the list under their heading, which always shows with
        // how many there are, as upstream's `settled-header`.
        if !(*searching && parts.settled.is_empty()) {
            let heading = |count, open| Heading::Settled { count, open };
            shelf(&parts.settled, heading, shelves.settled);
        }
        Listing { entries }
    }
}

/// The threads that the search finds, by the part of the list they are in. All but those of
/// the groups are sorted.
#[derive(Default)]
struct Parts<'a> {
    working: Vec<&'a Spot>,
    pinned: Vec<&'a Spot>,
    active: Vec<&'a Spot>,
    snoozed: Vec<&'a Spot>,
    settled: Vec<&'a Spot>,
}

impl<'a> Parts<'a> {
    fn of(threads: &'a [Spot]) -> Self {
        let mut parts = Self::default();
        for spot in threads.iter().filter(|spot| spot.found) {
            let part = match spot.place {
                Place::Working(_) => &mut parts.working,
                Place::Pinned(_) => &mut parts.pinned,
                Place::Active(_) => &mut parts.active,
                Place::Snoozed(..) => &mut parts.snoozed,
                Place::Settled(..) => &mut parts.settled,
            };
            part.push(spot);
        }
        for part in [&mut parts.working, &mut parts.pinned] {
            part.sort_by(|a, b| (&a.place, &a.id).cmp(&(&b.place, &b.id)));
        }
        // Equal ones keep the server's order.
        for part in [&mut parts.snoozed, &mut parts.settled] {
            part.sort_by(|a, b| a.place.cmp(&b.place));
        }
        parts
    }
}

/// The threads of a group in their order. Those that are not in the `order` of the user's own
/// come first, as the newest are not in it yet.
fn sorted_group<'a>(threads: impl Iterator<Item = &'a Spot>, order: &[ThreadId]) -> Vec<&'a Spot> {
    let ranks = order.iter().enumerate().map(|(rank, id)| (id, rank));
    let ranks: HashMap<&ThreadId, usize> = ranks.collect();
    let mut ranked: Vec<(Option<usize>, &Spot)> = threads
        .map(|spot| (ranks.get(&spot.id).copied(), spot))
        .collect();
    ranked.sort_by(|(a_rank, a), (b_rank, b)| {
        (a_rank, &a.place, &a.id).cmp(&(b_rank, &b.place, &b.id))
    });
    ranked.into_iter().map(|(_, spot)| spot).collect()
}
