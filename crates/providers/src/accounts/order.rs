//! Local presentation order for the instance cards in Settings. The provider
//! list itself stays in its original order for every other caller.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{Instance, Service, adds_instances};

/// Server origin, then driver, then instance IDs. Names can change or repeat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DisplayOrders(BTreeMap<String, BTreeMap<String, Vec<String>>>);

pub struct Card {
    pub instance: Instance,
    pub primary: bool,
}

impl DisplayOrders {
    pub fn cards(&self, server: &str, service: Service, instances: Vec<Instance>) -> Vec<Card> {
        // Shared settings and removal actions belong to the original primary,
        // even when another card is displayed above it.
        let mut cards: Vec<_> = instances
            .into_iter()
            .enumerate()
            .map(|(index, instance)| Card {
                instance,
                primary: index == 0,
            })
            .collect();
        if adds_instances(service)
            && let Some(order) = self
                .0
                .get(server)
                .and_then(|drivers| drivers.get(service.driver()))
        {
            // Stable sorting leaves new accounts in their usual order at the end.
            cards.sort_by_key(|card| {
                order
                    .iter()
                    .position(|id| *id == card.instance.id)
                    .unwrap_or(usize::MAX)
            });
        }
        cards
    }

    /// Saved ordering for a local presentation list. Unknown new IDs stay in server order.
    pub fn sorted(&self, server: &str, list: &str, mut ids: Vec<String>) -> Vec<String> {
        if let Some(order) = self.0.get(server).and_then(|lists| lists.get(list)) {
            ids.sort_by_key(|id| {
                order
                    .iter()
                    .position(|saved| saved == id)
                    .unwrap_or(usize::MAX)
            });
        }
        ids
    }

    /// Insert an item next to another live item. The keys of nested lists include their instance.
    pub fn place(
        &mut self,
        server: &str,
        list: &str,
        ids: Vec<String>,
        source: &str,
        target: &str,
        after: bool,
    ) -> bool {
        if server.is_empty() || source == target {
            return false;
        }
        let mut ids = self.sorted(server, list, ids);
        let Some(from) = ids.iter().position(|id| id == source) else {
            return false;
        };
        let moving = ids.remove(from);
        let Some(near) = ids.iter().position(|id| id == target) else {
            return false;
        };
        let to = near + usize::from(after);
        if from == to {
            return false;
        }
        ids.insert(to, moving);
        self.save_list(server, list, ids);
        true
    }

    pub fn move_by(
        &mut self,
        server: &str,
        service: Service,
        instances: Vec<Instance>,
        id: &str,
        step: isize,
    ) -> bool {
        if server.is_empty() || !adds_instances(service) || !matches!(step, -1 | 1) {
            return false;
        }
        let mut ids: Vec<_> = self
            .cards(server, service, instances)
            .into_iter()
            .map(|card| card.instance.id)
            .collect();
        let Some(from) = ids.iter().position(|key| key == id) else {
            return false;
        };
        let Some(to) = from.checked_add_signed(step).filter(|to| *to < ids.len()) else {
            return false;
        };
        ids.swap(from, to);
        self.set(server, service, ids);
        true
    }

    fn set(&mut self, server: &str, service: Service, ids: Vec<String>) {
        self.save_list(server, service.driver(), ids);
    }

    fn save_list(&mut self, server: &str, list: &str, ids: Vec<String>) {
        self.0
            .entry(server.to_owned())
            .or_default()
            .insert(list.to_owned(), ids);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::instances;
    use serde_json::json;

    #[test]
    fn refreshed_cards_keep_identity_and_primary_across_renames_additions_and_removals() {
        let mut orders = DisplayOrders::default();
        for service in [Service::Codex, Service::Google] {
            let primary = service.default_instance();
            let account = |name: &str| json!({"driver":service.driver(),"displayName":name});
            let mut saved = serde_json::Map::from_iter([
                (primary.to_owned(), account("Main")),
                ("a".into(), account("Same")),
                ("b".into(), account("Same")),
            ]);
            let cards = |orders: &DisplayOrders, saved: &_| {
                orders.cards("one", service, instances(service, &[], saved))
            };
            let mut step =
                |id, by| orders.move_by("one", service, instances(service, &[], &saved), id, by);
            assert!(!step(primary, -1));
            assert!(!step("missing", 1));
            assert!(!step("b", 1));
            assert!(step("b", -1));
            assert!(step("b", -1));
            let shown = cards(&orders, &saved);
            assert_eq!(shown[0].instance.id, "b");
            assert!(!shown[0].primary);
            assert_eq!(shown[1].instance.id, primary);
            assert!(shown[1].primary);
            saved.remove("a");
            saved.insert("b".into(), account("Z"));
            saved.insert("new".into(), account("A"));
            let refreshed = cards(&orders, &saved);
            assert_eq!(
                refreshed
                    .iter()
                    .map(|c| c.instance.id.as_str())
                    .collect::<Vec<_>>(),
                ["b", primary, "new"]
            );
            assert_eq!(instances(service, &[], &saved)[0].id, primary);
        }
    }

    #[test]
    fn placing_a_registration_persists_in_only_its_instance_and_server() {
        let mut orders = DisplayOrders::default();
        let list = "codex/registrations/primary";
        let ids = || vec!["a".into(), "b".into(), "c".into()];
        assert!(orders.place("one", list, ids(), "c", "a", false));
        assert!(!orders.place("one", list, ids(), "missing", "a", true));
        assert!(orders.place("one", list, ids(), "c", "b", true));
        assert!(orders.place("one", list, ids(), "b", "a", false));
        let saved = serde_json::to_value(&orders).unwrap();
        let restored: DisplayOrders = serde_json::from_value(saved).unwrap();
        assert_eq!(restored.sorted("one", list, ids()), ["b", "a", "c"]);
        assert_eq!(restored.sorted("two", list, ids()), ids());
        assert_eq!(
            restored.sorted("one", "codex/registrations/other", ids()),
            ids()
        );
        assert_eq!(
            restored.sorted("one", list, vec!["c".into(), "new".into(), "b".into()]),
            ["b", "c", "new"]
        );
    }

    #[test]
    fn identical_ids_are_scoped_to_one_server_and_driver() {
        let mut orders = DisplayOrders::default();
        orders.set("one", Service::Codex, vec!["b".into(), "a".into()]);
        let first = |server, service| {
            let instances = ["a", "b"].map(|id| Instance {
                id: id.into(),
                via: None,
            });
            orders.cards(server, service, instances.into())[0]
                .instance
                .id
                .clone()
        };
        assert_eq!(first("one", Service::Codex), "b");
        assert_eq!(first("two", Service::Codex), "a");
        assert_eq!(first("one", Service::Google), "a");
    }
}
