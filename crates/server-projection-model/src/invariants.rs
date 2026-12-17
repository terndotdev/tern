//! The read model's invariants, each checked on many inputs drawn from a fixed seed, so a
//! failure names the input and runs again the same way.

use std::collections::HashSet;

use crate::search::snippet::{SNIPPET_LENGTH, snippet};
use crate::search::text::{index_of, is_space, trim};
use crate::shell::events::{Aggregate, Event};
use crate::shell::items::{coalesce, publish};

const CASES: usize = 2_000;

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

/// UTF-16 text from a small alphabet with spaces, a surrogate pair, marks and markup, where
/// the search rules branch.
fn units(draw: &mut Draw, most: usize) -> Vec<u16> {
    const PIECES: &[&str] = &[
        "a", "b", "é", " ", "\n", "\t", "\u{a0}", "**", "`", "😀", "\u{301}", "한", "\u{200d}",
    ];
    let mut text = String::new();
    for _ in 0..draw.below(most + 1) {
        text.push_str(draw.pick(PIECES));
    }
    text.encode_utf16().collect()
}

fn event(draw: &mut Draw, sequence: i64) -> Event {
    const TYPES: &[&str] = &[
        "thread.created",
        "thread.deleted",
        "node.updated",
        "turn-item.updated",
        "provider-turn.updated",
        "message.updated",
        "project.created",
    ];
    let id = format!("{}", draw.below(4));
    Event {
        sequence,
        aggregate: if draw.below(4) == 0 {
            Aggregate::Project(id)
        } else {
            Aggregate::Thread(id)
        },
        event_type: (*draw.pick(TYPES)).to_owned(),
        relationship: draw
            .pick(&[None, Some("subagent"), Some("fork")])
            .map(str::to_owned),
        item_type: draw
            .pick(&[
                None,
                Some("user_message"),
                Some("secret_request"),
                Some("tool_call"),
            ])
            .map(str::to_owned),
    }
}

#[test]
fn invariant_coalesce_keeps_the_latest_event_of_each_aggregate_oldest_first() {
    let mut draw = Draw::new(0x5EED_0001);
    for _ in 0..CASES {
        let mut sequence = 0;
        let events: Vec<Event> = (0..draw.below(12))
            .map(|_| {
                sequence += 1 + draw.below(3) as i64;
                event(&mut draw, sequence)
            })
            .collect();
        let kept = coalesce(&events);
        let aggregates: HashSet<&Aggregate> = events.iter().map(|event| &event.aggregate).collect();
        assert_eq!(kept.len(), aggregates.len(), "{events:?}");
        for event in &kept {
            let latest = events
                .iter()
                .rfind(|other| other.aggregate == event.aggregate);
            assert_eq!(Some(*event), latest, "{events:?}");
        }
        assert!(
            kept.windows(2)
                .all(|pair| pair[0].sequence < pair[1].sequence),
            "{events:?}"
        );
    }
}

#[test]
fn invariant_the_shell_hides_only_a_known_subagents_transcript() {
    let mut draw = Draw::new(0x5EED_0002);
    for _ in 0..CASES {
        let mut subagents = HashSet::new();
        for sequence in 0..draw.below(16) as i64 {
            let event = event(&mut draw, sequence);
            let known_before = match &event.aggregate {
                Aggregate::Thread(id) => subagents.contains(id),
                Aggregate::Project(_) => false,
            };
            let sent = publish(&event, &mut subagents);
            let transcript = matches!(
                event.event_type.as_str(),
                "node.updated" | "provider-turn.updated" | "message.updated"
            ) || (event.event_type == "turn-item.updated"
                && !matches!(
                    event.item_type.as_deref(),
                    Some("secret_request" | "link_request" | "user_message")
                ));
            match &event.aggregate {
                Aggregate::Project(_) => assert!(sent, "{event:?}"),
                Aggregate::Thread(_) => {
                    assert_eq!(sent, !(known_before && transcript), "{event:?}");
                }
            }
            if let Aggregate::Thread(id) = &event.aggregate
                && event.event_type == "thread.created"
                && event.relationship.as_deref() == Some("subagent")
            {
                assert!(subagents.contains(id), "{event:?}");
            }
        }
    }
}

#[test]
fn invariant_index_of_finds_the_first_match_at_or_after_its_start() {
    let mut draw = Draw::new(0x5EED_0003);
    for _ in 0..CASES {
        let haystack = units(&mut draw, 12);
        let needle = units(&mut draw, 3);
        let from = draw.below(haystack.len() + 2);
        let expected = if needle.is_empty() {
            Some(from.min(haystack.len()))
        } else {
            (from..=haystack.len().saturating_sub(needle.len()))
                .find(|&at| haystack.get(at..at + needle.len()) == Some(&needle[..]))
        };
        assert_eq!(
            index_of(&haystack, &needle, from),
            expected,
            "{haystack:?} {needle:?} {from}"
        );
    }
}

#[test]
fn invariant_trim_leaves_no_space_at_either_end_and_is_idempotent() {
    let mut draw = Draw::new(0x5EED_0004);
    for _ in 0..CASES {
        let text = units(&mut draw, 10);
        let trimmed = trim(&text);
        assert!(
            !trimmed.first().is_some_and(|&unit| is_space(unit)),
            "{text:?}"
        );
        assert!(
            !trimmed.last().is_some_and(|&unit| is_space(unit)),
            "{text:?}"
        );
        assert_eq!(trim(trimmed), trimmed, "{text:?}");
        let start = text
            .iter()
            .position(|&unit| !is_space(unit))
            .unwrap_or(text.len());
        assert_eq!(&text[start..start + trimmed.len()], trimmed, "{text:?}");
    }
}

#[test]
fn invariant_a_snippet_fits_its_length() {
    let mut draw = Draw::new(0x5EED_0005);
    for _ in 0..CASES {
        let text = units(&mut draw, 400);
        let match_start = draw.below(text.len() + 1);
        if let Some(snippet) = snippet(&text, match_start) {
            assert!(
                snippet.encode_utf16().count() <= SNIPPET_LENGTH,
                "{text:?} {match_start}"
            );
        }
    }
}
