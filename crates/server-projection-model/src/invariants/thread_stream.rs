//! What a thread's subscription decides: the payload it reads, when its cursor resumes and which
//! events it replays, when its client has fallen too far behind, and the errors its reads fail
//! with.

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::js::{is_undefined, undefined};
use crate::thread::field_order;
use crate::thread_events::{Event, MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, coalesce, encoded_bytes};
use crate::thread_stream::{
    LIVE_MAX_ITEMS, ReplayStats, SubscribeInput, Unread, holds_cursor, mark_undefined, overflow,
    projection_error, read_cause, replay, store_error, wire_item,
};

const LIVE_MAX_BYTES: usize = 8 * 1024 * 1024;

#[test]
fn invariant_a_subscription_is_read_only_with_every_field_the_schema_takes() {
    let mut draw = Draw::new(0x7e_01);
    for _ in 0..CASES {
        let mut payload = Map::new();
        let id = draw
            .pick(&[json!("t"), json!(" t "), json!("  "), json!(1), Value::Null])
            .clone();
        let mut valid = id.as_str().is_some_and(|id| !id.trim().is_empty());
        if !id.is_null() {
            payload.insert("threadId".into(), id.clone());
        }
        let after = draw
            .pick(&[
                None,
                Some(json!(0)),
                Some(json!(9.0)),
                Some(json!(1.5)),
                Some(json!(-1)),
            ])
            .clone();
        let mut sequence = None;
        if let Some(after) = after {
            sequence = after
                .as_f64()
                .filter(|after| [0.0, 9.0].contains(after))
                .map(|after| after as i64);
            valid &= sequence.is_some();
            payload.insert("afterSequence".into(), after);
        }
        let mut set = [false; 3];
        for (index, flag) in [
            "requestCompletionMarker",
            "acceptBoundedSnapshot",
            "acceptQuestions",
            "acceptDeferredWork",
            "acceptCompactTurnItems",
            "acceptDedupedBodies",
            "acceptCompactIds",
        ]
        .into_iter()
        .enumerate()
        {
            let value = match draw.below(24) {
                0 => json!("yes"),
                1..=6 => json!(true),
                7..=12 => json!(false),
                _ => continue,
            };
            valid &= value.is_boolean();
            if let Some(set) = set.get_mut(index) {
                *set = value == json!(true);
            }
            payload.insert(flag.into(), value);
        }
        let payload = Value::Object(payload);
        let read = SubscribeInput::read(&payload);
        assert_eq!(read.is_some(), valid, "{payload}");
        if let Some(input) = read {
            assert_eq!(input.thread_id, "t");
            assert_eq!(input.after_sequence, sequence, "{payload}");
            let read = [input.completion_marker, input.bounded, input.questions];
            assert_eq!(read, set, "{payload}");
        }
    }
    assert!(SubscribeInput::read(&json!([])).is_none());
}

#[test]
fn invariant_a_cursor_resumes_only_while_the_log_holds_what_it_missed() {
    let mut draw = Draw::new(0x7e_02);
    for _ in 0..CASES {
        let [after, high, pruned] = [0; 3].map(|_| draw.below(6) as i64);
        // The events missed are those after the cursor; the log dropped those through `pruned`.
        let missed = after + 1..=high;
        let expected = after <= high && missed.clone().all(|sequence| sequence > pruned);
        // A cursor behind a log pruned past its thread's last event missed only pruned events.
        assert_eq!(
            holds_cursor(after, high, pruned),
            expected,
            "{after} {high} {pruned}"
        );
    }
    for (event_count, raw_payload_bytes, passes) in [
        (MAX_REPLAY_EVENTS, MAX_REPLAY_BYTES, false),
        (MAX_REPLAY_EVENTS + 1, 0, true),
        (0, MAX_REPLAY_BYTES + 1, true),
    ] {
        let stats = ReplayStats {
            event_count,
            raw_payload_bytes,
            has_create_event: false,
        };
        assert_eq!(stats.passes_limits(), passes, "{stats:?}");
    }
}

fn event(draw: &mut Draw, sequence: i64, pad: usize) -> Event {
    let kind = *draw.pick(&[
        "thread.updated",
        "thread.deleted",
        "message.updated",
        "message.updated",
        "message.updated",
    ]);
    Event {
        sequence,
        thread_id: "t".to_owned(),
        run_id: None,
        kind: kind.to_owned(),
        item: json!({
            "kind": "event",
            "sequence": sequence,
            "event": {
                "type": kind,
                "threadId": "t",
                "payload": {
                    "id": format!("m{}", draw.below(2)),
                    "role": "assistant",
                    "streaming": true,
                    "text": "x".repeat(pad),
                },
            },
        }),
    }
}

