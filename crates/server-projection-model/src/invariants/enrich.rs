//! What project enrichment keeps: a root's answer follows from the lookups that finished since
//! it was last invalidated, each root is looked up once at a time in the order it was asked for,
//! and no cache grows past its capacity.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::enrich::{Available, Caches};
use crate::identity::{Identity, Root};

const ROOTS: &[&str] = &["/a", "/b", "/c"];
const MINUTE: Duration = Duration::from_secs(60);
const CAPACITY: usize = 512;

fn found(key: &str) -> Identity {
    Identity::Found(Map::from_iter([("canonicalKey".to_owned(), json!(key))]))
}

fn value(identity: &Identity) -> Value {
    match identity {
        Identity::Found(found) => Value::Object(found.clone()),
        Identity::None | Identity::Unsure => Value::Null,
    }
}

/// A lookup under way: asked for, then running, and whether it was invalidated as it ran.
#[derive(Clone, Copy, PartialEq)]
enum Lookup {
    Queued,
    Running { invalidated: bool },
}

/// What happened to one root.
#[derive(Default, Clone)]
struct Known {
    /// The last lookup kept since the root was invalidated.
    kept: Option<(Identity, Instant)>,
    lookup: Option<Lookup>,
}

impl Known {
    fn answer(&self, now: Instant) -> Available {
        match &self.kept {
            Some((Identity::Unsure, at)) if now < *at + MINUTE => Available::Unsure,
            Some((identity, at)) => Available::Known {
                identity: value(identity),
                resolved: now < *at + MINUTE,
            },
            None => Available::Known {
                identity: Value::Null,
                resolved: false,
            },
        }
    }

    fn fresh(&self, now: Instant) -> bool {
        self.kept.as_ref().is_some_and(|(_, at)| now < *at + MINUTE)
    }
}

#[test]
fn invariant_a_roots_answer_follows_from_its_lookups_since_it_was_invalidated() {
    let mut draw = Draw::new(0xe6_01);
    for _ in 0..CASES / 4 {
        let mut caches = Caches::default();
        let mut known = vec![Known::default(); ROOTS.len()];
        let mut queue: VecDeque<usize> = VecDeque::new();
        let mut now = Instant::now();
        for step in 0..60 {
            let at = draw.below(ROOTS.len());
            let root = ROOTS[at];
            match draw.below(6) {
                0 | 1 => {
                    let asks = !known[at].fresh(now) && known[at].lookup.is_none();
                    let answer = caches.get_available(root, now);
                    assert_eq!(answer, (known[at].answer(now), asks), "{root} {step}");
                    if asks {
                        known[at].lookup = Some(Lookup::Queued);
                        queue.push_back(at);
                    }
                }
                2 => {
                    let next = queue.pop_front();
                    assert_eq!(
                        caches.next_lookup().as_deref(),
                        next.map(|at| ROOTS[at]),
                        "{step}"
                    );
                    if let Some(at) = next {
                        known[at].lookup = Some(Lookup::Running { invalidated: false });
                    }
                }
                3 => {
                    let Some(Lookup::Running { invalidated }) = known[at].lookup else {
                        continue;
                    };
                    known[at].lookup = None;
                    if draw.below(4) == 0 {
                        caches.interrupted(root);
                        continue;
                    }
                    let identity = match draw.below(4) {
                        0 => Identity::None,
                        1 => Identity::Unsure,
                        _ => found(&format!("k{step}")),
                    };
                    // It is published as it was found, kept or not.
                    let published = Known {
                        kept: Some((identity.clone(), now)),
                        lookup: None,
                    };
                    let change = caches.finish(root, identity, now);
                    assert_eq!(change.workspace_root, root);
                    assert_eq!(change.identity, published.answer(now), "{root} {step}");
                    if !invalidated {
                        known[at].kept = published.kept;
                    }
                }
                4 => {
                    caches.invalidate(root);
                    known[at].kept = None;
                    if let Some(Lookup::Running { invalidated }) = &mut known[at].lookup {
                        *invalidated = true;
                    }
                }
                _ => now += MINUTE / [1, 2, 60][draw.below(3)],
            }
            for (root, known) in ROOTS.iter().zip(&known) {
                assert_eq!(caches.peek(root, now), known.answer(now), "{root} {step}");
            }
        }
    }
}

#[test]
fn invariant_the_caches_stay_within_their_capacity_and_let_the_oldest_go() {
    let mut draw = Draw::new(0xe6_02);
    for _ in 0..8 {
        let mut caches = Caches::default();
        let now = Instant::now();
        let over = 1 + draw.below(40);
        let roots: Vec<String> = (0..CAPACITY + over).map(|n| format!("/{n}")).collect();
        let queued = roots
            .iter()
            .filter(|root| caches.get_available(root, now).1)
            .count();
        assert_eq!(queued, CAPACITY, "no more lookups wait than the capacity");
        assert_eq!(std::iter::from_fn(|| caches.next_lookup()).count(), queued);
        for root in &roots {
            caches.finish(root, found(root), now);
        }
        let resolved = roots
            .iter()
            .filter(|root| {
                matches!(
                    caches.peek(root, now),
                    Available::Known { resolved: true, .. }
                )
            })
            .count();
        assert_eq!(resolved, CAPACITY);
        for (index, root) in roots.iter().enumerate() {
            let last = if index < over {
                Value::Null
            } else {
                json!({ "canonicalKey": root })
            };
            assert_eq!(
                caches.peek(root, now + MINUTE),
                Available::Known {
                    identity: last,
                    resolved: false
                },
                "{root} {over}"
            );
        }
    }
}

#[test]
fn invariant_the_resolver_forgets_what_expired_before_what_still_holds() {
    let mut draw = Draw::new(0xe6_03);
    for _ in 0..8 {
        let mut caches = Caches::default();
        let now = Instant::now();
        // A folder without a repository is known for a minute, one with it for fifteen.
        let missing = 1 + draw.below(CAPACITY - 1);
        let root = |n: usize| Root {
            path: format!("/{n}"),
            bare: n.is_multiple_of(2),
        };
        for n in 0..CAPACITY {
            let (at, identity) = if n < missing {
                (None, Identity::None)
            } else {
                (Some(root(n)), found("k"))
            };
            caches.keep_root(&format!("/{n}"), at, now);
            caches.keep_identity(root(n), identity, now);
        }
        assert_eq!(caches.cached_root("/0", now), Some(None));
        assert_eq!(caches.cached_identity(&root(0), now), Some(Identity::None));
        let later = now + MINUTE;
        caches.keep_root("/new", None, later);
        caches.keep_identity(root(CAPACITY), Identity::Unsure, later);
        for n in 0..CAPACITY {
            let holds = n >= missing;
            assert_eq!(
                caches.cached_root(&format!("/{n}"), later),
                holds.then(|| Some(root(n))),
                "{n} {missing}"
            );
            assert_eq!(
                caches.cached_identity(&root(n), later),
                holds.then(|| found("k")),
                "{n} {missing}"
            );
            assert_eq!(
                caches.cached_root(&format!("/{n}"), now + 15 * MINUTE),
                None
            );
        }
        assert_eq!(caches.cached_root("/new", later), Some(None));
        // One a provider could refine is no missing repository, so it is known for fifteen.
        assert_eq!(
            caches.cached_identity(&root(CAPACITY), later + 14 * MINUTE),
            Some(Identity::Unsure)
        );
    }
}
