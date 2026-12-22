//! Thread commands' invariants, each checked on many inputs drawn from a fixed seed, so a
//! failure names the input and runs again the same way. What stopping a thread's work decides is
//! in `stop`, what answering a runtime request decides in `respond`, which threads settle on
//! their own and when in `settlement`, what usage-limit recovery decides in `limit_recovery`,
//! what a delegated task's progress, result and delivery decide in `delegation`, what a thread
//! launch and its workspace preparation decide of what they read in `launch` and `workspace`,
//! what the thread tools agents call decide in `agents`, whether an agent may change a thread in
//! `metadata`, what its new threads, issue links and pull request links decide in
//! `batch_creation`, `issues` and `pull_requests`, and what dispatching a command decides around
//! it in `dispatch`. The invariants of the decisions these build on are
//! `tern-server-thread-plan-model`'s.

mod agents;
mod batch_creation;
mod delegation;
mod dispatch;
mod issues;
mod launch;
mod limit_recovery;
mod metadata;
mod pull_requests;
mod respond;
mod settlement;
mod stop;
mod workspace;
use serde_json::json;
use tern_server_projection_model::thread::Thread;

use crate::turns::intake::{INTERACTION_MODES, Limit, RUNTIME_MODES};

const CASES: usize = 1_000;

/// A stored thread an agent may write to.
const WRITABLE: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;

/// `WRITABLE` in modes of its own.
fn writable(draw: &mut Draw) -> Thread {
    let mut thread = Thread::decode(WRITABLE).expect("the stored thread decodes");
    thread.set("runtimeMode", json!(*draw.pick(RUNTIME_MODES)));
    thread.set("interactionMode", json!(*draw.pick(INTERACTION_MODES)));
    thread
}

fn limit(draw: &mut Draw) -> Limit {
    Limit {
        runtime_mode: (*draw.pick(RUNTIME_MODES)).to_owned(),
        interaction_mode: (*draw.pick(INTERACTION_MODES)).to_owned(),
    }
}

/// Whether a thread in these modes has no more access than `limit` allows.
fn within(limit: &Limit, runtime: Option<&str>, interaction: Option<&str>) -> bool {
    let rank = |mode: Option<&str>| RUNTIME_MODES.iter().position(|known| Some(*known) == mode);
    rank(runtime) <= rank(Some(&limit.runtime_mode))
        && (interaction == Some("plan") || limit.interaction_mode == "default")
}

/// xorshift64*: the same inputs on every run, without a dependency.
struct Draw(u64);

impl Draw {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}
