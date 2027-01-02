//! Where a message is once it was sent, and once it did not go.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::Paste;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{ClipboardEntry, ClipboardItem, ExternalPaths, Image, ImageFormat};
use tern_composer::composer_attachments::ComposerAttachments;
use tern_composer::dispatch::FollowUp;
use tern_protocol::command::{DeliveryIntent, DispatchMode};
use tern_protocol::shell::ShellStreamItem;
use tern_providers_interface::provider_status::CLAUDE_SDK_MISSING;

use super::*;
use crate::state::ClaudeSetupChange;
use crate::state::TalkChange;

/// A composer the user sends from.
type Place = (&'static str, fn(&mut Scene<'_>) -> Entity<PaneView>);

const THREAD: Place = ("a thread", |desk| {
    desk.update(|this, cx| this.select(Some(id("a")), cx));
    desk.main()
});
const NEW_THREAD: Place = ("a new thread", |desk| {
    desk.update(|this, cx| this.new_thread(ProjectId("project".into()), cx));
    desk.main()
});
const SUBAGENT: Place = ("a subagent", |desk| {
    desk.update(|this, cx| {
        this.select(Some(id("a")), cx);
        this.open_subagent_tab(id("child"), cx);
    });
    desk.beside()
});
const NEW_SUBAGENT: Place = ("a new subagent", |desk| {
    let workspace = desk.workspace.clone();
    desk.cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            this.open_new_subagent_tab(window, cx);
        });
    });
    desk.beside()
});

/// What the user does while the message is on its way.
type Leave = (&'static str, fn(&mut Workspace, &mut Context<Workspace>));

const LEAVES: [Leave; 4] = [
    ("stays", |_, _| {}),
    ("goes to another thread", |this, cx| {
        this.select(Some(id("b")), cx)
    }),
    ("goes to another server", |this, cx| {
        this.switch_to(&server(OTHER), cx)
    }),
    ("deletes the thread", |this, cx| {
        this.change_shell(|shell| shell.threads.retain(|row| row.id != id("a")), cx);
    }),
];

/// As [`desk`], with a subagent of `a` and another server beside.
fn desk_of_two(cx: &mut TestAppContext) -> Scene<'_> {
    let mut desk = desk(cx);
    desk.update(|this, cx| {
        this.change_shell(
            |shell| shell.threads.push(test_support::thread("child")),
            cx,
        );
        this.add_server(&server(OTHER), Backend::unconnected(), Shell::default(), cx);
    });
    desk
}

/// Has the server at [`SERVER`] on screen again, with the thread `a`.
fn back(desk: &mut Scene<'_>) {
    desk.update(|this, cx| {
        if !this.servers().is_active(&server(SERVER)) {
            this.switch_to(&server(SERVER), cx);
        }
        this.change_shell(
            |shell| {
                if !shell.threads.iter().any(|row| row.id == id("a")) {
                    shell.threads.push(test_support::thread("a"));
                }
            },
            cx,
        );
    });
}

#[test]
fn a_message_that_was_refused_is_back_where_it_was_typed_with_its_files() {
    run("messages::refused_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn refused_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk_of_two(cx);
    for (place, open) in [THREAD, NEW_THREAD, SUBAGENT, NEW_SUBAGENT] {
        // A subagent starts from its text alone.
        let (names, mine): (&[&str], &[&str]) = match place {
            "a new subagent" => (&[], &[]),
            _ => (&["notes.md", "shot.png"], &["mine.png"]),
        };
        for (leave, leaves) in LEAVES {
            for since in ["", "Typed since"] {
                let case = format!("{place}, {leave}, {since:?}");
                let view = open(&mut desk);
                desk.type_in(&view, "Look at this");
                for name in names {
                    desk.attach(&view, name);
                }
                desk.press(&view, false);
                let said = desk.said_once();
                assert_eq!(said.text, "Look at this", "{case}");
                assert_eq!(said.files, names, "{case}");
                assert_eq!(desk.shows(&view), (String::new(), files(&[])), "{case}");

                desk.type_in(&view, since);
                let expected = if since.is_empty() {
                    ("Look at this".to_owned(), files(names))
                } else {
                    for name in mine {
                        desk.attach(&view, name);
                    }
                    let all = [mine, names].concat();
                    (format!("{since}\n\nLook at this"), files(&all))
                };
                desk.update(leaves);
                // The server may say so twice.
                for _ in 0..2 {
                    desk.refuse_from(&server(SERVER), &said);
                }
                back(&mut desk);
                let view = open(&mut desk);
                assert_eq!(desk.shows(&view), expected, "{case}");
                assert_eq!(desk.said(), [], "nothing goes by itself: {case}");

                // Empty for the next.
                view.update(desk.cx, |view, cx| {
                    drop(view.with_files(cx, |files| files.take()))
                });
                desk.type_in(&view, "");
                desk.update(|this, cx| this.dismiss_error(cx));
            }
        }
    }
}

#[test]
fn a_message_goes_once_however_often_it_is_sent() {
    run("messages::once_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn once_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk_of_two(cx);
    for (place, open) in [THREAD, NEW_THREAD, SUBAGENT, NEW_SUBAGENT] {
        let view = open(&mut desk);
        desk.type_in(&view, "Once");
        // Before anything of the first is taken in.
        desk.cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                for _ in 0..2 {
                    view.send_clicked(Modifiers::default(), cx);
                }
            });
        });
        assert_eq!(desk.said_once().text, "Once", "{place}");
        desk.press(&view, false);
        assert_eq!(desk.said(), [], "{place}");
    }
}

