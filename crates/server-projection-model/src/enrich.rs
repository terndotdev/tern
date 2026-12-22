//! What project enrichment keeps of its lookups (`ProjectEnrichmentService` and the
//! `RepositoryIdentityResolver` caches under it): what a read gets for a workspace root now,
//! which roots are asked for and in what order, how long a root and an identity stay known, and
//! what an invalidation or an interrupted lookup leaves behind.
//!
//! `tern-server-projection`'s `enrich` holds it behind a lock, runs the lookups on its workers and
//! publishes each finished one. The time is handed in.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::identity::{Identity, Root};

/// `DEFAULT_CACHE_CAPACITY` and `DEFAULT_MAX_PENDING`.
const CAPACITY: usize = 512;
/// `DEFAULT_SUCCESS_TTL` of the enrichment cache.
const FRESH: Duration = Duration::from_secs(60);
/// `DEFAULT_POSITIVE_CACHE_TTL` and `DEFAULT_NEGATIVE_CACHE_TTL` of the resolver.
const RESOLVER_FOUND: Duration = Duration::from_secs(15 * 60);
const RESOLVER_MISSING: Duration = Duration::from_secs(60);

/// What a read gets for a workspace root.
#[derive(Debug, Clone, PartialEq)]
pub enum Available {
    /// The identity to send (`null` or the identity), and whether a lookup resolved it within
    /// the last minute, which puts the root in `resolvedRepositoryIdentityRoots`.
    Known { identity: Value, resolved: bool },
    /// Upstream could refine it, so it is not Rust's to send as it is.
    Unsure,
}

/// A finished lookup (`ProjectEnrichmentChange`).
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub workspace_root: String,
    pub identity: Available,
}

/// The caches, with the time passed in so tests can move it.
#[derive(Default)]
pub struct Caches {
    /// The enrichment cache: a finished lookup and when it stops being fresh.
    fresh: HashMap<String, (Identity, Instant)>,
    /// `lastRepositoryIdentities`: outlives `fresh`, so an expired root still reads as its last
    /// identity. Oldest first, for eviction.
    last: VecDeque<(String, Value)>,
    /// Roots asked for and not finished, queued or running.
    pending: HashSet<String>,
    /// Running lookups invalidated since they started, whose results are published but not kept
    /// (`lookupsInFlight`).
    stale: HashSet<String>,
    queue: VecDeque<String>,
    roots: HashMap<String, (Option<Root>, Instant)>,
    identities: HashMap<Root, (Identity, Instant)>,
}

impl Caches {
    fn fresh(&self, workspace_root: &str, now: Instant) -> Option<&Identity> {
        self.fresh
            .get(workspace_root)
            .filter(|(_, expires)| now < *expires)
            .map(|(identity, _)| identity)
    }

    /// `peek`: what a read sends now.
    pub fn peek(&self, workspace_root: &str, now: Instant) -> Available {
        match self.fresh(workspace_root, now) {
            Some(Identity::Unsure) => Available::Unsure,
            Some(identity) => Available::Known {
                identity: identity_value(identity),
                resolved: true,
            },
            None => Available::Known {
                identity: self
                    .last
                    .iter()
                    .find(|(root, _)| root == workspace_root)
                    .map_or(Value::Null, |(_, identity)| identity.clone()),
                resolved: false,
            },
        }
    }

    /// `request`: queues a lookup unless one is fresh or already asked for.
    fn request(&mut self, workspace_root: &str, now: Instant) {
        if self.fresh(workspace_root, now).is_none()
            && !self.pending.contains(workspace_root)
            && self.pending.len() < CAPACITY
        {
            self.pending.insert(workspace_root.to_owned());
            self.queue.push_back(workspace_root.to_owned());
        }
    }

    /// `peek`, then `request`, and whether that queued a lookup.
    pub fn get_available(&mut self, workspace_root: &str, now: Instant) -> (Available, bool) {
        let available = self.peek(workspace_root, now);
        let queued = self.queue.len();
        self.request(workspace_root, now);
        (available, self.queue.len() > queued)
    }

    /// The next lookup to run, which stays asked for until it is finished or interrupted.
    pub fn next_lookup(&mut self) -> Option<String> {
        self.queue.pop_front()
    }