#[test]
fn invariant_a_replay_starts_at_the_last_deletion_and_fits_its_limits_or_is_a_snapshot() {
    let mut draw = Draw::new(0x7e_03);
    let sequences =
        |events: &[Event]| -> Vec<i64> { events.iter().map(|event| event.sequence).collect() };
    let (mut replays, mut snapshots) = (0, 0);
    for case in 0..CASES / 4 {
        let (count, pad) = match case % 4 {
            0 => (draw.below(300), 0),
            1 => (draw.below(6), MAX_REPLAY_BYTES as usize / 3),
            _ => (draw.below(12), 0),
        };
        let events: Vec<Event> = (0..count)
            .map(|sequence| event(&mut draw, sequence as i64, pad))
            .collect();
        let deleted = events
            .iter()
            .filter(|event| event.kind == "thread.deleted")
            .map(|event| event.sequence)
            .max()
            .unwrap_or(0);
        let expected = coalesce(
            events
                .iter()
                .filter(|event| event.sequence >= deleted)
                .cloned()
                .collect(),
        );
        let fits = expected.len() as i64 <= MAX_REPLAY_EVENTS
            && encoded_bytes(&expected) <= MAX_REPLAY_BYTES;
        let replayed = replay(events);
        if fits {
            replays += 1;
        } else {
            snapshots += 1;
        }
        assert_eq!(
            replayed.as_deref().map(sequences),
            fits.then(|| sequences(&expected))
        );
    }
    assert!(replays > 0 && snapshots > 0, "{replays} {snapshots}");
    // Exactly at the limit, distinct events still replay; one more does not.
    let distinct = |count: i64| -> Vec<Event> {
        (0..count)
            .map(|sequence| Event {
                kind: "run.updated".to_owned(),
                ..event(&mut Draw::new(1), sequence, 0)
            })
            .collect()
    };
    assert!(replay(distinct(MAX_REPLAY_EVENTS)).is_some());
    assert!(replay(distinct(MAX_REPLAY_EVENTS + 1)).is_none());
}

#[test]
fn invariant_a_client_overflows_only_past_the_live_budget() {
    let small = json!("x");
    let items = |count: i64| vec![small.clone(); count as usize];
    assert_eq!(overflow("t", &items(LIVE_MAX_ITEMS)), None);
    // A string's JSON is its bytes and two quotes.
    let filled = |bytes: usize| vec![json!("x".repeat(bytes - 2))];
    assert_eq!(overflow("t", &filled(LIVE_MAX_BYTES)), None);
    for pending in [items(LIVE_MAX_ITEMS + 1), filled(LIVE_MAX_BYTES + 1)] {
        assert_eq!(
            overflow("t", &pending),
            Some(json!({
                "_tag": "OrchestrationV2GetThreadProjectionError",
                "threadId": "t",
                "message": "Failed while streaming orchestration V2 thread t",
                "cause": {
                    "_tag": "LiveStreamBufferError",
                    "message":
                        "The live event buffer is full. Resume from the last received sequence.",
                },
            }))
        );
    }
}

#[test]
fn invariant_an_undefined_key_goes_back_where_the_schema_has_it_and_out_as_null() {
    let mut draw = Draw::new(0x7e_04);
    let order: Vec<&str> = field_order().collect();
    for _ in 0..CASES {
        let mut payload: Map<String, Value> = order
            .iter()
            .filter(|_| draw.below(3) > 0)
            .map(|key| ((*key).to_owned(), json!("set")))
            .collect();
        let before = payload.clone();
        let key = if draw.below(8) == 0 {
            "notAField"
        } else {
            *draw.pick(&order)
        };
        mark_undefined(&mut payload, key);
        if before.contains_key(key) || key == "notAField" {
            assert_eq!(payload, before, "{key}");
            continue;
        }
        assert!(is_undefined(&payload[key]));
        let expected: Vec<&str> = order
            .iter()
            .copied()
            .filter(|field| *field == key || before.contains_key(*field))
            .collect();
        assert_eq!(payload.keys().collect::<Vec<_>>(), expected, "{key}");
        let mut event = event(&mut draw, 1, 0);
        event.item["event"]["payload"] = Value::Object(payload);
        let sent = wire_item(event);
        assert_eq!(sent["sequence"], json!(1));
        assert_eq!(sent["event"]["payload"][key], Value::Null);
        assert!(sent["event"]["payload"].get(key).is_some());
    }
}

#[test]
fn invariant_a_read_that_fails_says_what_was_not_read_and_why() {
    // Compared as text, so the fields' order counts.
    let projection = |cause| projection_error("t", "Failed".to_owned(), cause).to_string();
    let tagged = json!({
        "_tag": "OrchestrationV2GetThreadProjectionError",
        "threadId": "t",
        "message": "Failed",
    });
    assert_eq!(projection(None), tagged.to_string());
    let mut with_cause = tagged;
    with_cause["cause"] = json!("why");
    assert_eq!(projection(Some(json!("why"))), with_cause.to_string());

    for (why, inner) in [
        (
            Unread::NotFound,
            json!({
                "name": "ProjectionStoreThreadNotFoundError",
                "message": "No orchestration projection exists for thread t.",
            }),
        ),
        (
            Unread::Unsupported("a thing"),
            json!("tern-server does not read a thing yet."),
        ),
        (
            Unread::Failed,
            json!({
                "name": "ProjectionStoreReadError",
                "message": "Failed to read orchestration projection for thread t.",
            }),
        ),
    ] {
        let expected = json!({
            "name": "OrchestratorProjectionError",
            "message": "Failed to load orchestration projection for thread t.",
            "cause": inner,
        });
        assert_eq!(read_cause("t", why).to_string(), expected.to_string());

        let expected = if why == Unread::NotFound {
            json!({
                "_tag": "ProjectionStoreThreadNotFoundError",
                "threadId": "t",
                "message": "Thread t was not found.",
            })
        } else {
            json!({
                "_tag": "ProjectionStoreReadError",
                "threadId": "t",
                "message": "Failed to read thread t.",
                "cause": "Payload",
            })
        };
        let error = store_error("t", why, "Payload");
        assert_eq!(error.to_string(), expected.to_string());
    }
    assert!(is_undefined(&undefined()));
}
