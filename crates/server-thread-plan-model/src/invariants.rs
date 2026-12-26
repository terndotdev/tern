//! The invariants of the thread command decisions the others build on, each checked on many
//! inputs drawn from a fixed seed, so a failure names the input and runs again the same way. What
//! a thread command decides is in `decide`, what the queue commands decide in `control`, the
//! queue branch of a dispatch in `queue`, what `thread.create` and a dispatch's steering decide
//! in `intake`, what a steer into a running turn writes and what promoting a queued message to
//! steer checks in `steer`, what the pull request watch and link commands decide and which queued wakes they
//! leave current in `watches`, what the pull request sync and watches decide of the links they
//! read in `pull_request_sync` and `pull_request_watch`, what the sync remembers of its reads in
//! `pull_request_reads`, what a watch pass does with each watch in `pull_request_passes`, when
//! the watches ask the host again in `pull_request_cadence`, what a
//! model selection change does to the thread's sessions in `selection`, and which driver runs a
//! provider instance in `routing`.

use serde_json::Value;

use crate::threads::opens::record_open;

mod continuations;
mod control;
mod decide;
mod intake;
mod pull_request_cadence;
mod pull_request_passes;
mod pull_request_reads;
mod pull_request_sync;
mod pull_request_watch;
mod queue;
mod routing;
mod selection;
mod steer;
mod watches;
mod work;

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

#[test]
fn invariant_opens_keep_three_distinct_recent_picks_and_a_score_of_at_least_one() {
    const QUERIES: &[Option<&str>] = &[
        None,
        Some(""),
        Some("  "),
        Some("Shell"),
        Some("shell"),
        Some("\"Café  Shell\""),
        Some("ΟΔΟΣ"),
        Some("a very long query that is cut at thirty-two units 😀"),
        Some("other"),
    ];
    const DAY: i64 = 24 * 60 * 60 * 1000;
    let mut draw = Draw::new(0x5EED_0103);
    for _ in 0..CASES {
        let mut stats = Value::Null;
        let mut at = draw.below(1_000_000) as i64;
        let mut opened_at = None;
        for _ in 0..draw.below(12) {
            at += *draw.pick(&[0, 60_000, 11 * 60_000, DAY, 30 * DAY]);
            let previous = stats.clone();
            stats = record_open(&previous, at, *draw.pick(QUERIES));
            let picks = stats["picks"].as_array().cloned().unwrap_or_default();
            assert!(picks.len() <= 3, "{stats}");
            let mut seen = std::collections::HashSet::new();
            for pick in &picks {
                let query = pick["query"].as_str().unwrap_or_default();
                assert!(!query.is_empty() && seen.insert(query), "{stats}");
                assert!(query.encode_utf16().count() <= 32, "{stats}");
                assert_eq!(query, query.trim(), "{stats}");
                let picked = pick["at"].as_i64().unwrap_or(i64::MIN);
                assert!(at - picked <= 21 * DAY, "{stats}");
            }
            assert!(
                picks
                    .windows(2)
                    .all(|pair| pair[0]["at"].as_i64() >= pair[1]["at"].as_i64()),
                "{stats}"
            );
            assert!(
                stats["score"].as_f64().is_some_and(|score| score >= 1.0),
                "{stats}"
            );
            let now_opened = stats["openedAt"].as_i64();
            assert!(now_opened >= opened_at && now_opened <= Some(at), "{stats}");
            opened_at = now_opened;
        }
    }
}
