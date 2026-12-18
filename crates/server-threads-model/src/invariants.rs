//! Threads' and turns' invariants, each checked on many inputs drawn from a fixed seed, so a
//! failure names the input and runs again the same way. What a thread command decides is in
//! `decide`, what the queue commands decide in `control`, the queue branch of a dispatch in
//! `queue`, what a message checks and records on its way to a run in `admit`, what a run started
//! from a message writes in `begin`, how a run's turn starts in `start`, what stopping a thread's
//! work decides in `stop`, what answering a runtime request decides in `respond`, what
//! `thread.fork` decides and what a fork's first run hands over in `fork`, what a side chat's
//! first message hands over in `side_chat`, what a context
//! handoff carries and which a run delivers in `handoff`, what recovery decides after a
//! restart or shutdown, with the cut work it notes, in `recovery`, the events its reconcile
//! builds in `reconcile`, what rewinding a thread to a checkpoint decides in `rollback`,
//! which threads settle on their own and when in `settlement`, what usage-limit recovery
//! decides in `limit_recovery`, where a fresh context starts and what a provider switch hands
//! over in `switch`, what the pull request watch and link commands decide and which queued
//! wakes they leave current in `watches`, what the pull request sync and watches decide of the
//! links they read in `pull_request_sync` and `pull_request_watch`, what a title generation
//! reads and its completion writes in `titles`, how provider-native subagents end and what a
//! single subagent's Stop requires in `subagents`, and what a delegated task's progress, result
//! and delivery decide in `delegation`.

use serde_json::{Value, json};

use crate::threads::opens::record_open;
use crate::turns::stream::{Filter, Mode};

mod admit;
mod begin;
mod control;
mod decide;
mod delegation;
mod fork;
mod handoff;
mod intake;
mod limit_recovery;
mod pull_request_sync;
mod pull_request_watch;
mod queue;
mod reconcile;
mod recovery;
mod respond;
mod rollback;
mod settlement;
mod side_chat;
mod start;
mod stop;
mod subagents;
mod switch;
mod titles;
mod watches;

const CASES: usize = 1_000;
/// The least time between two deliveries of one message (`stream`'s `THROTTLE_MS`).
const THROTTLE_MS: i64 = 400;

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

fn snapshot(id: &str, text: &str, streaming: bool) -> Value {
    json!({
        "type": "message.updated",
        "message": { "id": id, "role": "assistant", "text": text, "streaming": streaming },
    })
}

fn text_of(event: &Value) -> &str {
    event["message"]["text"].as_str().unwrap_or_default()
}

/// A message streamed in pieces of Markdown at growing times, as a provider sends it.
fn stream(draw: &mut Draw) -> Vec<(i64, String)> {
    const PIECES: &[&str] = &[
        "word",
        " ",
        "\n",
        "\n\n",
        "## ",
        "```",
        "```rust\n",
        "- ",
        "1. ",
        "> ",
        "| a | b |\n",
        "    ",
        "한글",
        "😀",
    ];
    let mut text = String::new();
    let mut now = 0;
    (0..draw.below(30))
        .map(|_| {
            for _ in 0..1 + draw.below(4) {
                text.push_str(draw.pick(PIECES));
            }
            now += draw.below(900) as i64;
            (now, text.clone())
        })
        .collect()
}

#[test]
fn invariant_a_streaming_message_never_shows_more_than_it_has_or_less_than_it_showed() {
    let mut draw = Draw::new(0x5EED_0101);
    for _ in 0..CASES {
        let steps = stream(&mut draw);
        let mut filter = Filter::new(Mode::Paragraph);
        let mut shown = String::new();
        let mut shown_at: Option<i64> = None;
        for (now, text) in &steps {
            for flushed in filter.take_idle_flushes(*now) {
                let flushed = text_of(&flushed);
                assert!(flushed.starts_with(&shown), "{steps:?}");
                shown = flushed.to_owned();
                shown_at = Some(*now);
            }
            if let Some(stored) = filter.filter(&snapshot("m", text, true), *now) {
                let stored = text_of(&stored);
                assert!(text.starts_with(stored), "{steps:?}");
                assert!(stored.starts_with(&shown), "{steps:?}");
                assert!(
                    shown_at.is_none_or(|at| now - at >= THROTTLE_MS),
                    "{steps:?}"
                );
                shown = stored.to_owned();
                shown_at = Some(*now);
            }
        }
        // The finished message is stored whole, whatever was held back.
        let last = steps.last().map_or(String::new(), |(_, text)| text.clone());
        let done = snapshot("m", &last, false);
        assert_eq!(filter.filter(&done, i64::MAX / 2), Some(done), "{steps:?}");
        assert_eq!(filter.next_idle_flush_at(), None, "{steps:?}");
    }
}

#[test]
fn invariant_turn_mode_stores_no_streaming_snapshot() {
    let mut draw = Draw::new(0x5EED_0102);
    for _ in 0..CASES {
        let steps = stream(&mut draw);
        let mut filter = Filter::new(Mode::Turn);
        for (now, text) in &steps {
            assert_eq!(filter.filter(&snapshot("m", text, true), *now), None);
        }
        assert!(filter.take_idle_flushes(i64::MAX / 2).is_empty());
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