#[test]
fn a_press_that_comes_twice_sends_once_whatever_the_composer_holds() {
    run("messages::twice_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn twice_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk_of_two(cx);
    let twice = |desk: &mut Scene<'_>, view: &Entity<PaneView>, alternate: bool| {
        let modifiers = primary(alternate);
        desk.cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                for _ in 0..2 {
                    view.send_clicked(modifiers, cx);
                }
            });
        });
    };
    // A syllable that is still composed, in each composer.
    for (place, open) in [THREAD, NEW_THREAD, SUBAGENT, NEW_SUBAGENT] {
        let view = open(&mut desk);
        desk.type_in(&view, "한");
        super::composing::compose(&mut desk, &view, "글");
        twice(&mut desk, &view, false);
        assert_eq!(desk.said_once().text, "한글", "{place}");
        assert_eq!(desk.shows(&view).0, "", "{place}");
    }

    // The other key during a run.
    let view = (THREAD.1)(&mut desk);
    let told = Told {
        runs: vec![("run", "running", "Go")],
        ..Told::default()
    };
    desk.hears("a", [snapshot("a", &told)]);
    desk.type_in(&view, "Now");
    twice(&mut desk, &view, true);
    assert_eq!(desk.said_once().text, "Now");

    // What was typed before an edit is back as that is saved, and is not sent with it.
    let queued = snapshot("a", &queue(&[("first", "One")]));
    desk.hears("a", [queued]);
    desk.type_in(&view, "Mine");
    begin_edit(&mut desk, &view, "first");
    desk.type_in(&view, "One, at length");
    twice(&mut desk, &view, false);
    assert_eq!(desk.said(), []);
    assert_eq!(desk.shows(&view).0, "Mine");

    // One side chat starts, whose question goes once.
    desk.type_in(&view, "/side Is it so?");
    twice(&mut desk, &view, false);
    desk.cx.run_until_parked();
    let forks = (desk.sent)().into_iter().filter(|sent| {
        let RecordedSaid::Dispatch { command, .. } = sent else {
            return false;
        };
        matches!(command, Command::ThreadFork { .. })
    });
    assert_eq!(forks.count(), 1);
    assert_eq!(desk.shows(&view).0, "");
    desk.list_side_chat();
    assert_eq!(desk.said_once().text, "Is it so?");
}

