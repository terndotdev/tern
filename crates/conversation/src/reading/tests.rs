use std::sync::Arc;

use serde_json::{Value, json};
use tern_protocol::ids::ThreadId;
use tern_protocol::thread::ProjectedTurnItem;

use super::*;
use crate::outbox::Intent;

/// The item `id` at `position`, of the run `run`.
fn item(position: usize, id: &str, run: &str, content: Value) -> Value {
    let mut item = json!({
        "id": id, "threadId": "thread", "runId": run, "ordinal": position,
        "status": "completed", "updatedAt": format!("2026-12-01T09:00:{position:02}Z"),
    });
    for (key, value) in content.as_object().unwrap() {
        item[key] = value.clone();
    }
    json!({
        "position": position, "visibility": "local",
        "sourceThreadId": "thread", "sourceItemId": id, "item": item,
    })
}

fn asked(position: usize, id: &str, run: &str, intent: &str) -> Value {
    let content = json!({
        "type": "user_message", "messageId": id, "inputIntent": intent, "text": "Clamp it",
    });
    item(position, id, run, content)
}

fn answered(position: usize, id: &str, run: &str) -> Value {
    let content = json!({ "type": "assistant_message", "messageId": id, "text": "Done." });
    item(position, id, run, content)
}

fn command(position: usize, id: &str, run: &str, status: &str) -> Value {
    let content = json!({ "type": "command_execution", "input": "cargo test", "status": status });
    item(position, id, run, content)
}

/// A reader of the thread of `projection`, with older rows before `cursor`.
fn reading(projection: Value, cursor: Option<&str>) -> Reading {
    let mut whole = json!({
        "thread": { "id": "thread" },
        "runs": [], "messages": [], "visibleTurnItems": [],
        "attempts": [], "runtimeRequests": [], "turnItems": [],
    });
    for (key, value) in projection.as_object().unwrap() {
        whole[key] = value.clone();
    }
    let snapshot = json!({
        "kind": "snapshot", "snapshotSequence": 0, "projection": whole,
        "historyCursor": cursor, "hasMoreHistory": cursor.is_some(),
    });
    let mut reading = Reading::new(Locale::English, MutedNotices::default());
    reading
        .thread
        .apply(serde_json::from_value(snapshot).unwrap());
    reading
}

/// The rows by their names, where the turns of the items `changed` changed files.
fn names(reading: &Reading, sending: &Outbox, changed: &[&str]) -> Vec<String> {
    let changed = |item: &TurnItemId| changed.contains(&item.as_str());
    let rows = reading.rows(
        reading.entries(),
        Beside {
            sending,
            can_rewind: true,
            changed: &changed,
        },
    );
    let name = |row: &Placed<'_>| match row {
        Placed::Row(work_log::Row::Message(message)) if message.steer.is_some() => {
            format!("{} steers", message.id.as_str())
        }
        Placed::Row(work_log::Row::Message(message)) => message.id.as_str().to_owned(),
        Placed::Row(work_log::Row::Turn(turn)) if turn.open => "turn, open".to_owned(),
        Placed::Row(work_log::Row::Turn(_)) => "turn".to_owned(),
        Placed::Row(work_log::Row::Work(group)) => format!("steps of {}", group.id().as_str()),
        Placed::Row(work_log::Row::Working { .. }) => "working".to_owned(),
        Placed::Row(other) => panic!("no such row is here: {other:?}"),
        Placed::Changes(item) => format!("changes of {}", item.as_str()),
        Placed::Approval(approval) => format!("approval {}", approval.request_id.0),
        Placed::Queue => "queue".to_owned(),
    };
    rows.placed.iter().map(name).collect()
}

fn sent(id: &str, intent: Intent) -> Outbox {
    let at = "2026-12-01T09:10:00Z".to_owned();
    let sent = Sent::new(
        ThreadId("thread".into()),
        MessageId(id.into()),
        "Go on".to_owned(),
        Vec::new(),
        intent,
        at,
    );
    Outbox::new([Arc::new(sent)])
}

