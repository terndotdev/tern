//! Every answer own mode gives for what it does not read is upstream's tagged error for the
//! method, with its fields in the schema's order, or a defect for a payload the schema refuses.

use serde_json::{Value, json};
use tern_server_wire::Answer;

use super::{CASES, Draw};
use crate::shell::answers::{
    archived_error, not_read, refused_stream, search_error, stream_end, turn_item_error, unported,
};
use crate::shell::stream::{Input, Stop};
use crate::shell::thread::Unported;

const SHELL: &str = "OrchestrationV2GetShellSnapshotError";
const PREPARE: &str = "Failed to prepare the application shell stream";
const STREAMING: &str = "Failed while streaming the application shell";
const DEFECT: &str = "orchestration.subscribeShell payload does not match its schema";

fn is_defect(answer: &Answer) -> bool {
    matches!(answer, Answer::Defect(message) if message == DEFECT)
}

#[test]
fn invariant_a_methods_error_carries_its_tag_its_message_and_the_cause() {
    let mut draw = Draw::new(0xa5_01);
    for case in 0..CASES / 10 {
        let cause = match draw.below(3) {
            0 => not_read("a thing"),
            1 => json!({ "_tag": "Cause", "n": case }),
            _ => not_read(&unported(Unported::Field("pullRequests"))),
        };
        let thread = format!("thread-{case}");
        // Compared as text, so the fields' order counts.
        for (error, expected) in [
            (
                turn_item_error(&thread, cause.clone()),
                json!({
                    "_tag": "OrchestrationV2GetThreadProjectionError",
                    "threadId": thread,
                    "message": "Failed to load turn item",
                    "cause": cause,
                }),
            ),
            (
                archived_error(cause.clone()),
                json!({
                    "_tag": SHELL,
                    "message": "Failed to load archived thread snapshot",
                    "cause": cause,
                }),
            ),
            (
                search_error(cause.clone()),
                json!({
                    "_tag": "OrchestrationSearchThreadsError",
                    "message": "Failed to search threads",
                    "cause": cause,
                }),
            ),
        ] {
            assert_eq!(error.to_string(), expected.to_string());
        }
    }
}

#[test]
fn invariant_a_stopped_stream_ends_with_why_and_whether_it_had_begun() {
    for streaming in [false, true] {
        for (why, cause) in [
            (
                Stop::Row(Unported::Invalid),
                json!(
                    "tern-server does not read a row it cannot write back as upstream wrote it yet."
                ),
            ),
            (
                Stop::Row(Unported::Field("goal")),
                json!("tern-server does not read a thread whose shell holds goal yet."),
            ),
            (Stop::Store, json!("The database could not be read.")),
            (
                Stop::Enrichment,
                json!(
                    "tern-server does not read a repository identity a provider could refine yet."
                ),
            ),
            (
                Stop::Overflow,
                json!({
                    "_tag": "LiveStreamBufferError",
                    "message":
                        "The live event buffer is full. Resume from the last received sequence.",
                }),
            ),
        ] {
            let message = if streaming { STREAMING } else { PREPARE };
            let expected = json!({ "_tag": SHELL, "message": message, "cause": cause });
            match stream_end(why, streaming) {
                Answer::Exit(Err(error)) => assert_eq!(error.to_string(), expected.to_string()),
                _ => panic!("a failure: {expected}"),
            }
        }
        // A payload is refused before a stream begins or after, and it is a defect either way.
        assert!(is_defect(&stream_end(Stop::Input, streaming)));
    }
}

#[test]
fn invariant_a_subscription_is_refused_only_when_its_payload_is_not_read() {
    let mut draw = Draw::new(0xa5_02);
    assert!(refused_stream(None).is_none());
    for _ in 0..CASES {
        let mut payload = json!({});
        for (key, values) in [
            ("afterSequence", [json!(3), json!(-3)]),
            ("requestCompletionMarker", [json!(true), json!("yes")]),
            ("omitIdleSubagents", [json!(false), json!(true)]),
            ("omitOlderSettled", [json!(false), json!(true)]),
        ] {
            match draw.below(6) {
                0 => payload[key] = values[1].clone(),
                1 | 2 => payload[key] = values[0].clone(),
                _ => {}
            }
        }
        let unread = payload["afterSequence"] == json!(-3)
            || payload["requestCompletionMarker"] == json!("yes");
        let trims = [&payload["omitIdleSubagents"], &payload["omitOlderSettled"]]
            .contains(&&Value::Bool(true));
        let answer = refused_stream(Some(&payload));
        assert_eq!(answer.is_none(), Input::read(&payload).is_some());
        match answer {
            None => assert!(!unread && !trims, "{payload}"),
            Some(Answer::Exit(Err(error))) => {
                assert!(trims && !unread, "{payload}");
                assert_eq!(error["_tag"], SHELL);
                assert_eq!(error["message"], PREPARE);
            }
            Some(answer) => {
                assert!(unread, "{payload}");
                assert!(is_defect(&answer), "{payload}");
            }
        }
    }
    assert!(refused_stream(Some(&json!([]))).is_some_and(|answer| is_defect(&answer)));
}
