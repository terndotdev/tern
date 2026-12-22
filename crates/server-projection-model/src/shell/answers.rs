//! How own mode answers the shell's RPCs where it cannot answer as upstream would: upstream's
//! tagged error for the method with a cause that names what is not read, a defect for a payload
//! the schema refuses, and how a shell stream that stopped ends.

use serde_json::{Map, Value, json};
use tern_server_wire::Answer;

use super::stream::{Input, Stop};
use super::thread::Unported;

/// What own mode does not read yet, as a refusal's cause words it.
pub fn not_read(what: &str) -> Value {
    Value::String(format!("tern-server does not read {what} yet."))
}

/// What an unported shell row holds.
pub fn unported(why: Unported) -> String {
    match why {
        Unported::Field(field) => format!("a thread whose shell holds {field}"),
        Unported::Invalid => "a row it cannot write back as upstream wrote it".to_owned(),
    }
}

/// A payload the method's schema refuses.
pub fn defect(method: &str) -> Answer {
    Answer::Defect(format!("{method} payload does not match its schema"))
}

/// A tagged error with its fields in the schema's order.
fn tagged(tag: &str, fields: &[(&str, Value)]) -> Value {
    let mut error = Map::new();
    error.insert("_tag".to_owned(), tag.into());
    for (key, value) in fields {
        error.insert((*key).to_owned(), value.clone());
    }
    Value::Object(error)
}

/// `OrchestrationV2GetThreadProjectionError` as `getTurnItem` fails with it.
pub fn turn_item_error(thread_id: &str, cause: Value) -> Value {
    tagged(
        "OrchestrationV2GetThreadProjectionError",
        &[
            ("threadId", thread_id.into()),
            ("message", "Failed to load turn item".into()),
            ("cause", cause),
        ],
    )
}

/// `OrchestrationV2GetShellSnapshotError` as `getArchivedShellSnapshot` fails with it.
pub fn archived_error(cause: Value) -> Value {
    tagged(
        "OrchestrationV2GetShellSnapshotError",
        &[
            ("message", "Failed to load archived thread snapshot".into()),
            ("cause", cause),
        ],
    )
}

/// `OrchestrationSearchThreadsError`.
pub fn search_error(cause: Value) -> Value {
    tagged(
        "OrchestrationSearchThreadsError",
        &[
            ("message", "Failed to search threads".into()),
            ("cause", cause),
        ],
    )
}

/// Why own mode does not stream the shell for a payload, or `None` when it does.
pub fn refused_stream(payload: Option<&Value>) -> Option<Answer> {
    let payload = payload?;
    if Input::read(payload).is_some() {
        return None;
    }
    // A valid subscription that leaves idle subagents or older settled threads out, which tern
    // does not ask for.
    let mut without = payload.clone();
    if let Some(object) = without.as_object_mut() {
        object.remove("omitIdleSubagents");
        object.remove("omitOlderSettled");
    }
    if Input::read(&without).is_some() {
        return Some(Answer::Exit(Err(shell_stream_error(
            false,
            Value::String(
                "tern-server does not leave idle subagents or older settled threads out of the \
                 shell yet."
                    .to_owned(),
            ),
        ))));
    }
    Some(defect("orchestration.subscribeShell"))
}

/// `OrchestrationV2GetShellSnapshotError` as the shell stream fails with it, before its first item
/// or after.
fn shell_stream_error(streaming: bool, cause: Value) -> Value {
    let message = if streaming {
        "Failed while streaming the application shell"
    } else {
        "Failed to prepare the application shell stream"
    };
    tagged(
        "OrchestrationV2GetShellSnapshotError",
        &[("message", message.into()), ("cause", cause)],
    )
}

/// How own mode ends a shell stream that stopped for `why`, once it has sent items
/// (`streaming`) or before.
pub fn stream_end(why: Stop, streaming: bool) -> Answer {
    let cause = match why {
        Stop::Input => return defect("orchestration.subscribeShell"),
        Stop::Row(why) => not_read(&unported(why)),
        Stop::Overflow => json!({
            "_tag": "LiveStreamBufferError",
            "message": "The live event buffer is full. Resume from the last received sequence.",
        }),
        Stop::Store => Value::String("The database could not be read.".to_owned()),
        // Own mode's lookups settle every identity (`enrich::Settled`).
        Stop::Enrichment => not_read("a repository identity a provider could refine"),
    };
    Answer::Exit(Err(shell_stream_error(streaming, cause)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(answer: Option<Answer>) -> Value {
        match answer {
            Some(Answer::Exit(Err(error))) => error,
            _ => panic!("a failure"),
        }
    }

    #[test]
    fn a_shell_stream_own_mode_cannot_serve_is_refused_and_a_bad_payload_is_a_defect() {
        assert!(refused_stream(Some(&json!({ "requestCompletionMarker": true }))).is_none());
        let refused = failure(refused_stream(Some(&json!({ "omitIdleSubagents": true }))));
        assert_eq!(refused["_tag"], "OrchestrationV2GetShellSnapshotError");
        assert_eq!(
            refused["message"],
            "Failed to prepare the application shell stream"
        );
        for payload in [json!({ "afterSequence": -1 }), json!([])] {
            assert!(matches!(
                refused_stream(Some(&payload)),
                Some(Answer::Defect(_))
            ));
        }
    }

    #[test]
    fn a_client_too_far_behind_gets_upstreams_buffer_error() {
        let Answer::Exit(Err(error)) = stream_end(Stop::Overflow, true) else {
            panic!("a failure");
        };
        assert_eq!(
            error["message"],
            "Failed while streaming the application shell"
        );
        assert_eq!(error["cause"]["_tag"], "LiveStreamBufferError");
    }
}