#[test]
fn what_a_turn_changed_shows_after_its_last_row_folded_or_not() {
    let items = json!({ "visibleTurnItems": [
        asked(0, "u1", "r1", "turn_start"),
        command(1, "c1", "r1", "completed"),
        answered(2, "a1", "r1"),
        asked(3, "u2", "r2", "turn_start"),
        answered(4, "a2", "r2"),
    ]});
    let mut reading = reading(items, None);
    let none = Outbox::default();
    // The step that the turn changed files with last is folded, and the answer stays.
    let folded = ["u1", "turn", "a1", "changes of c1", "u2", "a2"];
    assert_eq!(names(&reading, &none, &["c1"]), folded);
    reading.toggle_turn("r1");
    let open = [
        "u1",
        "turn, open",
        "steps of c1",
        "changes of c1",
        "a1",
        "u2",
        "a2",
    ];
    assert_eq!(names(&reading, &none, &["c1"]), open);
    // That of the last turn ends the conversation.
    let rows = names(&reading, &none, &["a2"]);
    assert_eq!(rows.last().unwrap(), "changes of a2");
}

#[test]
fn what_waits_for_the_user_ends_the_conversation() {
    let request = json!({
        "id": "ask", "kind": "command", "status": "pending",
        "responseCapability": { "type": "live" },
    });
    let projection = json!({
        "visibleTurnItems": [asked(0, "u1", "r1", "turn_start")],
        "runtimeRequests": [request],
    });
    let reading = reading(projection, None);
    let rows = names(&reading, &sent("m2", Intent::Queue), &["u1"]);
    assert_eq!(rows, ["u1", "changes of u1", "approval ask", "queue"]);
}

#[test]
fn a_message_on_its_way_shows_with_the_thread_at_work() {
    let items = json!({ "visibleTurnItems": [answered(0, "a1", "r1")] });
    let reading = reading(items, None);
    let sending = sent("m2", Intent::Turn);
    assert!(!reading.is_working(&Outbox::default()) && reading.is_working(&sending));
    let rows = names(&reading, &sending, &[]);
    assert_eq!(rows.len(), 3);
    assert_eq!((&*rows[0], &*rows[2]), ("a1", "working"));
}

#[test]
fn steers_one_after_another_show_one_mark() {
    let items = json!({ "visibleTurnItems": [
        asked(0, "u1", "r1", "turn_start"),
        asked(1, "u2", "r1", "steer"),
        asked(2, "u3", "r1", "steer"),
        answered(3, "a1", "r1"),
        asked(4, "u4", "r1", "steer"),
    ]});
    let rows = names(&reading(items, None), &Outbox::default(), &[]);
    let marked: Vec<_> = (rows.iter())
        .filter(|row| row.ends_with("steers"))
        .collect();
    assert_eq!(marked, ["u2 steers", "u4 steers"]);
}

#[test]
fn what_showed_at_the_top_still_shows_under_an_older_page() {
    let newest = json!({ "visibleTurnItems": [
        command(1, "c1", "r1", "completed"),
        answered(2, "a1", "r1"),
    ]});
    let mut reading = reading(newest, Some("before"));
    let none = Outbox::default();
    assert_eq!(names(&reading, &none, &[]), ["steps of c1", "a1"]);

    let page = || ThreadHistoryPage {
        items: [asked(0, "u1", "r1", "turn_start")]
            .map(|item| serde_json::from_value::<ProjectedTurnItem>(item).unwrap())
            .into(),
        next_cursor: None,
        has_more_history: false,
    };
    // Nobody asked for it yet.
    assert!(!reading.older_page("before", page(), &none));
    assert_eq!(reading.thread.request_older().as_deref(), Some("before"));
    assert!(reading.older_page("before", page(), &none));
    // The prompt would fold the step away.
    let open = ["u1", "turn, open", "steps of c1", "a1"];
    assert_eq!(names(&reading, &none, &[]), open);
}

#[test]
fn older_rows_come_by_themselves_until_a_page_fails() {
    let mut reading = reading(json!({}), Some("before"));
    assert!(reading.older_to_come());
    reading.thread.request_older();
    reading.thread.older_failed("before", "offline".to_owned());
    assert!(!reading.older_to_come());
}

