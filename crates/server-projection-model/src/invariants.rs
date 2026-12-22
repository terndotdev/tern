//! The read model's invariants, each checked on many inputs drawn from a fixed seed, so a
//! failure names the input and runs again the same way.

mod answers;
mod bounded;
mod enrich;
mod history;
mod history_index;
mod identity;
mod js;
mod legacy;
mod limit_recovery;
mod paging;
mod project;
mod projection;
mod records;
mod search;
mod shell_threads;
mod stream;
mod thread_events;
mod thread_stream;
mod tool_output;
mod wire;

use std::collections::HashSet;

use serde_json::{Value, json};

use crate::search::snippet::{SNIPPET_LENGTH, snippet};
use crate::search::text::{index_of, is_space, trim};
use crate::shell::events::{Aggregate, Event};
use crate::shell::items::{coalesce, publish};
use crate::turn_item::{MAX_ON_DEMAND_BYTES, TRUNCATION_MARKER, detail, truncate};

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

/// Text with multi-byte characters, surrogate pairs and U+FFFD, where `truncateDetail` cuts.
fn text(draw: &mut Draw, most: usize) -> String {
    const PIECES: &[&str] = &["a", "é", "한", "😀", "\u{FFFD}", "\n", " "];
    (0..draw.below(most + 1))
        .map(|_| *draw.pick(PIECES))
        .collect()
}

#[test]
fn invariant_a_cut_field_fits_its_budget_and_keeps_a_prefix_of_the_text() {
    let mut draw = Draw::new(0x5EED_0006);
    for _ in 0..CASES {
        let text = text(&mut draw, 40);
        let max_bytes = TRUNCATION_MARKER.len() + draw.below(48);
        let cut = truncate(&text, max_bytes);
        if text.len() <= max_bytes {
            assert_eq!(cut, text, "{text:?} {max_bytes}");
            continue;
        }
        assert!(cut.len() <= max_bytes, "{text:?} {max_bytes}");
        let Some(prefix) = cut.strip_suffix(TRUNCATION_MARKER) else {
            panic!("no marker: {text:?} {max_bytes}");
        };
        assert!(text.starts_with(prefix), "{text:?} {max_bytes}");
        assert_eq!(truncate(&cut, max_bytes), cut, "{text:?} {max_bytes}");
    }
}

/// A raster image block upstream reads (`readToolOutputImage`) that still carries its data.
fn carries_image_data(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(carries_image_data),
        Value::Object(object) => {
            let raster = object.get("type") == Some(&json!("image"))
                && ["mimeType", "source"].iter().any(|key| {
                    let mime_type = match object.get(*key) {
                        Some(Value::Object(source)) => source.get("media_type"),
                        other => other,
                    };
                    mime_type
                        .and_then(Value::as_str)
                        .is_some_and(|mime_type| mime_type.eq_ignore_ascii_case("image/png"))
                });
            (raster && (object.contains_key("data") || object.contains_key("source")))
                || object.values().any(carries_image_data)
        }
        _ => false,
    }
}

#[test]
fn invariant_a_tools_image_data_leaves_its_detail_unless_an_app_keeps_it() {
    let mut draw = Draw::new(0x5EED_0007);
    for _ in 0..CASES / 10 {
        let blocks: Vec<Value> = (0..draw.below(4))
            .map(|_| match draw.below(4) {
                0 => json!({"type": "image", "mimeType": "IMAGE/PNG", "data": "AAAA"}),
                1 => json!({"type": "image", "source": {
                    "type": "base64", "media_type": "image/png", "data": "AAAA",
                }}),
                2 => json!({"type": "image", "mimeType": "image/svg+xml", "data": "AAAA"}),
                _ => {
                    // Now and then too long for one field, so the output is cut to text.
                    let long = draw.below(8) == 0;
                    let text = if long {
                        "x".repeat(MAX_ON_DEMAND_BYTES + 1)
                    } else {
                        text(&mut draw, 8)
                    };
                    json!({"type": "text", "text": text})
                }
            })
            .collect();
        let output = match draw.below(3) {
            0 => Value::Array(blocks),
            1 => json!({ "content": blocks }),
            _ => blocks.into_iter().next().unwrap_or(Value::Null),
        };
        let app = json!({"attachmentId": "a", "server": "s", "tool": "t", "resourceUri": "ui://x"});
        let with_app = draw.below(4) == 0;
        let output = if with_app {
            json!({ "result": output, "ternMcpApp": app })
        } else {
            output
        };
        let payload = json!({
            "id": "item-1",
            "threadId": "thread-1",
            "runId": null,
            "nodeId": null,
            "providerThreadId": null,
            "providerTurnId": null,
            "nativeItemRef": null,
            "parentItemId": null,
            "ordinal": 1,
            "status": "completed",
            "title": null,
            "startedAt": null,
            "completedAt": null,
            "updatedAt": "2026-12-02T05:00:00.000Z",
            "type": "dynamic_tool",
            "toolName": null,
            "input": {},
            "output": output,
        });
        let Some(item) = detail(&payload.to_string()) else {
            panic!("refused: {payload}");
        };
        let sent = &item["output"];
        if !with_app {
            assert!(!carries_image_data(sent), "{output} -> {sent}");
        }
        if let Some(text) = sent.as_str() {
            assert!(text.len() <= MAX_ON_DEMAND_BYTES, "{output}");
        }
    }
}
