//! Turns' invariants, each checked on many inputs drawn from a fixed seed, so a failure names the
//! input and runs again the same way. What a message checks and records on its way to a run is in
//! `admit`, what a run started from a message writes in `begin`, how a run's turn starts in
//! `start`, what `thread.fork` decides and what a fork's first run hands over in `fork`, what a
//! side chat's first message hands over in `side_chat`, what a context handoff carries and which
//! a run delivers in `handoff`, where a fresh context starts and what a provider switch hands over
//! in `switch`, when a switch is one between accounts in `accounts`, what starting the next queued
//! run decides in `queue`, what a steer, an answer and an interrupt reach in `control`, and what a
//! title generation reads and its completion writes in `titles`. The invariants of a run under way
//! and after it are `tern-server-thread-runs-model`'s, and the thread commands' are in
//! `tern-server-thread-commands-model` and `tern-server-thread-plan-model`.

mod accounts;
mod admit;
mod begin;
mod control;
mod fork;
mod handoff;
mod queue;
mod side_chat;
mod start;
mod switch;
mod titles;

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
