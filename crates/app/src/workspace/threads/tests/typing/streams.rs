//! What of a conversation ends as its stream starts over, and what stays.

use tern_conversation_view::rewind_dialog::{Host as _, Rewind};

use super::*;

#[test]
fn a_stop_ends_with_its_run_though_another_starts_at_once() {
    run("streams::stop_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn stop_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let working = Told {
        runs: vec![("run", "running", "Go")],
        ..Told::default()
    };
    desk.hears("a", [snapshot("a", &working)]);
    view.update(desk.cx, |view, cx| view.stop(cx));
    let stopping = |desk: &mut Desk<'_>| view.read_with(desk.cx, |view, _| view.stopping());
    assert!(stopping(&mut desk));

    let update = |sequence: u64, run: &str, ordinal: u64, status: &str| {
        json!({ "kind": "event", "sequence": sequence, "event": {
            "threadId": "a", "type": "run.updated", "payload": run_of(run, ordinal, status),
        }})
    };
    // Both in one update of the window.
    desk.hears(
        "a",
        [
            update(1, "run", 1, "interrupted"),
            update(2, "next", 2, "running"),
        ],
    );
    assert!(!stopping(&mut desk));
}

#[test]
fn a_connection_that_comes_back_keeps_the_draft_and_what_failed() {
    run("streams::reconnect_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn reconnect_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let told = Told {
        runs: vec![("run", "running", "Go"), ("queued", "queued", "One")],
        approvals: vec![("approval", true)],
        ..Told::default()
    };
    desk.hears("a", [snapshot("a", &told)]);
    let approval = RuntimeRequestId("approval".into());
    view.update(desk.cx, |view, cx| {
        view.stop(cx);
        view.respond(approval.clone(), ApprovalDecision::Accept, cx);
    });
    desk.update(|this, cx| {
        let failure = TalkFailure::Of(Attempt::Change, REFUSED.into());
        this.fail_in(Pane::Main, failure, cx);
    });
    desk.type_in(&view, "Half a thought");
    desk.attach(&view, "shot.png");

    // The connection is down, and all is as it was.
    desk.update(|this, cx| {
        let down = Event::Status(ConnectionStatus::Disconnected("gone".into()));
        receive(this, down, cx);
    });
    view.read_with(desk.cx, |view, _| {
        assert!(view.stopping() && view.responding(&approval));
    });
    desk.reconnect();
    view.read_with(desk.cx, |view, _| {
        assert!(!view.stopping() && !view.responding(&approval));
    });
    assert_eq!(desk.failure(&view).as_deref(), Some(REFUSED));
    let draft = ("Half a thought".to_owned(), files(&["shot.png"]));
    assert_eq!(desk.shows(&view), draft);

    // An edit goes with the queue it was of, and its text stays.
    desk.hears("a", [snapshot("a", &told)]);
    desk.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.begin_queued_edit(RunId("queued".into()), window, cx)
        });
    });
    desk.type_in(&view, "One more");
    desk.reconnect();
    let kept = ("One more\n\nHalf a thought".to_owned(), draft.1);
    assert_eq!(desk.shows(&view), kept);
}

#[test]
fn a_rewind_is_of_the_thread_that_the_user_was_asked_about() {
    run("streams::rewind_in_scratch");
}

// Another thread opened while the dialog did, and went back in its place.
#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn rewind_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let mut open = |thread: &str| {
        desk.update(|this, cx| this.select(Some(id(thread)), cx));
        let mut told = snapshot(thread, &Told::default());
        told["projection"]["checkpoints"] = json!([{
            "id": "start", "scopeId": "scope", "runId": null, "ordinalWithinScope": 0,
            "status": "ready", "files": [],
        }]);
        desk.hears(thread, [told]);
        let asked = Rewind {
            thread: id("a"),
            turn_count: 0,
            text: "Go".into(),
        };
        view.update(desk.cx, |view, cx| view.rewind(asked, false, cx));
        desk.cx.run_until_parked();
        let sent = (desk.sent)().into_iter();
        let rewound = sent.filter_map(|sent| match sent {
            RecordedSaid::Dispatch {
                command: Command::CheckpointRollback { thread_id, .. },
                ..
            } => Some(thread_id),
            _ => None,
        });
        (rewound.collect::<Vec<_>>(), desk.shows(&view).0)
    };
    assert_eq!(open("b"), (Vec::new(), String::new()));
    assert_eq!(open("a"), (vec![id("a")], "Go".to_owned()));
}
