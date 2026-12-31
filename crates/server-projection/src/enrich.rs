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
//!
//! What the caches keep and answer is `tern-server-projection-model`'s `enrich`; this module runs
//! the lookups.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Instant;

use tern_server_projection_model::enrich::Caches;
use tokio::sync::broadcast;

use super::identity::{self, Identity, Root, Tools};

pub use tern_server_projection_model::enrich::{Available, Change};

/// `DEFAULT_CONCURRENCY`: lookups that run at once.
const WORKERS: usize = 4;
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

struct Shared {
    resolve: Box<dyn Resolve>,
    /// Set when the last handle is dropped, which ends the workers.
    stop: AtomicBool,
    caches: Mutex<Caches>,
    queued: Condvar,
    changes: broadcast::Sender<Change>,
    /// The time that says how fresh a lookup is.
    clock: Mutex<fn() -> Instant>,
}

impl Shared {
    fn poisoned(&self) {
        self.stop.store(true, Ordering::Release);
        self.queued.notify_all();
        tracing::error!("Repository enrichment stopped. Restart tern-server to rebuild its cache.");
    }

    fn now(&self) -> Instant {
        // Only a whole clock is ever put there, so one that panicked meanwhile left it good.
        let clock = *self.clock.lock().unwrap_or_else(PoisonError::into_inner);
        clock()
    }

    fn lock(&self) -> Option<MutexGuard<'_, Caches>> {
        self.caches.lock().map_err(|_| self.poisoned()).ok()
    }

    /// One lookup through the resolver's caches, as `resolveRepositoryIdentity` runs it.
    fn look_up(&self, workspace_root: &str) -> Option<Identity> {
        let cached = self.lock()?.cached_root(workspace_root, self.now());
        let root = match cached {
            Some(root) => root,
            None => {
                let root = self.resolve.root(workspace_root);
                self.lock()?
                    .keep_root(workspace_root, root.clone(), self.now());
                root
            }
        };
        let Some(root) = root else {
            return Some(Identity::None);
        };
        let cached = self.lock()?.cached_identity(&root, self.now());
        Some(match cached {
            Some(identity) => identity,
            None => {
                let identity = self.resolve.identity(&root);
                self.lock()?
                    .keep_identity(root, identity.clone(), self.now());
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
                    if let Some(root) = caches.next_lookup() {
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
                let change = self.lock()?.finish(root, identity, self.now());
                let _ = self.changes.send(change);
            }
            Err(_) => {
                let mut caches = self.lock()?;
                caches.interrupted(root);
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
            clock: Mutex::new(Instant::now),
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

    /// For tests: tells how fresh a lookup is by `clock`.
    pub fn set_clock(&self, clock: fn() -> Instant) {
        let shared = &self.0.0;
        *shared.clock.lock().unwrap_or_else(PoisonError::into_inner) = clock;
    }

    /// `getAvailable`: what a read sends for `workspace_root` now, after which a lookup runs
    /// unless one is fresh or already asked for.
    pub fn get_available(&self, workspace_root: &str) -> Available {
        let shared = &self.0.0;
        let Some(mut caches) = shared.lock() else {
            return Available::Unsure;
        };
        let (available, queued) = caches.get_available(workspace_root, shared.now());
        if queued {
            shared.queued.notify_one();
        }
        available
    }

    /// `peek`: what a read sends for `workspace_root` now, without asking for a lookup.
    pub fn peek(&self, workspace_root: &str) -> Available {
        let shared = &self.0.0;
        shared.lock().map_or(Available::Unsure, |caches| {
            caches.peek(workspace_root, shared.now())
        })
    }

    /// The identity of `workspace_root`, looked up now unless it is known. It runs Git, so call
    /// it off the async threads.
    pub fn look_up(&self, workspace_root: &str) -> Option<Identity> {
        self.0.0.look_up(workspace_root)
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
    use serde_json::{Value, json};

    use super::*;

    fn found(key: &str) -> Identity {
        let Value::Object(map) = json!({ "canonicalKey": key }) else {
            unreachable!()
        };
        Identity::Found(map)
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
            cache.get_available("/w", Instant::now());
            assert_eq!(cache.next_lookup().as_deref(), Some("/w"));
            cache.invalidate("/w");
        }
        let mut changes = service.changes();
        shared.resolve_one("/w").unwrap();
        assert!(matches!(
            changes.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(
            service.peek("/w"),
            Available::Known {
                identity: Value::Null,
                resolved: false
            }
        );
        // Asked for again, and kept, so neither its reservation nor its invalidation is left.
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
