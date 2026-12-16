//! Project enrichment: each project's repository identity, as upstream's
//! `ProjectEnrichmentService` (`project/ProjectEnrichmentService.ts`) and the
//! `RepositoryIdentityResolver` caches under it keep them.
//!
//! Upstream keeps these in memory, and own mode keeps them with the same rules (`docs/server-orchestration.md`, "Project enrichment"):
//!
//! - A read answers from the cache at once and never waits for Git. A root not resolved yet
//!   reads as its last identity, or `null` before the first lookup finishes, and the read asks
//!   for a lookup in the background (`getAvailable`: `peek`, then `request`).
//! - A lookup's result is fresh for a minute, after which a read again gets the last identity
//!   and asks for another lookup. Under it, the resolver keeps a folder's repository root and a
//!   root's identity for 15 minutes, or a minute when there is none.
//! - Each finished lookup is published, so the shell stream can send the refresh upstream sends.
//!
//! An identity that upstream's source control providers could still refine (`identity::Unsure`)
//! is refined through the provider bridge, or sent as it was before the refine ([`Settled`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::broadcast;

use super::identity::{self, Identity, Root, Tools};

/// `DEFAULT_CACHE_CAPACITY` and `DEFAULT_MAX_PENDING`.
const CAPACITY: usize = 512;
/// `DEFAULT_CONCURRENCY`: lookups that run at once.
const WORKERS: usize = 4;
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

/// How a root's identity is looked up. Own mode runs Git ([`Settled`]); tests stand in.
pub trait Resolve: Send + Sync + 'static {
    fn root(&self, cwd: &str) -> Option<Root>;
    fn identity(&self, root: &Root) -> Identity;
}

/// Own mode's lookups: Git as upstream runs it, settling an identity upstream's providers
/// could refine (`identity::settled`), so a read never gets [`Available::Unsure`]. The
/// refine, when given, runs upstream's providers' refine on an identity Rust cannot refine.
pub struct Settled(pub Tools, pub Option<identity::Refine>);

impl Resolve for Settled {
    fn root(&self, cwd: &str) -> Option<Root> {
        identity::root(&self.0, cwd)
    }

    fn identity(&self, root: &Root) -> Identity {
        identity::settled(&self.0, root, self.1.as_deref())
    }
}

/// The caches, with the time passed in so tests can move it.
#[derive(Default)]
struct Caches {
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
    fn peek(&self, workspace_root: &str, now: Instant) -> Available {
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

    /// `peek`, then `request`.
    fn get_available(&mut self, workspace_root: &str, now: Instant) -> Available {
        let available = self.peek(workspace_root, now);
        self.request(workspace_root, now);
        available
    }

    /// `invalidate`: forgets the root's lookup and its last identity, and keeps a lookup running
    /// now from bringing them back. The resolver's own caches stay, as upstream's do.
    fn invalidate(&mut self, workspace_root: &str) {
        self.fresh.remove(workspace_root);
        self.last.retain(|(root, _)| root != workspace_root);
        if self.pending.contains(workspace_root)
            && !self.queue.iter().any(|root| root == workspace_root)
        {
            self.stale.insert(workspace_root.to_owned());
        }
    }

    /// The resolver's cached root for a folder, or `None` when it must be looked up.
    fn cached_root(&self, cwd: &str, now: Instant) -> Option<Option<Root>> {
        self.roots
            .get(cwd)
            .filter(|(_, expires)| now < *expires)
            .map(|(root, _)| root.clone())
    }

    fn cached_identity(&self, root: &Root, now: Instant) -> Option<Identity> {
        self.identities
            .get(root)
            .filter(|(_, expires)| now < *expires)
            .map(|(identity, _)| identity.clone())
    }

    fn keep_root(&mut self, cwd: &str, root: Option<Root>, now: Instant) {
        let ttl = if root.is_some() {
            RESOLVER_FOUND
        } else {
            RESOLVER_MISSING
        };
        bound(&mut self.roots, now);
        self.roots.insert(cwd.to_owned(), (root, now + ttl));
    }

    fn keep_identity(&mut self, root: Root, identity: Identity, now: Instant) {
        let ttl = if identity == Identity::None {
            RESOLVER_MISSING
        } else {
            RESOLVER_FOUND
        };
        bound(&mut self.identities, now);
        self.identities.insert(root, (identity, now + ttl));
    }

    /// A lookup finished: fresh for a minute, remembered as the last identity, and published.
    fn finish(&mut self, workspace_root: &str, identity: Identity, now: Instant) -> Change {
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

struct Shared {
    resolve: Box<dyn Resolve>,
    /// Set when the last handle is dropped, which ends the workers.
    stop: AtomicBool,
    caches: Mutex<Caches>,
    queued: Condvar,
    changes: broadcast::Sender<Change>,
}

impl Shared {
    fn poisoned(&self) {
        self.stop.store(true, Ordering::Release);
        self.queued.notify_all();
        tracing::error!("Repository enrichment stopped. Restart tern-server to rebuild its cache.");
    }

    fn lock(&self) -> Option<MutexGuard<'_, Caches>> {
        self.caches.lock().map_err(|_| self.poisoned()).ok()
    }

    /// One lookup through the resolver's caches, as `resolveRepositoryIdentity` runs it.
    fn look_up(&self, workspace_root: &str) -> Option<Identity> {
        let cached = self.lock()?.cached_root(workspace_root, Instant::now());
        let root = match cached {
            Some(root) => root,
            None => {
                let root = self.resolve.root(workspace_root);
                self.lock()?
                    .keep_root(workspace_root, root.clone(), Instant::now());
                root
            }
        };
        let Some(root) = root else {
            return Some(Identity::None);
        };
        let cached = self.lock()?.cached_identity(&root, Instant::now());
        Some(match cached {
            Some(identity) => identity,
            None => {
                let identity = self.resolve.identity(&root);
                self.lock()?
                    .keep_identity(root, identity.clone(), Instant::now());
                identity
            }
        })
    }

    fn work(&self) -> Option<()> {
        loop {
            let workspace_root = {
                let mut caches = self.lock()?;
                loop {
                    if self.stop.load(Ordering::Acquire) {
                        return Some(());
                    }
                    if let Some(root) = caches.queue.pop_front() {
                        break root;
                    }
                    caches = self.queued.wait(caches).map_err(|_| self.poisoned()).ok()?;
                }
            };
            self.resolve_one(&workspace_root)?;
        }
    }

    // A resolver runs outside the lock. If interrupted, release its reservation so the
    // next read can retry without publishing or remembering a false negative.
    fn resolve_one(&self, root: &str) -> Option<()> {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.look_up(root))) {
            Ok(identity) => {
                let identity = identity?;
                let change = self.lock()?.finish(root, identity, Instant::now());
                let _ = self.changes.send(change);
            }
            Err(_) => {
                let mut caches = self.lock()?;
                caches.pending.remove(root);
                caches.stale.remove(root);
                tracing::warn!("Repository lookup interrupted. The next read will retry.");
            }
        }
        Some(())
    }
}