    /// Lets go of a lookup that was interrupted, so the next read asks for it again.
    pub fn interrupted(&mut self, workspace_root: &str) {
        self.pending.remove(workspace_root);
        self.stale.remove(workspace_root);
    }

    /// `invalidate`: forgets the root's lookup and its last identity, and keeps a lookup running
    /// now from bringing them back. The resolver's own caches stay, as upstream's do.
    pub fn invalidate(&mut self, workspace_root: &str) {
        self.fresh.remove(workspace_root);
        self.last.retain(|(root, _)| root != workspace_root);
        if self.pending.contains(workspace_root)
            && !self.queue.iter().any(|root| root == workspace_root)
        {
            self.stale.insert(workspace_root.to_owned());
        }
    }

    /// The resolver's cached root for a folder, or `None` when it must be looked up.
    pub fn cached_root(&self, cwd: &str, now: Instant) -> Option<Option<Root>> {
        self.roots
            .get(cwd)
            .filter(|(_, expires)| now < *expires)
            .map(|(root, _)| root.clone())
    }

    pub fn cached_identity(&self, root: &Root, now: Instant) -> Option<Identity> {
        self.identities
            .get(root)
            .filter(|(_, expires)| now < *expires)
            .map(|(identity, _)| identity.clone())
    }

    pub fn keep_root(&mut self, cwd: &str, root: Option<Root>, now: Instant) {
        let ttl = if root.is_some() {
            RESOLVER_FOUND
        } else {
            RESOLVER_MISSING
        };
        bound(&mut self.roots, now);
        self.roots.insert(cwd.to_owned(), (root, now + ttl));
    }

    pub fn keep_identity(&mut self, root: Root, identity: Identity, now: Instant) {
        let ttl = if identity == Identity::None {
            RESOLVER_MISSING
        } else {
            RESOLVER_FOUND
        };
        bound(&mut self.identities, now);
        self.identities.insert(root, (identity, now + ttl));
    }

    /// A lookup finished: fresh for a minute, remembered as the last identity, and published.
    pub fn finish(&mut self, workspace_root: &str, identity: Identity, now: Instant) -> Change {
        self.pending.remove(workspace_root);
        let available = match &identity {
            Identity::Unsure => Available::Unsure,
            identity => Available::Known {
                identity: identity_value(identity),
                resolved: true,
            },
        };
        if self.stale.remove(workspace_root) {
            return Change {
                workspace_root: workspace_root.to_owned(),
                identity: available,
            };
        }
        self.last.retain(|(root, _)| root != workspace_root);
        if let Identity::Found(found) = &identity {
            if self.last.len() >= CAPACITY {
                self.last.pop_front();
            }
            self.last
                .push_back((workspace_root.to_owned(), Value::Object(found.clone())));
        }
        bound(&mut self.fresh, now);
        self.fresh
            .insert(workspace_root.to_owned(), (identity, now + FRESH));
        Change {
            workspace_root: workspace_root.to_owned(),
            identity: available,
        }
    }
}

/// Keeps a cache within `CAPACITY`, dropping expired entries first and then any.
fn bound<K: Clone + Eq + std::hash::Hash, V>(cache: &mut HashMap<K, (V, Instant)>, now: Instant) {
    if cache.len() < CAPACITY {
        return;
    }
    cache.retain(|_, (_, expires)| now < *expires);
    while cache.len() >= CAPACITY {
        let Some(key) = cache.keys().next().cloned() else {
            break;
        };
        cache.remove(&key);
    }
}