#[test]
fn a_message_that_nobody_answers_for_any_more_comes_back_if_its_thread_lacks_it() {
    run("messages::paired_again_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn paired_again_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let mine = ("Hello".to_owned(), files(&["shot.png"]));
    for arrived in [false, true] {
        desk.type_in(&view, "Hello");
        desk.attach(&view, "shot.png");
        desk.press(&view, false);
        let said = desk.said_once();
        // Its connection goes with whoever waited for the answer.
        desk.update(|this, cx| {
            let shell = this.shell().clone();
            let started = (
                Backend::unconnected(),
                tokio::sync::mpsc::unbounded_channel(),
            );
            this.finish_start(server(SERVER), "again".into(), Ok(started), cx);
            this.change_shell(|now| *now = shell, cx);
            this.select(Some(id("a")), cx);
        });
        assert_eq!(desk.shows(&view), (String::new(), files(&[])));
        let empty = snapshot("a", &Told::default());
        let mut whole = snapshot(
            "a",
            &Told {
                runs: vec![("run", "running", "Hello")],
                ..Told::default()
            },
        );
        whole["projection"]["messages"][0]["id"] = json!(said.message.0);
        desk.hears("a", [if arrived { whole.clone() } else { empty }]);
        if arrived {
            assert_eq!(desk.shows(&view), (String::new(), files(&[])));
        } else {
            assert_eq!(desk.shows(&view), mine);
            // The old connection may still have brought it by then. It shows, the text
            // stays, and nothing goes by itself.
            desk.hears("a", [whole]);
            assert_eq!(desk.shows(&view), mine);
            desk.type_in(&view, "");
            view.update(desk.cx, |view, cx| {
                view.with_files(cx, |files| files.take())
            });
        }
        let sent = desk.update(serve);
        desk.sent = sent;
    }
}

#[test]
fn what_a_server_off_screen_did_not_start_comes_back_as_that_lists_its_threads() {
    run("messages::off_screen_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn off_screen_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk_of_two(cx);
    let view = (NEW_THREAD.1)(&mut desk);
    desk.type_in(&view, "Hello");
    desk.attach(&view, "shot.png");
    desk.press(&view, false);
    desk.said_once();
    desk.update(|this, cx| {
        let shell = this.shell().clone();
        this.switch_to(&server(OTHER), cx);
        let started = (
            Backend::unconnected(),
            tokio::sync::mpsc::unbounded_channel(),
        );
        this.finish_start(server(SERVER), "again".into(), Ok(started), cx);
        let rows = [test_support::snapshot(shell), ShellStreamItem::Synchronized];
        for item in rows {
            this.receive(&server(SERVER), Event::Shell(item), cx);
        }
    });
    assert_eq!(desk.shows(&view), (String::new(), files(&[])));
    // Its rows do not come again.
    desk.update(|this, cx| this.switch_to(&server(SERVER), cx));
    let view = (NEW_THREAD.1)(&mut desk);
    let hello = ("Hello".to_owned(), files(&["shot.png"]));
    assert_eq!(desk.shows(&view), hello);
}

#[test]
fn nothing_goes_while_a_file_is_read() {
    run("messages::read_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn read_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.type_in(&view, "With the notes");
    let file = desk.begin_file(&view, "notes.md");
    desk.press(&view, false);
    assert_eq!(desk.said(), []);
    assert_eq!(
        desk.shows(&view),
        ("With the notes".into(), files(&["notes.md"]))
    );

    // It is read to its end where the draft waits.
    desk.update(|this, cx| this.select(Some(id("b")), cx));
    desk.update(|this, cx| {
        let read = TalkChange::FileRead {
            file,
            result: attachments::attach("notes.md", b"# Notes".to_vec()),
            preview: None,
        };
        this.take(Input::Talk(read), cx);
    });
    desk.update(|this, cx| this.select(Some(id("a")), cx));
    desk.press(&view, false);
    let said = desk.said_once();
    assert_eq!(
        (said.text.as_str(), said.files.len()),
        ("With the notes", 1)
    );
}

#[test]
fn what_cannot_go_stays_in_the_composer_and_says_why() {
    run("messages::cannot_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn cannot_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk_of_two(cx);
    // Nothing typed: nothing goes and nothing is said.
    let view = desk.main();
    for alternate in [false, true] {
        for text in ["", " \n"] {
            desk.type_in(&view, text);
            desk.press(&view, alternate);
            assert_eq!(desk.said(), []);
            assert_eq!(desk.failure(&view), None);
        }
    }
    desk.type_in(&view, "");

    let view = (NEW_SUBAGENT.1)(&mut desk);
    desk.type_in(&view, "Read the notes");
    desk.attach(&view, "notes.md");
    desk.press(&view, false);
    assert_eq!(desk.said(), []);
    assert_eq!(
        desk.shows(&view),
        ("Read the notes".into(), files(&["notes.md"]))
    );
    assert!(desk.failure(&view).is_some());

    // A side chat starts none of its own.
    let view = (SUBAGENT.1)(&mut desk);
    desk.type_in(&view, "/side Is it so?");
    desk.press(&view, false);
    assert_eq!(desk.said(), []);
    assert_eq!(desk.shows(&view).0, "/side Is it so?");
    assert!(desk.failure(&view).is_some());
}

#[test]
fn a_message_declines_the_approvals_that_can_be_answered_and_goes_after_them() {
    run("messages::declines_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn declines_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let approvals = vec![("answered", true), ("waits", true), ("late", false)];
    let told = Told {
        runs: vec![("run", "running", "Go")],
        approvals,
        ..Told::default()
    };
    desk.hears("a", [snapshot("a", &told)]);
    let request = |name: &str| RuntimeRequestId(name.into());
    view.update(desk.cx, |view, cx| {
        view.respond(request("answered"), ApprovalDecision::Accept, cx);
        // Pressed again before the server took it.
        view.respond(request("answered"), ApprovalDecision::Decline, cx);
    });
    desk.cx.run_until_parked();
    let answers = (desk.sent)().into_iter().map(|sent| match sent {
        RecordedSaid::Dispatch {
            command:
                Command::RuntimeRequestRespond {
                    request_id,
                    decision,
                    ..
                },
            ..
        } => (request_id, decision),
        other => panic!("only an answer goes, not {other:?}"),
    });
    assert_eq!(
        answers.collect::<Vec<_>>(),
        [(request("answered"), Some(ApprovalDecision::Accept))]
    );

    desk.type_in(&view, "Do this instead");
    desk.press(&view, false);
    assert_eq!(desk.said_once().declines, [request("waits")]);
    view.read_with(desk.cx, |view, cx| {
        assert!(view.responding(&request("waits"), cx));
        assert!(!view.responding(&request("late"), cx));
    });
}

#[test]
fn an_edit_of_a_queued_message_gives_the_draft_back() {
    run("messages::edit_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn edit_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let both = queue(&[("first", "One"), ("second", "Two")]);
    desk.hears("a", [snapshot("a", &both)]);
    let mine = ("Mine".to_owned(), files(&["notes.md"]));
    let edits = |desk: &mut Scene<'_>| {
        let sent = (desk.sent)().into_iter();
        let edits = sent.filter_map(|sent| match sent {
            RecordedSaid::Dispatch {
                command: Command::QueuedRunEdit { run_id, text, .. },
                ..
            } => Some((run_id.0, text)),
            _ => None,
        });
        edits.collect::<Vec<_>>()
    };
    desk.type_in(&view, "Mine");
    desk.attach(&view, "notes.md");

    // From one to the next, and saved.
    begin_edit(&mut desk, &view, "first");
    assert_eq!(desk.shows(&view), ("One".into(), files(&[])));
    begin_edit(&mut desk, &view, "second");
    desk.type_in(&view, "Two, too");
    desk.press(&view, false);
    assert_eq!(
        edits(&mut desk),
        [("second".to_owned(), "Two, too".to_owned())]
    );
    assert_eq!(desk.shows(&view), mine);

    // `/side` is no edit, and stays to be changed.
    begin_edit(&mut desk, &view, "first");
    desk.type_in(&view, "/side Is it so?");
    desk.press(&view, false);
    assert_eq!(edits(&mut desk), []);
    assert_eq!(desk.shows(&view).0, "/side Is it so?");
    assert!(desk.failure(&view).is_some());
    // Another thread takes the draft of this one with it.
    desk.update(|this, cx| this.select(Some(id("b")), cx));
    assert_eq!(desk.shows(&view), (String::new(), files(&[])));
    desk.update(|this, cx| this.select(Some(id("a")), cx));
    assert_eq!(desk.shows(&view), mine);

    // Its run starts: a text that was changed stays over the draft.
    for (changed, expected) in [(None, "Mine"), (Some("One more"), "One more\n\nMine")] {
        desk.hears("a", [snapshot("a", &both)]);
        begin_edit(&mut desk, &view, "first");
        if let Some(text) = changed {
            desk.type_in(&view, text);
        }
        let started = Told {
            runs: vec![("first", "running", "One"), ("second", "queued", "Two")],
            ..Told::default()
        };
        desk.hears("a", [snapshot("a", &started)]);
        assert_eq!(
            desk.shows(&view),
            (expected.to_owned(), files(&["notes.md"]))
        );
    }
    assert_eq!(desk.said(), []);
}

#[test]
fn the_seconds_count_from_the_moment_that_a_message_goes() {
    run("messages::counted_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn counted_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let counts = |desk: &mut Scene<'_>| {
        desk.update(|this, cx| {
            let second = cx.background_executor().now() + std::time::Duration::from_secs(1);
            this.state.wakes().earliest() <= second
        })
    };
    desk.type_in(&view, "Hello");
    assert!(!counts(&mut desk));
    desk.press(&view, false);
    // Nothing else comes for a while where it waits for the Claude Agent SDK.
    assert!(counts(&mut desk));
}

#[test]
fn the_button_that_saves_an_edit_sends_nothing_once_that_is_over() {
    run("messages::over_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn over_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.type_in(&view, "Mine");
    desk.hears("a", [snapshot("a", &queue(&[("first", "One")]))]);
    begin_edit(&mut desk, &view, "first");
    let started = Told {
        runs: vec![("first", "running", "One")],
        ..Told::default()
    };
    desk.hears("a", [snapshot("a", &started)]);
    let composer = view.read_with(desk.cx, |view, _| view.composer().clone());
    composer.update(desk.cx, |composer, cx| composer.save_edit(cx));
    assert_eq!(desk.said(), []);
    assert_eq!(desk.shows(&view).0, "Mine");
}

#[test]
fn a_question_that_its_side_chat_did_not_take_is_in_the_composer_there() {
    run("messages::aside_refused_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn aside_refused_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let (main, beside) = (desk.main(), desk.beside());
    desk.type_in(&main, "/side Is it so?");
    desk.attach(&main, "shot.png");
    desk.press(&main, false);
    let side = desk.list_side_chat();
    let said = desk.said_once();
    assert_eq!(said.thread, side);
    assert_eq!((said.text.as_str(), said.files.len()), ("Is it so?", 1));
    assert_eq!(desk.shows(&beside), (String::new(), files(&[])));
    // What is typed at the thread meanwhile is no matter of it.
    desk.type_in(&main, "Mine");
    desk.refuse(&said);
    let question = ("Is it so?".to_owned(), files(&["shot.png"]));
    assert_eq!(desk.shows(&beside), question);
    assert_eq!(desk.failure(&beside).as_deref(), Some(REFUSED));
    assert_eq!(desk.shows(&main), ("Mine".into(), files(&[])));
    assert_eq!(desk.failure(&main), None);
    // It goes again from there.
    desk.press(&beside, false);
    assert_eq!(desk.said_once().thread, side);
}

#[test]
fn a_message_that_waits_for_the_sdk_goes_once_or_comes_back_however_often_it_is_sent() {
    run("messages::waits_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn waits_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let missing = json!({ "providers": [{
        "instanceId": "codex", "displayName": "Claude", "driver": "claudeAgent",
        "enabled": true, "installed": true, "status": "error", "message": CLAUDE_SDK_MISSING,
        "setup": { "canAuthenticate": true, "canInstall": true }, "models": [],
    }] });
    let missing = serde_json::from_value(missing).unwrap();
    desk.update(|this, cx| receive(this, Event::Config(missing), cx));
    let install = |desk: &mut Scene<'_>, state: Value| {
        let state = serde_json::from_value(state).unwrap();
        let installed = Event::ProviderInstall("codex".into(), state);
        desk.update(|this, cx| receive(this, installed, cx));
    };
    let hello = ("Hello".to_owned(), files(&["shot.png"]));
    for goes in [false, true] {
        install(&mut desk, json!({ "phase": "idle" }));
        desk.type_in(&view, "Hello");
        desk.attach(&view, "shot.png");
        desk.cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                for _ in 0..2 {
                    view.send_clicked(Modifiers::default(), cx);
                }
            });
        });
        desk.press(&view, false);
        assert_eq!(desk.said(), [], "it waits");
        assert_eq!(desk.shows(&view), (String::new(), files(&[])));
        // The question about it is asked once.
        desk.cx.update(|window, cx| {
            assert!(window.has_active_dialog(cx));
            window.close_dialog(cx);
            assert!(!window.has_active_dialog(cx));
        });
        if goes {
            install(
                &mut desk,
                json!({ "phase": "succeeded", "installedVersion": "0.3.321" }),
            );
            let said = desk.said_once();
            assert_eq!((said.text.as_str(), said.files.len()), ("Hello", 1));
            assert_eq!(desk.shows(&view), (String::new(), files(&[])));
        } else {
            desk.update(|this, cx| {
                let declined = ClaudeSetupChange::DeclineSdk(server(SERVER));
                this.take(Input::ClaudeSetup(declined), cx);
            });
            assert_eq!(desk.said(), []);
            assert_eq!(desk.shows(&view), hello);
            assert!(desk.failure(&view).is_some());
            view.update(desk.cx, |view, cx| {
                drop(view.with_files(cx, |files| files.take()))
            });
        }
    }
}

