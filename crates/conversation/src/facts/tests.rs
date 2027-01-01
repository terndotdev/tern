use serde_json::{Value, json};
use tern_protocol::ids::ThreadId;
use tern_protocol::rpc::{ServerMessage, decode_frame};

use super::*;

/// What a server sent of a thread with one turn, which waited for an approval.
fn recorded() -> Vec<ThreadStreamItem> {
    include_str!("../../../protocol/tests/fixtures/thread-stream.jsonl")
        .lines()
        .flat_map(|frame| decode_frame(frame).unwrap())
        .flat_map(|message| match message {
            ServerMessage::Chunk { values, .. } => values,
            other => panic!("expected only chunks, got {other:?}"),
        })
        .map(|value| serde_json::from_value(value).unwrap())
        .collect()
}

/// What tern-server sent of a thread whose agent retried for two minutes with a line break each
/// time, then answered.
fn recorded_silence() -> Vec<ThreadStreamItem> {
    include_str!("../../../protocol/tests/fixtures/thread-silent-agent.jsonl")
        .lines()
        .flat_map(|frame| decode_frame(frame).unwrap())
        .flat_map(|message| match message {
            ServerMessage::Chunk { values, .. } => values,
            other => panic!("expected only chunks, got {other:?}"),
        })
        .map(|value| serde_json::from_value(value).unwrap())
        .collect()
}

fn event(sequence: u64, kind: &str, payload: Value) -> ThreadStreamItem {
    let event = json!({ "threadId": "a", "type": kind, "payload": payload });
    serde_json::from_value(json!({ "kind": "event", "sequence": sequence, "event": event }))
        .unwrap()
}

fn run(sequence: u64, name: &str, status: &str) -> ThreadStreamItem {
    let run = json!({
        "id": name, "ordinal": sequence, "status": status, "userMessageId": "message",
    });
    event(sequence, "run.updated", run)
}

fn request(sequence: u64, kind: &str, status: &str) -> ThreadStreamItem {
    let request = json!({
        "id": "request", "kind": kind, "status": status,
        "responseCapability": { "type": "live" },
    });
    event(sequence, "runtime-request.updated", request)
}

fn thread() -> Thread {
    let snapshot = json!({ "kind": "snapshot", "snapshotSequence": 0, "projection": {
        "thread": { "id": "a" }, "runs": [], "messages": [], "attempts": [],
        "runtimeRequests": [], "turnItems": [], "visibleTurnItems": [],
    }});
    let mut thread = Thread::default();
    thread.apply(serde_json::from_value(snapshot).unwrap());
    assert_eq!(
        thread.projection.as_ref().unwrap().thread.id,
        ThreadId("a".into())
    );
    thread
}

// One that is taken for a change of nothing would leave a stop waiting for a run that ended.
#[test]
fn an_item_that_is_not_followed_changes_none_of_them() {
    let mut thread = Thread::default();
    let mut facts = Facts::none();
    let mut changes = 0;
    for item in recorded() {
        let followed = Facts::follow(&item);
        thread.apply(item);
        let now = Facts::of(&thread);
        assert!(followed || now == facts, "{now:?} after {facts:?}");
        changes += usize::from(now != facts);
        facts = now;
    }
    assert!(changes >= 2, "the turn begins and ends");
    assert!(!facts.working && facts.completed.is_some());
}

#[test]
fn a_run_has_completed_once_it_is_the_latest_and_nothing_waits_for_the_user() {
    let mut thread = thread();
    let mut completed = |item: ThreadStreamItem| {
        assert!(Facts::follow(&item));
        thread.apply(item);
        Facts::of(&thread).completed.map(|run| run.0)
    };
    assert_eq!(completed(run(1, "first", "running")), None);
    assert_eq!(
        completed(run(2, "first", "completed")),
        Some("first".into())
    );
    for (at, kind) in [(3, "command"), (6, "user_input")] {
        let waits = completed(request(at, kind, "pending"));
        if kind == "user_input" {
            // Nothing is asked before its item comes.
            assert_eq!(waits, Some("first".into()));
            let asks = json!({
                "id": "item", "threadId": "a", "runId": null, "nodeId": null, "ordinal": 1,
                "status": "waiting", "type": "user_input_request", "requestId": "request",
                "questions": [],
            });
            assert_eq!(completed(event(at + 1, "turn-item.updated", asks)), None);
        } else {
            assert_eq!(waits, None);
        }
        let resolved = completed(request(at + 2, kind, "resolved"));
        assert_eq!(resolved, Some("first".into()), "{kind}");
    }
    assert_eq!(completed(run(9, "next", "running")), None);
    assert_eq!(completed(run(10, "next", "failed")), None);
}

#[test]
fn an_agent_is_silent_from_when_the_server_says_so_until_it_answers() {
    let mut thread = Thread::default();
    let mut told = vec![None];
    for item in recorded_silence() {
        let follows = Facts::follow(&item);
        thread.apply(item);
        let silence = Facts::of(&thread).silence;
        if *told.last().unwrap() != silence {
            assert!(follows, "the window would not hear of it");
            told.push(silence);
        }
    }
    let [None, Some(silence), None] = &told[..] else {
        panic!("silent once: {told:?}");
    };
    assert_eq!(silence.agent, "quiet");
    assert!(silence.since.parse::<jiff::Timestamp>().is_ok());
    assert!(!thread.is_working());
}