fn identity_value(identity: &Identity) -> Value {
    match identity {
        Identity::Found(found) => Value::Object(found.clone()),
        Identity::None | Identity::Unsure => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn found(key: &str) -> Identity {
        let Value::Object(map) = json!({ "canonicalKey": key }) else {
            unreachable!()
        };
        Identity::Found(map)
    }

    #[test]
    fn a_root_reads_as_null_until_its_first_lookup_finishes() {
        let mut caches = Caches::default();
        let now = Instant::now();
        let unresolved = Available::Known {
            identity: Value::Null,
            resolved: false,
        };
        assert_eq!(caches.get_available("/a", now).0, unresolved);
        // Asked once, however often it is read meanwhile.
        assert_eq!(caches.get_available("/a", now).0, unresolved);
        assert_eq!(caches.queue.len(), 1);
        let change = caches.finish("/a", found("github.com/o/a"), now);
        let resolved = Available::Known {
            identity: json!({ "canonicalKey": "github.com/o/a" }),
            resolved: true,
        };
        assert_eq!(change.identity, resolved);
        assert_eq!(caches.get_available("/a", now).0, resolved);
        assert_eq!(caches.queue.len(), 1, "a fresh root is not looked up again");
    }

    #[test]
    fn an_expired_root_reads_as_its_last_identity_while_it_is_looked_up_again() {
        let mut caches = Caches::default();
        let now = Instant::now();
        caches.get_available("/a", now);
        while caches.next_lookup().is_some() {}
        caches.finish("/a", found("k"), now);
        let later = now + FRESH;
        assert_eq!(
            caches.get_available("/a", later).0,
            Available::Known {
                identity: json!({ "canonicalKey": "k" }),
                resolved: false
            }
        );
        assert_eq!(caches.queue.len(), 1);
        // A lookup that finds no repository any more forgets the last identity.
        caches.finish("/a", Identity::None, later);
        assert_eq!(
            caches.get_available("/a", later + FRESH).0,
            Available::Known {
                identity: Value::Null,
                resolved: false
            }
        );
    }

    #[test]
    fn an_identity_upstream_could_refine_is_not_sent() {
        let mut caches = Caches::default();
        let now = Instant::now();
        caches.finish("/a", Identity::Unsure, now);
        assert_eq!(caches.get_available("/a", now).0, Available::Unsure);
        // Before its lookup it is `null`, as upstream sends it then.
        assert_eq!(
            caches.get_available("/b", now).0,
            Available::Known {
                identity: Value::Null,
                resolved: false
            }
        );
    }

    #[test]
    fn an_invalidated_root_reads_as_null_and_a_lookup_under_way_does_not_bring_it_back() {
        let mut caches = Caches::default();
        let now = Instant::now();
        caches.get_available("/a", now);
        while caches.next_lookup().is_some() {}
        caches.finish("/a", found("old"), now);
        let unresolved = Available::Known {
            identity: Value::Null,
            resolved: false,
        };
        caches.invalidate("/a");
        assert_eq!(caches.peek("/a", now), unresolved);
        // A lookup starts, and the root is invalidated again while it runs.
        caches.get_available("/a", now);
        while caches.next_lookup().is_some() {}
        caches.invalidate("/a");
        let change = caches.finish("/a", found("late"), now);
        assert_eq!(
            change.identity,
            Available::Known {
                identity: json!({ "canonicalKey": "late" }),
                resolved: true
            },
            "it is still published"
        );
        assert_eq!(caches.peek("/a", now), unresolved);
        // A lookup queued when the root was invalidated runs after it, so it is kept.
        caches.get_available("/a", now);
        caches.invalidate("/a");
        while caches.next_lookup().is_some() {}
        caches.finish("/a", found("new"), now);
        assert_eq!(
            caches.peek("/a", now),
            Available::Known {
                identity: json!({ "canonicalKey": "new" }),
                resolved: true
            }
        );
    }

    #[test]
    fn the_resolver_keeps_missing_repositories_for_a_minute_and_found_ones_for_fifteen() {
        let mut caches = Caches::default();
        let now = Instant::now();
        let root = Root {
            path: "/a".to_owned(),
            bare: false,
        };
        caches.keep_root("/a", Some(root.clone()), now);
        caches.keep_root("/b", None, now);
        caches.keep_identity(root.clone(), Identity::None, now);
        let minute = now + RESOLVER_MISSING;
        assert_eq!(caches.cached_root("/a", minute), Some(Some(root.clone())));
        assert_eq!(caches.cached_root("/b", minute), None);
        assert_eq!(caches.cached_identity(&root, minute), None);
        caches.keep_identity(root.clone(), found("k"), now);
        assert_eq!(caches.cached_identity(&root, minute), Some(found("k")));
        assert_eq!(caches.cached_identity(&root, now + RESOLVER_FOUND), None);
    }
}