#[test]
fn messages_that_come_back_to_one_composer_are_all_there_in_the_order_they_were_sent() {
    run("messages::all_back_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn all_back_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk_of_two(cx);
    let view = desk.main();
    let all = (
        "One\n\nTwo\n\nThree".to_owned(),
        files(&["a.png", "notes.md", "c.png"]),
    );
    let send_three = |desk: &mut Scene<'_>| {
        ["One", "Two", "Three"]
            .into_iter()
            .zip(["a.png", "notes.md", "c.png"])
            .map(|(text, file)| {
                desk.type_in(&view, text);
                desk.attach(&view, file);
                desk.press(&view, false);
                desk.said_once()
            })
            .collect::<Vec<_>>()
    };
    let empty = |desk: &mut Scene<'_>| {
        view.update(desk.cx, |view, cx| {
            drop(view.with_files(cx, |files| files.take()))
        });
        desk.type_in(&view, "");
    };
    // The composer is there or not, and the first to come back is not the first that was sent.
    for (leave, leaves) in &LEAVES[..3] {
        for order in [[0, 1, 2], [1, 2, 0]] {
            let case = format!("{leave}, {order:?}");
            let sent = send_three(&mut desk);
            desk.update(*leaves);
            for at in order {
                desk.refuse_from(&server(SERVER), &sent[at]);
            }
            back(&mut desk);
            desk.update(|this, cx| this.select(Some(id("a")), cx));
            assert_eq!(desk.shows(&view), all, "{case}");
            // They go as one message, and nothing of them stays behind.
            desk.press(&view, false);
            let said = desk.said_once();
            assert_eq!((said.text, said.files.len()), (all.0.clone(), 3), "{case}");
            assert_eq!(desk.shows(&view), (String::new(), files(&[])), "{case}");
        }
    }

    // One that the user went on with stays as they have it.
    let sent = send_three(&mut desk);
    desk.refuse(&sent[0]);
    desk.type_in(&view, "One, at length");
    desk.refuse(&sent[2]);
    desk.refuse(&sent[1]);
    let text = "One, at length\n\nTwo\n\nThree";
    assert_eq!(desk.shows(&view), (text.into(), all.1.clone()));
    empty(&mut desk);

    // They wait while a queued message is edited, and are below what was typed before.
    desk.hears("a", [snapshot("a", &queue(&[("first", "Queued")]))]);
    let sent = send_three(&mut desk);
    desk.type_in(&view, "Since");
    desk.attach(&view, "mine.md");
    begin_edit(&mut desk, &view, "first");
    for at in [2, 0, 1] {
        desk.refuse(&sent[at]);
        assert_eq!(desk.shows(&view), ("Queued".into(), files(&[])));
    }
    desk.cx
        .update(|_, cx| view.update(cx, |view, cx| view.cancel_queued_edit(cx)));
    let all = (
        format!("Since\n\n{}", all.0),
        files(&["mine.md", "a.png", "notes.md", "c.png"]),
    );
    assert_eq!(desk.shows(&view), all);
    empty(&mut desk);

    // More files than one message takes are all there, and the composer says so.
    let many = |desk: &mut Scene<'_>, text: &str| {
        desk.type_in(&view, text);
        let attach = |files: &mut ComposerAttachments<intake::Preview>| {
            for at in 0..60 {
                let name = format!("{text}-{at}.md");
                let file = files.begin(&name, false).id.clone();
                let read = attachments::attach(&name, name.clone().into());
                files.finish(&file, read, None);
            }
        };
        view.update(desk.cx, |view, cx| view.with_files(cx, attach));
    };
    many(&mut desk, "One");
    desk.press(&view, false);
    let said = desk.said_once();
    many(&mut desk, "Since");
    assert_eq!(desk.attach_error(&view), None);
    desk.refuse(&said);
    assert_eq!(desk.shows(&view).1.len(), 120);
    let says = desk.attach_error(&view).unwrap();
    assert!(says.contains("100"), "{says}");
}

