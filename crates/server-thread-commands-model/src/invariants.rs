//! Thread commands' invariants, each checked on many inputs drawn from a fixed seed, so a
//! failure names the input and runs again the same way. What stopping a thread's work decides is
//! in `stop`, what answering a runtime request decides in `respond`, which threads settle on
//! their own and when in `settlement`, what usage-limit recovery decides in `limit_recovery`,
//! what a delegated task's progress, result and delivery decide in `delegation`, what a thread
//! launch and its workspace preparation decide of what they read in `launch` and `workspace`,
//! and what the thread tools agents call decide in `agents`. The invariants of the decisions
//! these build on are `tern-server-thread-plan-model`'s.

mod agents;
mod delegation;
mod launch;
mod limit_recovery;
mod respond;
mod settlement;
mod stop;
mod workspace;

const CASES: usize = 1_000;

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
