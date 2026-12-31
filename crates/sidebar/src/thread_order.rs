//! Local ordering of the threads under a project header. A server owns its
//! thread ids, and a group can include more than one checkout.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value, json};
use tern_protocol::ids::ThreadId;

use crate::{Entry, Listing, SidebarSettings};

type Groups = BTreeMap<String, Vec<ThreadId>>;

/// Shared by the preferences and the list's cache key, copied only on a drop.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadOrders(Arc<BTreeMap<String, Groups>>);

impl ThreadOrders {
    pub(crate) fn read(value: Option<&Value>) -> Self {
        let mut orders = BTreeMap::new();
        if let Some(servers) = value.and_then(Value::as_object) {
            for (origin, server) in servers {
                if let Some(groups) = server.as_object() {
                    let groups = groups
                        .iter()
                        .filter_map(|(key, ids)| {
                            let ids = serde_json::from_value(ids.clone()).ok()?;
                            Some((key.clone(), ids))
                        })
                        .collect();
                    orders.insert(origin.clone(), groups);
                }
            }
        }
        Self(Arc::new(orders))
    }

    pub(crate) fn stored(&self) -> Value {
        json!(self.0.as_ref())
    }

    /// Has the group `from` go by the key `to`, and says whether it had an
    /// order.
    pub(crate) fn move_group(&mut self, origin: &str, from: &str, to: String) -> bool {
        if self.get(origin, from).is_none() {
            return false;
        }
        if let Some(groups) = Arc::make_mut(&mut self.0).get_mut(origin)
            && let Some(order) = groups.remove(from)
        {
            groups.insert(to, order);
        }
        true
    }

    fn get(&self, origin: &str, group: &str) -> Option<&[ThreadId]> {
        Some(self.0.get(origin)?.get(group)?.as_slice())
    }
}

impl SidebarSettings {
    pub(crate) fn order(&self, origin: &str, group: &str) -> Option<&[ThreadId]> {
        if self.manual_thread_order {
            self.thread_orders.get(origin, group)
        } else {
            None
        }
    }

    /// Move a thread relative to another in the same group. Work from the
    /// full, current listing so a drag cannot pin a row or move it between
    /// groups. A drop back in place leaves automatic sorting on.
    pub fn move_thread(
        &mut self,
        origin: &str,
        listing: &Listing,
        group: &str,
        source: &ThreadId,
        target: &ThreadId,
        after: bool,
    ) -> bool {
        let mut entries = listing.entries.iter();
        if !entries.any(|entry| matches!(entry, Entry::Group(g) if g.key == group)) {
            return false;
        }
        let mut ids: Vec<_> = entries
            .map_while(|entry| match entry {
                Entry::Thread { id, grouped: true } => Some(id.clone()),
                _ => None,
            })
            .collect();
        let Some(from) = ids.iter().position(|id| id == source) else {
            return false;
        };
        let moved = ids.remove(from);
        let Some(anchor) = ids.iter().position(|id| id == target) else {
            return false;
        };
        let to = anchor + usize::from(after);
        if from == to {
            return false;
        }
        ids.insert(to, moved);
        Arc::make_mut(&mut self.thread_orders.0)
            .entry(origin.to_owned())
            .or_default()
            .insert(group.to_owned(), ids);
        self.manual_thread_order = true;
        true
    }
}
