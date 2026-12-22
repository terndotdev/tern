//! Invariants of a run under way and after it, each checked on many inputs drawn from a fixed
//! seed, so a failure names the input and runs again the same way. How provider-native subagents
//! end and what a single subagent's Stop requires is in `subagents`, what an adapter event
//! becomes in `ingest`, what a run decides while its events are ingested and when it settles in
//! `run`, what letting go of a provider session decides in `sessions`, what recovery decides
//! after a restart or shutdown, with the cut work it notes, in `recovery`, whether and how a run
//! a restart cut short is continued, and which threads are a local delegation, in
//! `continuation`, the events its reconcile builds in `reconcile`, and what rewinding a thread
//! to a checkpoint decides in `rollback`. What a session reports outside any run, and the project
//! settings a run follows, are in `session_events`. A streaming message's are here.

use serde_json::{Value, json};

use crate::turns::stream::{Filter, Mode};

mod continuation;
mod ingest;
mod reconcile;
mod recovery;
mod rollback;
mod run;
mod session_events;
mod sessions;
mod subagents;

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