#[test]
fn an_edit_of_a_queued_message_takes_no_files_and_says_so() {
    run("messages::edit_files_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn edit_files_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.hears("a", [snapshot("a", &queue(&[("first", "One")]))]);
    // That of this process alone.
    let path = std::env::current_dir().unwrap().join("shot.png");
    std::fs::write(&path, png()).unwrap();
    let mine = ("Mine".to_owned(), files(&["notes.md"]));
    desk.type_in(&view, "Mine");
    desk.attach(&view, "notes.md");
    let paths = ExternalPaths(vec![path].into());
    let image = Image::from_bytes(ImageFormat::Png, png());
    type Attach<'a> = (&'a str, Box<dyn Fn(&mut Scene<'_>) + 'a>);
    let paste = |item: ClipboardItem| {
        let view = view.clone();
        move |desk: &mut Scene<'_>| {
            // The clipboard of the tests, which is not the computer's.
            desk.cx.write_to_clipboard(item.clone());
            desk.cx.update(|window, cx| {
                view.read(cx).field(cx).focus_handle(cx).focus(window, cx);
            });
            desk.cx.dispatch_action(Paste);
        }
    };
    let ways: [Attach<'_>; 4] = [
        (
            "dropped",
            Box::new(|desk| {
                desk.cx.update(|window, cx| {
                    view.update(cx, |view, cx| {
                        view.drop_files(&paths, window, cx);
                    });
                });
            }),
        ),
        (
            "the button",
            Box::new(|desk| {
                desk.cx.update(|window, cx| window.click("attach", cx));
                assert!(!desk.cx.did_prompt_for_paths(), "it asks for none");
            }),
        ),
        (
            "a copied file",
            Box::new(paste(ClipboardItem {
                entries: vec![ClipboardEntry::ExternalPaths(paths.clone())],
            })),
        ),
        (
            "a copied picture",
            Box::new(paste(ClipboardItem::new_image(&image))),
        ),
    ];
    for (way, attach) in ways {
        begin_edit(&mut desk, &view, "first");
        assert_eq!(desk.shows(&view), ("One".into(), files(&[])), "{way}");
        assert_eq!(desk.attach_error(&view), None, "{way}");
        attach(&mut desk);
        assert_eq!(desk.shows(&view), ("One".into(), files(&[])), "{way}");
        let says = desk.attach_error(&view).expect(way);
        assert!(says.contains("queued message"), "{way}: {says}");
        // Words and mentions go in as they do.
        desk.type_in(&view, "One, see @notes.md ");
        desk.press(&view, false);
        let edited = (desk.sent)().into_iter().any(|sent| {
            matches!(sent, RecordedSaid::Dispatch {
                command: Command::QueuedRunEdit { text, .. }, ..
            } if text == "One, see @notes.md ")
        });
        assert!(edited, "{way}");
        // The composer has what it held before, and takes files again.
        assert_eq!(desk.shows(&view), mine, "{way}");
        assert_eq!(desk.attach_error(&view), None, "{way}");
    }

    // Files that were asked for before it began, and are picked by then.
    desk.cx.update(|window, cx| window.click("attach", cx));
    begin_edit(&mut desk, &view, "first");
    let picked = paths.paths().to_vec();
    desk.cx.simulate_path_prompt_response(|_| Some(picked));
    desk.cx.run_until_parked();
    assert_eq!(desk.shows(&view), ("One".into(), files(&[])));
    assert!(desk.attach_error(&view).is_some());
    desk.cx
        .update(|_, cx| view.update(cx, |view, cx| view.cancel_queued_edit(cx)));
    assert_eq!(desk.shows(&view), mine);
    desk.attach(&view, "shot.png");
    assert_eq!(desk.shows(&view).1, files(&["notes.md", "shot.png"]));
}

