use serde_json::json;
use tern_protocol::ids::ThreadId;

use super::*;
use crate::About;

/// A thread that asks for each of `asks`, by its id and kind.
fn thread(id: &str, origin: &str, asks: &[(&str, &str)]) -> CoordinationThread {
    let asks = asks.iter();
    let asks: Vec<_> = asks
        .map(|(id, kind)| json!({"id": id, "kind": kind, "askedAt": "2026-12-25T09:00:00.000Z"}))
        .collect();
    let thread = json!({
        "threadId": id, "projectId": "p", "title": format!("Task {id}"), "startedBy": "lead",
        "origin": origin, "status": "blocked", "asks": asks, "modelSelection": {},
        "createdAt": "2026-12-25T08:00:00.000Z",
    });
    serde_json::from_value(thread).unwrap()
}

fn observe(notifier: &mut WorkerNotifier, threads: &[CoordinationThread]) -> News {
    notifier.observe(Some(threads.iter()))
}

fn alerts(news: &News) -> Vec<(&str, AlertKind)> {
    let alerts = news.alerts.iter();
    alerts
        .map(|alert| (alert.body.as_str(), alert.kind))
        .collect()
}

#[test]
fn a_delegated_worker_tells_each_request_once() {
    let mut notifier = WorkerNotifier::default();
    let quiet = [thread("a", "delegated", &[])];
    assert_eq!(observe(&mut notifier, &quiet), News::default());
    let asks = [thread("a", "delegated", &[("one", "approval")])];
    let news = observe(&mut notifier, &asks);
    assert_eq!(alerts(&news), [("Task a", AlertKind::Approval)]);
    assert_eq!(news.alerts[0].about, About::Thread(ThreadId("a".into())));
    assert_eq!(observe(&mut notifier, &asks), News::default());

    // Another beside it is news, and the alert stays until none is open.
    let two = [("one", "approval"), ("two", "question")];
    let news = observe(&mut notifier, &[thread("a", "delegated", &two)]);
    assert_eq!(alerts(&news), [("Task a", AlertKind::Input)]);
    let news = observe(&mut notifier, &[thread("a", "delegated", &two[1..])]);
    assert_eq!(news, News::default());
    let news = observe(&mut notifier, &quiet);
    assert_eq!(news.settled, [About::Thread(ThreadId("a".into()))]);
    // The one it asked before is no news when an older read has it again.
    assert_eq!(observe(&mut notifier, &asks).alerts, []);
}

#[test]
fn a_worker_the_lists_show_tells_by_itself() {
    let mut notifier = WorkerNotifier::default();
    observe(&mut notifier, &[]);
    let asks = [thread("a", "launched", &[("one", "question")])];
    assert_eq!(observe(&mut notifier, &asks), News::default());
}

#[test]
fn what_a_server_has_open_when_it_is_first_seen_is_no_news() {
    let mut notifier = WorkerNotifier::default();
    let asks = [thread("a", "delegated", &[("one", "secret")])];
    assert_eq!(observe(&mut notifier, &asks).alerts, []);
    // Another server took its place.
    let nothing: Option<std::slice::Iter<'_, CoordinationThread>> = None;
    let news = notifier.observe(nothing);
    assert_eq!(news.settled, [About::Thread(ThreadId("a".into()))]);
    assert_eq!(observe(&mut notifier, &asks).alerts, []);
}
