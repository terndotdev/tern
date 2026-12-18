//! A thread's stored events as the stream sends them: a replay skips the types it does not
//! know, a live update gives way only to a later one for the same entity, and the replay's size
//! stops counting once past its limit.

use std::collections::HashSet;

use serde_json::{Value, json};

use super::{CASES, Draw};
use crate::js::json_bytes;
use crate::thread_events::{Event, MAX_REPLAY_BYTES, coalesce, encoded_bytes, event};

/// A stored row's parts: a known or unknown type, metadata with some fields set.
fn row(draw: &mut Draw, sequence: i64) -> Option<Event> {
    let kind = *draw.pick(&[
        "message.updated",
        "turn-item.updated",
        "run.updated",
        "thread.created",
        "thread.unknown-future-event",
    ]);
    let payload = match kind {
        "message.updated" => json!({
            "id": format!("m{}", draw.below(3)),
            "role": draw.pick(&["assistant", "user"]),
            "streaming": draw.below(3) != 0,
        }),
        "turn-item.updated" => json!({
            "id": format!("i{}", draw.below(3)),
            "type": draw.pick(&["assistant_message", "command_execution", "todo_list"]),
            "status": draw.pick(&["running", "completed"]),
            "streaming": draw.below(2) == 0,
        }),
        _ => json!({}),
    };
    let run = draw.pick(&[None, Some("r1"), Some("r2")]);
    let metadata = match run {
        Some(run) => json!({ "runId": run, "driver": null }),
        None => json!({}),
    };
    event(
        sequence,
        format!("e{sequence}"),
        "t".to_owned(),
        kind.to_owned(),
        "2026-12-19T01:02:03Z",
        &payload.to_string(),
        &metadata.to_string(),
    )
}

#[test]
fn invariant_a_replay_sends_only_the_event_types_it_knows() {
    let mut draw = Draw::new(0x5EED_3321);
    for sequence in 0..CASES as i64 {
        let Some(sent) = row(&mut draw, sequence) else {
            continue;
        };
        assert_ne!(sent.kind, "thread.unknown-future-event");
        let wire = &sent.item["event"];
        assert_eq!(sent.item["sequence"], json!(sequence));
        assert_eq!(wire["type"], json!(sent.kind));
        assert_eq!(wire["occurredAt"], json!("2026-12-19T01:02:03.000Z"));
        assert_eq!(
            wire.get("runId").and_then(Value::as_str),
            sent.run_id.as_deref()
        );
        assert!(
            wire.get("driver").is_none(),
            "a null metadata field is left out"
        );
    }
    assert!(row_of("thread.unknown-future-event").is_none());
    assert!(row_of("run.updated").is_some());
}

fn row_of(kind: &str) -> Option<Event> {
    event(1, "e".into(), "t".into(), kind.into(), "x", "{}", "{}")
}

/// The entity a live update replaces whole, as the tests read it back from the event.
fn entity(event: &Event) -> Option<(String, String)> {
    let payload = &event.item["event"]["payload"];
    let streaming = payload["streaming"] == json!(true);
    let replaces = match event.kind.as_str() {
        "message.updated" => payload["role"] == json!("assistant") && streaming,
        "turn-item.updated" => {
            payload["status"] == json!("running")
                && match payload["type"].as_str() {
                    Some("assistant_message") => streaming,
                    Some("command_execution") => true,
                    _ => false,
                }
        }
        _ => false,
    };
    replaces.then(|| {
        (
            format!(
                "{} {} {}",
                event.kind,
                event.run_id.as_deref().unwrap_or(""),
                payload["type"].as_str().unwrap_or("")
            ),
            payload["id"].as_str().unwrap_or_default().to_owned(),
        )
    })
}

#[test]
fn invariant_a_live_update_gives_way_only_to_a_later_one_for_the_same_entity() {
    let mut draw = Draw::new(0x5EED_3322);
    for _ in 0..CASES {
        let events: Vec<Event> = (0..draw.below(12) as i64)
            .filter_map(|sequence| row(&mut draw, sequence))
            .collect();
        let kept = coalesce(events.clone());
        let sequences: Vec<i64> = kept.iter().map(|event| event.sequence).collect();
        assert!(
            sequences.windows(2).all(|pair| pair[0] < pair[1]),
            "kept in order"
        );
        let kept: HashSet<i64> = sequences.into_iter().collect();
        for (index, event) in events.iter().enumerate() {
            if kept.contains(&event.sequence) {
                continue;
            }
            let own = entity(event);
            assert!(own.is_some(), "only a live update is dropped: {event:?}");
            let later = &events[index + 1..];
            let superseding = later.iter().position(|other| entity(other) == own);
            let Some(superseding) = superseding else {
                panic!("a dropped update has a later one: {event:?}");
            };
            assert!(
                later[..superseding]
                    .iter()
                    .all(|other| entity(other).is_some()),
                "no other event comes between: {events:?}"
            );
        }
        if let Some(last) = events.last() {
            assert!(
                kept.contains(&last.sequence),
                "the newest event is always sent"
            );
        }
    }
}

#[test]
fn invariant_the_replay_size_stops_counting_once_past_its_limit() {
    let mut draw = Draw::new(0x5EED_3323);
    for _ in 0..CASES / 10 {
        let mut events = Vec::new();
        for sequence in 0..draw.below(8) as i64 {
            let Some(mut event) = row(&mut draw, sequence) else {
                continue;
            };
            let size = *draw.pick(&[0, 10, MAX_REPLAY_BYTES as usize / 3]);
            event.item["pad"] = json!("x".repeat(size));
            events.push(event);
        }
        let sizes: Vec<i64> = events
            .iter()
            .map(|event| json_bytes(&event.item) as i64)
            .collect();
        let total: i64 = sizes.iter().sum();
        let counted = encoded_bytes(&events);
        if total <= MAX_REPLAY_BYTES {
            assert_eq!(counted, total);
        } else {
            assert!(counted > MAX_REPLAY_BYTES);
            let prefix = sizes
                .iter()
                .scan(0, |sum, size| {
                    *sum += size;
                    Some(*sum)
                })
                .find(|sum| *sum > MAX_REPLAY_BYTES);
            assert_eq!(Some(counted), prefix);
        }
    }
}