/// How a message goes to a run under way.
type How = (DispatchMode, Option<DeliveryIntent>);

/// The server decides.
const AS_IT_IS: How = (DispatchMode::StartImmediately, Some(DeliveryIntent::Auto));
const STEERS: How = (DispatchMode::StartImmediately, Some(DeliveryIntent::Steer));
const WAITS: How = (DispatchMode::QueueAfterActive, None);

/// How the messages went that were sent since the last call.
fn how(desk: &mut Scene<'_>) -> Vec<How> {
    desk.cx.run_until_parked();
    let sent = (desk.sent)().into_iter();
    let sent = sent.filter_map(|sent| match sent {
        RecordedSaid::Dispatch {
            command:
                Command::MessageDispatch {
                    dispatch_mode,
                    delivery_intent,
                    ..
                },
            ..
        } => Some((dispatch_mode, delivery_intent)),
        _ => None,
    });
    sent.collect()
}

fn follow_up(desk: &mut Scene<'_>, choice: FollowUp) {
    desk.cx
        .update(|_, cx| crate::prefs::set_follow_up(choice, cx));
}

#[test]
fn a_message_meets_the_run_that_is_under_way_as_it_is_sent() {
    run("messages::meets_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn meets_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    // What a provider says of itself decides whether a run can be steered.
    let told = |status: &'static str, steers: bool| {
        let runs = vec![("run", status, "Go")];
        let mut told = snapshot(
            "a",
            &Told {
                runs,
                ..Told::default()
            },
        );
        told["projection"]["providerSessions"] = json!([{
            "id": "session", "status": "ready",
            "capabilities": { "turns": { "supportsActiveSteering": steers } },
        }]);
        told
    };
    for (choice, alternate, steers, goes) in [
        (FollowUp::Steer, false, true, STEERS),
        (FollowUp::Steer, true, true, WAITS),
        (FollowUp::Queue, false, true, WAITS),
        (FollowUp::Queue, true, true, STEERS),
        (FollowUp::Steer, false, false, WAITS),
        (FollowUp::Queue, true, false, WAITS),
    ] {
        follow_up(&mut desk, choice);
        for (status, goes) in [("running", goes), ("completed", AS_IT_IS)] {
            desk.hears("a", [told(status, steers)]);
            desk.type_in(&view, "And then");
            desk.press(&view, alternate);
            let case = format!("{choice:?}, {alternate}, {steers}, {status}");
            assert_eq!(how(&mut desk), [goes], "{case}");
        }
    }

    // A run that begins or ends in the same update as the press counts too.
    follow_up(&mut desk, FollowUp::Steer);
    for (before, after, goes) in [
        ("completed", "running", STEERS),
        ("running", "completed", AS_IT_IS),
    ] {
        desk.hears("a", [told(before, true)]);
        desk.type_in(&view, "And then");
        desk.draw();
        let item = serde_json::from_value(run_updated(1, "run", 1, after)).unwrap();
        desk.cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.send_clicked(primary(false), cx);
            });
            desk.workspace.update(cx, |this, cx| {
                receive(this, Event::Thread(id("a"), item), cx);
            });
        });
        assert_eq!(how(&mut desk), [goes], "{before}, then {after}");
    }
}