/// The enrichment service. Clones share one cache and one set of workers, which stop when the
/// last clone is dropped.
#[derive(Clone)]
pub struct Enrichment(Arc<Handle>);

struct Handle(Arc<Shared>);

impl Drop for Handle {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Release);
        let _caches = self.0.lock();
        self.0.queued.notify_all();
    }
}

impl Enrichment {
    pub fn new(resolve: impl Resolve) -> std::io::Result<Self> {
        let (changes, _) = broadcast::channel(256);
        let shared = Arc::new(Shared {
            resolve: Box::new(resolve),
            stop: AtomicBool::new(false),
            caches: Mutex::default(),
            queued: Condvar::new(),
            changes,
        });
        // Dropping this handle on a partial startup wakes and stops workers already started.
        let handle = Self(Arc::new(Handle(shared.clone())));
        for index in 0..WORKERS {
            let shared = shared.clone();
            thread::Builder::new()
                .name(format!("tern-enrich-{index}"))
                .spawn(move || shared.work())?;
        }
        Ok(handle)
    }

    /// `getAvailable`: what a read sends for `workspace_root` now, after which a lookup runs
    /// unless one is fresh or already asked for.
    pub fn get_available(&self, workspace_root: &str) -> Available {
        let shared = &self.0.0;
        let Some(mut caches) = shared.lock() else {
            return Available::Unsure;
        };
        let queued = caches.queue.len();
        let available = caches.get_available(workspace_root, Instant::now());
        if caches.queue.len() > queued {
            shared.queued.notify_one();
        }
        available
    }

    /// `peek`: what a read sends for `workspace_root` now, without asking for a lookup.
    pub fn peek(&self, workspace_root: &str) -> Available {
        self.0.0.lock().map_or(Available::Unsure, |caches| {
            caches.peek(workspace_root, Instant::now())
        })
    }

