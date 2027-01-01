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
fn questions_are_answered_one_after_the_other_with_their_files() {
    run("streams::questions_in_scratch");
}

/// A question by its id, with the names of the files that go with its answer.
type Attached = (String, Vec<String>);

/// The answers that went, with their files.
fn answers(desk: &mut Desk<'_>) -> Vec<(Value, Vec<Attached>)> {
    desk.cx.run_until_parked();
    let sent = (desk.sent)().into_iter();
    let answers = sent.filter_map(|sent| match sent {
        RecordedSaid::Answer { command, files } => {
            let command = serde_json::to_value(command).unwrap();
            Some((command["answers"].clone(), files))
        }
        _ => None,
    });
    answers.collect()
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn questions_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let told = Told {
        runs: vec![("run", "running", "Go")],
        questions: vec![("request", vec![question("first"), question("second")])],
        ..Told::default()
    };
    desk.hears("a", [snapshot("a", &told)]);

    // `/side` goes past the question.
    desk.type_in(&view, "/side Is it so?");
    desk.press(&view, false);
    let side = desk.update(|this, _| this.state.starting_side_chat().cloned());
    assert!(side.is_some());
    assert_eq!(answers(&mut desk), []);

    desk.type_in(&view, "Because");
    desk.attach(&view, "notes.md");
    desk.press(&view, false);
    assert_eq!(desk.shows(&view), (String::new(), files(&[])));
    desk.type_in(&view, "And so");
    desk.attach(&view, "shot.png");
    // Back to the first and on again: each has its own.
    desk.cx.update(|window, cx| {
        view.update(cx, |view, cx| view.previous_question(window, cx));
    });
    assert_eq!(desk.shows(&view), ("Because".into(), files(&["notes.md"])));
    desk.press(&view, false);
    assert_eq!(desk.shows(&view), ("And so".into(), files(&["shot.png"])));
    assert_eq!(answers(&mut desk), []);
    desk.press(&view, false);
    let given = json!({ "first": "Because", "second": "And so" });
    let named = |question: &str, file: &str| (question.to_owned(), vec![file.to_owned()]);
    let attached = vec![named("first", "notes.md"), named("second", "shot.png")];
    assert_eq!(answers(&mut desk), [(given, attached)]);
    assert_eq!(desk.shows(&view), (String::new(), files(&[])));
    // Nothing more goes while the server has not said.
    desk.press(&view, false);
    assert_eq!(answers(&mut desk), []);

    // The answer was refused, so it is back where it was given.
    let refused = Refused::request(Attempt::Action, Some(id("a")));
    desk.update(|this, cx| {
        receive(this, Event::CommandFailed(refused, REFUSED.into()), cx);
    });
    assert_eq!(desk.shows(&view), ("And so".into(), files(&["shot.png"])));
    desk.press(&view, false);
    assert_eq!(answers(&mut desk).len(), 1);
}

#[test]
fn a_single_choice_moves_on_after_a_moment_from_its_own_question_alone() {
    run("streams::choice_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn choice_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let told = |request: &'static str| Told {
        runs: vec![("run", "running", "Go")],
        questions: vec![(request, vec![question("first"), question("second")])],
        ..Told::default()
    };
    let pick = |desk: &mut Desk<'_>, value: &str| {
        desk.cx.update(|window, cx| {
            view.update(cx, |view, cx| view.option_clicked(value.into(), window, cx));
        });
    };
    let wait = |desk: &mut Desk<'_>, millis: u64| {
        let wait = std::time::Duration::from_millis(millis);
        desk.cx.executor().advance_clock(wait);
        desk.draw();
    };
    desk.hears("a", [snapshot("a", &told("one"))]);
    desk.type_in(&view, "Never mind");
    pick(&mut desk, "yes");
    assert_eq!(
        desk.shows(&view).0,
        "",
        "a choice takes the place of the text"
    );
    wait(&mut desk, 200);
    pick(&mut desk, "no");
    wait(&mut desk, 199);
    assert_eq!(answers(&mut desk), []);
    wait(&mut desk, 1);
    let given = json!({ "first": "yes", "second": "no" });
    assert_eq!(answers(&mut desk), [(given, Vec::new())]);

    // Another request took its place meanwhile.
    desk.hears("a", [snapshot("a", &told("two"))]);
    pick(&mut desk, "yes");
    desk.hears("a", [snapshot("a", &told("three"))]);
    desk.type_in(&view, "Mine");
    wait(&mut desk, 200);
    assert_eq!(desk.shows(&view).0, "Mine");
    assert_eq!(answers(&mut desk), []);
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