/// The commands that sent a queued message since the last call, each with the run it starts
/// and the one it joins.
fn sent_now(desk: &mut Scene<'_>) -> Vec<(String, Option<String>)> {
    desk.cx.run_until_parked();
    let sent = (desk.sent)().into_iter();
    let sent = sent.filter_map(|sent| match sent {
        RecordedSaid::Dispatch {
            command: Command::QueuedRunStart { run_id, .. },
            ..
        } => Some((run_id.0, None)),
        RecordedSaid::Dispatch {
            command:
                Command::QueuedMessagePromoteToSteer {
                    queued_run_id,
                    target_run_id,
                    ..
                },
            ..
        } => Some((queued_run_id.0, Some(target_run_id.0))),
        _ => None,
    });
    sent.collect()
}

#[test]
fn a_queued_message_goes_now_by_its_button_by_the_keys_and_by_the_command() {
    run("messages::now_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn now_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let command = |desk: &mut Scene<'_>| {
        desk.cx.update(|window, cx| {
            view.update(cx, |view, cx| view.focus_composer(window, cx));
        });
        desk.draw();
        desk.cx.dispatch_action(crate::SteerQueued);
        sent_now(desk)
    };
    // Nothing waits.
    desk.hears("a", [snapshot("a", &Told::default())]);
    assert_eq!(command(&mut desk), []);

    for (status, joins) in [
        // A run that starts can be joined before its provider is there.
        ("starting", Some("run")),
        // Nothing is under way, so it starts its own.
        ("completed", None),
    ] {
        let mut told = queue(&[("first", "One"), ("second", "Two")]);
        told.runs[0].1 = status;
        desk.hears("a", [snapshot("a", &told)]);
        let now = |run: &str| vec![(run.to_owned(), joins.map(str::to_owned))];
        view.update(desk.cx, |view, cx| {
            view.send_queued_now(&RunId("second".into()), cx);
        });
        assert_eq!(sent_now(&mut desk), now("second"), "{status}");
        assert_eq!(command(&mut desk), now("first"), "{status}");

        // With nothing typed the keys that would steer send the first of them.
        for (choice, alternate) in [(FollowUp::Queue, true), (FollowUp::Steer, false)] {
            follow_up(&mut desk, choice);
            desk.press(&view, alternate);
            let goes = alternate && status == "starting";
            let case = format!("{status}, {choice:?}, {alternate}");
            let went = if goes { now("first") } else { Vec::new() };
            assert_eq!(sent_now(&mut desk), went, "{case}");
        }
    }
    // One that is not there any more.
    view.update(desk.cx, |view, cx| {
        view.send_queued_now(&RunId("gone".into()), cx);
    });
    assert_eq!(sent_now(&mut desk), []);
}