    /// `invalidate`: the roots read as `null` until a lookup asked for after this finishes.
    pub fn invalidate<'a>(&self, workspace_roots: impl IntoIterator<Item = &'a str>) {
        let Some(mut caches) = self.0.0.lock() else {
            return;
        };
        for root in workspace_roots {
            caches.invalidate(root);
        }
    }

    /// Finished lookups from now on (`subscribeChanges`).
    pub fn changes(&self) -> broadcast::Receiver<Change> {
        self.0.0.changes.subscribe()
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
        assert_eq!(caches.get_available("/a", now), unresolved);
        // Asked once, however often it is read meanwhile.
        assert_eq!(caches.get_available("/a", now), unresolved);
        assert_eq!(caches.queue.len(), 1);
        let change = caches.finish("/a", found("github.com/o/a"), now);
        let resolved = Available::Known {
            identity: json!({ "canonicalKey": "github.com/o/a" }),
            resolved: true,
        };
        assert_eq!(change.identity, resolved);
        assert_eq!(caches.get_available("/a", now), resolved);
        assert_eq!(caches.queue.len(), 1, "a fresh root is not looked up again");
    }

    #[test]
    fn an_expired_root_reads_as_its_last_identity_while_it_is_looked_up_again() {
        let mut caches = Caches::default();
        let now = Instant::now();
        caches.get_available("/a", now);
        caches.queue.clear();
        caches.finish("/a", found("k"), now);
        let later = now + FRESH;
        assert_eq!(
            caches.get_available("/a", later),
            Available::Known {
                identity: json!({ "canonicalKey": "k" }),
                resolved: false
            }
        );
        assert_eq!(caches.queue.len(), 1);
        // A lookup that finds no repository any more forgets the last identity.
        caches.finish("/a", Identity::None, later);
        assert_eq!(
            caches.get_available("/a", later + FRESH),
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
        assert_eq!(caches.get_available("/a", now), Available::Unsure);
        // Before its lookup it is `null`, as upstream sends it then.
        assert_eq!(
            caches.get_available("/b", now),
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
        caches.queue.clear();
        caches.finish("/a", found("old"), now);
        let unresolved = Available::Known {
            identity: Value::Null,
            resolved: false,
        };
        caches.invalidate("/a");
        assert_eq!(caches.peek("/a", now), unresolved);
        // A lookup starts, and the root is invalidated again while it runs.
        caches.get_available("/a", now);
        caches.queue.clear();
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
        caches.queue.clear();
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

    struct Fake;

    impl Resolve for Fake {
        fn root(&self, cwd: &str) -> Option<Root> {
            Some(Root {
                path: cwd.to_owned(),
                bare: false,
            })
        }

        fn identity(&self, root: &Root) -> Identity {
            found(&root.path)
        }
    }

    #[test]
    fn poisoned_cache_is_never_read_or_updated_even_during_shutdown() {
        let service = Enrichment::new(Fake).unwrap();
        let shared = &service.0.0;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut cache = shared.caches.lock().unwrap();
            cache.finish("/w", found("partial"), Instant::now());
            panic!("interrupted cache update");
        }));
        assert_eq!(service.peek("/w"), Available::Unsure);
        assert_eq!(service.get_available("/w"), Available::Unsure);
        service.invalidate(["/w"]);
        assert!(shared.stop.load(Ordering::Acquire));
        drop(service);
    }

    #[test]
    fn interrupted_lookup_releases_its_reservation_for_retry() {
        struct Interrupted(AtomicBool);
        impl Resolve for Interrupted {
            fn root(&self, cwd: &str) -> Option<Root> {
                assert!(
                    self.0.swap(true, Ordering::SeqCst),
                    "interrupt first lookup"
                );
                Fake.root(cwd)
            }
            fn identity(&self, root: &Root) -> Identity {
                Fake.identity(root)
            }
        }
        let service = Enrichment::new(Interrupted(AtomicBool::new(false))).unwrap();
        let shared = &service.0.0;
        {
            let mut cache = shared.lock().unwrap();
            cache.pending.insert("/w".into());
            cache.invalidate("/w");
        }
        let mut changes = service.changes();
        shared.resolve_one("/w").unwrap();
        assert!(matches!(
            changes.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        let cache = shared.lock().unwrap();
        assert!(cache.pending.is_empty() && cache.stale.is_empty() && cache.fresh.is_empty());
        drop(cache);
        service.get_available("/w");
        assert_eq!(changes.blocking_recv().unwrap().workspace_root, "/w");
        assert!(matches!(
            service.peek("/w"),
            Available::Known { resolved: true, .. }
        ));
    }

    #[test]
    fn lookups_run_in_the_background_and_are_published() {
        let enrichment = Enrichment::new(Fake).unwrap();
        let mut changes = enrichment.changes();
        assert!(matches!(
            enrichment.get_available("/w"),
            Available::Known {
                resolved: false,
                ..
            }
        ));
        let change = changes.blocking_recv().unwrap();
        assert_eq!(change.workspace_root, "/w");
        assert_eq!(
            enrichment.get_available("/w"),
            Available::Known {
                identity: json!({ "canonicalKey": "/w" }),
                resolved: true
            }
        );
    }
}
