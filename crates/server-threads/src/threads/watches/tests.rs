use super::*;
use crate::turns::intake::tests::{COORDINATOR, Claude, coordinator, steers};
use serde_json::json;
use tern_server_vcs::pull_requests::normalize_key;
use tern_server_wire::time::parse_millis;

#[test]
fn refused_watch_wake_keeps_durable_watch_available_for_retry() {
    let fixture = coordinator(steers(), "running", "running");
    let at = "2026-12-10T16:00:00Z";
    let now = parse_millis(at).unwrap();
    let watch = json!({
        "startedAt": at, "headSha": "a", "failedChecks": [], "passed": false,
        "passedChecks": [], "remarksThrough": at, "remarkIds": [],
        "conflicting": false, "wakes": 0, "checksPending": true,
    });
    fixture
        .db
        .write::<_, rusqlite::Error>(|tx| {
            let mut stored = thread::read(tx, COORDINATOR)?.unwrap().unwrap();
            stored.set(
                "pullRequests",
                json!([{
                    "host": "github.com", "repository": "fake/repo", "number": 1,
                    "url": "https://github.com/fake/repo/pull/1", "source": "manual",
                    "linkedAt": at, "snapshot": null, "stack": null, "watch": watch,
                }]),
            );
            thread::write(tx, &stored.encode().unwrap())
        })
        .unwrap();

    let entry = WatchEntry {
        key: normalize_key("github.com", "fake/repo", 1),
        started_at: at.into(),
        watch: None,
        checks_pending_before: Some(true),
        ended_watch: None,
        includes_remarks: false,
    };
    let mut wake = wake_message(
        std::slice::from_ref(&entry),
        WakeDraft {
            message_id: "test-watch-wake".into(),
            text: "The pull request finished.".into(),
            notification: json!({}),
            sections: None,
        },
    );
    // Force message intake to refuse the wake after the watch decision has staged its write.
    wake.manual_continuation_of = Some("missing-run".into());
    let sync = WatchSync {
        entries: vec![entry],
        wake: Some(Box::new(wake)),
    };
    let command = Command {
        command_id: "test-watch-command".into(),
        thread_id: COORDINATOR.into(),
        kind: Kind::PullRequestWatchSync(Box::new(sync.clone())),
    };
    let decided = fixture
        .db
        .write::<_, rusqlite::Error>(|tx| decide_sync(tx, &command, &sync, &Claude, now))
        .unwrap();
    assert!(matches!(
        decided,
        Err(Refusal::Dispatch(ref message)) if message == crate::turns::manual::REFUSED
    ));

    let stored = fixture
        .db
        .read::<_, rusqlite::Error>(|tx| thread::read(tx, COORDINATOR))
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(stored.get("pullRequests").unwrap()[0]["watch"], watch);
}