#[test]
fn the_server_is_asked_for_a_step_the_first_time_it_opens() {
    let mut reading = reading(json!({}), None);
    assert!(reading.toggle("c1", Need::Fetch));
    assert!(reading.expanded.contains("c1"));
    assert!(!reading.toggle("c1", Need::Fetch));
    assert!(!reading.expanded.contains("c1"));
    assert!(!reading.toggle("c1", Need::Fetch));
    // What has everything to show asks for nothing.
    assert!(!reading.toggle("u1", Need::Nothing));
    assert!(reading.expanded.contains("u1"));
}

#[test]
fn a_commands_output_streams_until_the_server_has_the_whole() {
    let items = json!({ "visibleTurnItems": [command(0, "c1", "r1", "running")] });
    let mut reading = reading(items, None);
    let needs = |reading: &Reading| match &reading.entries()[0] {
        Entry::Work(steps) => (
            steps[0].need(),
            reading
                .live()
                .of(&steps[0])
                .map(|output| output.styled().text),
        ),
        other => panic!("the command is a step: {other:?}"),
    };
    assert_eq!(needs(&reading), (Need::Follow, None));
    for (kind, text) in [("replace", "one\n"), ("append", "two")] {
        let frame = json!({ "kind": kind, "text": text, "running": true, "truncated": false });
        let frame = serde_json::from_value(frame).unwrap();
        reading.command_output(TurnItemId("c1".into()), &frame);
    }
    assert_eq!(needs(&reading).1.as_deref(), Some("one\ntwo"));

    let content = json!({
        "type": "command_execution", "input": "cargo test", "output": "one\ntwo\nthree",
    });
    let whole = item(0, "c1", "r1", content)["item"].take();
    reading.fetched(serde_json::from_value(whole).unwrap());
    assert_eq!(needs(&reading).1, None);
}

#[test]
fn another_thread_finds_nothing_open() {
    let items = json!({ "visibleTurnItems": [answered(0, "a1", "r1")] });
    let mut reading = reading(items, None);
    reading.folder = Some("/work/tern".to_owned());
    reading.toggle("a1", Need::Fetch);
    reading.forget();
    assert!(reading.thread.projection.is_none() && reading.expanded.is_empty());
    assert!(reading.toggle("a1", Need::Fetch));
    // What is not of the thread alone stays until it is set anew.
    assert_eq!(reading.folder.as_deref(), Some("/work/tern"));
}

#[test]
fn a_retry_goes_out_once_until_the_server_refuses_it() {
    let notice = json!({
        "type": "system_notice",
        "message": "Cancelled because the server restarted before the provider work completed.",
    });
    let projection = json!({
        "thread": { "id": "thread", "providerInstanceId": "codex" },
        "runs": [{
            "id": "r1", "ordinal": 1, "userMessageId": "u1", "status": "cancelled",
            "startedAt": "2026-12-01T09:00:00Z", "completedAt": "2026-12-01T09:05:00Z",
            "providerInstanceId": "codex",
        }],
        "visibleTurnItems": [asked(0, "u1", "r1", "turn_start"), item(1, "n1", "r1", notice)],
    });
    let mut reading = reading(projection, None);
    let now: Timestamp = "2026-12-01T10:00:00Z".parse().unwrap();
    let run = RunId("r1".into());
    let offered = reading.retry(now).unwrap();
    assert_eq!((offered.notice.as_str(), &offered.run), ("n1", &run));
    assert!(!offered.pending);

    assert!(reading.begin_retry(run.clone()) && !reading.begin_retry(run.clone()));
    assert!(reading.retry(now).unwrap().pending);
    assert!(!reading.retry_refused(&MessageId("another".into())));
    assert!(reading.retry_refused(&restart_continuation_message(&run)));
    assert!(!reading.retry(now).unwrap().pending);

    // One whose notice offers it no more is over.
    assert!(reading.begin_retry(run.clone()));
    reading.thread.projection.as_mut().unwrap().runs.clear();
    assert_eq!(reading.retry(now), None);
    assert!(reading.begin_retry(run));
}
