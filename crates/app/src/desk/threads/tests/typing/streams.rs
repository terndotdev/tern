//! What of a conversation ends as its stream starts over, and what stays.

use gpui_kit::MouseButton;
use gpui_kit::component::WindowExt as _;
use tern_conversation_view::rewind_dialog::{Chosen, Rewind};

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
    let stopping = |desk: &mut Scene<'_>| view.read_with(desk.cx, |view, cx| view.stopping(cx));
    assert!(stopping(&mut desk));

    // Both in one update of the window.
    desk.hears(
        "a",
        [
            run_updated(1, "run", 1, "interrupted"),
            run_updated(2, "next", 2, "running"),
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
    view.read_with(desk.cx, |view, cx| {
        assert!(view.stopping(cx) && view.responding(&approval, cx));
    });
    desk.reconnect();
    view.read_with(desk.cx, |view, cx| {
        assert!(!view.stopping(cx) && !view.responding(&approval, cx));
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
        let conversation = view.read_with(desk.cx, |view, _| view.conversation().clone());
        let chosen = Chosen {
            rewind: asked,
            restore_files: false,
        };
        conversation.update_in(desk.cx, |this, window, cx| this.rewind(chosen, window, cx));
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

#[test]
fn the_menu_of_a_message_is_about_the_thread_that_it_was_opened_in() {
    run("streams::menu_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn menu_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let told = |thread: &str| {
        let mut told = snapshot(thread, &Told::default());
        told["projection"]["checkpoints"] = json!([{
            "id": "start", "scopeId": "scope", "runId": null, "ordinalWithinScope": 0,
            "status": "ready", "files": [],
        }]);
        told["projection"]["runs"] = json!([run_of("run", 1, "completed")]);
        // The provider can go back to where it began.
        told["projection"]["thread"] = json!({
            "id": thread, "activeProviderThreadId": "provider",
            "modelSelection": { "instanceId": "codex", "model": "fake-model" },
        });
        told["projection"]["providerThreads"] = json!([{
            "id": "provider", "providerSessionId": "session", "providerInstanceId": "codex",
        }]);
        told["projection"]["visibleTurnItems"] = json!([{
            "position": 0, "visibility": "local", "sourceThreadId": thread,
            "sourceItemId": "said",
            "item": {
                "id": "said", "threadId": thread, "ordinal": 0, "status": "completed",
                "runId": "run", "type": "user_message", "messageId": "said",
                "inputIntent": "turn_start", "text": "Go", "attachments": [],
            },
        }]);
        told
    };
    let mut asks = |goes: Option<&str>| {
        desk.update(|this, cx| this.select(Some(id("a")), cx));
        desk.hears("a", [told("a")]);
        desk.draw();
        let row = view.read_with(desk.cx, |view, cx| {
            view.scroller(cx).read(cx).item_bounds(0)
        });
        let at = row.expect("the message is laid out").center();
        desk.cx
            .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        desk.cx
            .simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        desk.draw();
        if let Some(thread) = goes {
            desk.update(|this, cx| this.select(Some(id(thread)), cx));
            desk.hears(thread, [told(thread)]);
            desk.draw();
        }
        desk.cx.simulate_keystrokes("down down enter");
        desk.draw();
        desk.cx.update(|window, cx| {
            let asks = window.has_active_dialog(cx);
            window.close_all_dialogs(cx);
            asks
        })
    };
    assert!(asks(None));
    assert!(!asks(Some("b")));
}