/// The turn item of a message that the user sent in the thread `a`, with the image `stored`.
fn said_with_image(message: &MessageId) -> Value {
    let image = json!({
        "type": "image", "id": "stored", "name": "shot.png", "mimeType": "image/png",
        "sizeBytes": 1,
    });
    json!({
        "position": 0, "visibility": "local", "sourceThreadId": "a", "sourceItemId": "said",
        "item": {
            "id": "said", "threadId": "a", "ordinal": 0, "status": "completed",
            "type": "user_message", "messageId": message, "inputIntent": "turn_start",
            "text": "Look", "attachments": [image],
        },
    })
}

#[test]
fn a_sent_image_shows_from_the_moment_that_it_goes() {
    run("messages::image_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn image_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.hears("a", [snapshot("a", &Told::default())]);
    desk.type_in(&view, "Look");
    desk.attach(&view, "shot.png");
    desk.press(&view, false);
    let said = desk.said_once();
    let shown = |desk: &mut Scene<'_>| {
        let images = view.read_with(desk.cx, |view, cx| view.images_in_rows(cx));
        let [(id, is_there)] = &images[..] else {
            panic!("the message shows once: {images:?}");
        };
        assert!(is_there);
        id.clone()
    };
    let local = shown(&mut desk);
    assert_ne!(local, "stored");

    // The server has it now. In the frame that shows its copy, its bytes are still to come.
    let mut came = snapshot("a", &Told::default());
    came["projection"]["visibleTurnItems"] = json!([said_with_image(&said.message)]);
    let came = serde_json::from_value(came).unwrap();
    let workspace = desk.workspace.clone();
    workspace.update(desk.cx, |this, cx| {
        receive(this, Event::Thread(id("a"), came), cx);
        this.flush_rows(cx);
        let view = this.stage.conversations.main.read(cx);
        assert_eq!(view.images_in_rows(cx), [("stored".to_owned(), true)]);
    });
    assert_eq!(shown(&mut desk), "stored");
    desk.draw();
    assert_eq!(shown(&mut desk), "stored");
    desk.update(|this, cx| receive(this, Event::AttachmentBytes("stored".into(), Ok(png())), cx));
    assert_eq!(shown(&mut desk), "stored");
}
