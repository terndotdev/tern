//! What becomes of a character that an input method still composes as the composer lets go of
//! its text or gets another.

use gpui_kit::component::input::{Enter, Redo, TextareaState, Undo};
use gpui_kit::{Context, Window};

use super::*;
use crate::prefs;
use crate::state::TalkChange;

/// Does what an input method asks of the field of `view`.
fn field<R>(
    desk: &mut Desk<'_>,
    view: &Entity<ThreadView>,
    ask: impl FnOnce(&mut TextareaState, &mut Window, &mut Context<TextareaState>) -> R,
) -> R {
    let asked = desk.cx.update(|window, cx| {
        let field = view.read(cx).field(cx);
        field.update(cx, |field, cx| ask(field, window, cx))
    });
    desk.cx.run_until_parked();
    asked
}

/// Has an input method compose `text` after what `view` holds.
pub(super) fn compose(desk: &mut Desk<'_>, view: &Entity<ThreadView>, text: &str) {
    desk.draw();
    desk.cx.update(|window, cx| {
        let field = view.read(cx).field(cx);
        field.focus_handle(cx).focus(window, cx);
        field.update(cx, |field, cx| {
            let end = field.value().len();
            field.set_selected_range(end..end, cx);
            field.replace_and_mark_text_in_range(None, text, None, window, cx);
        });
    });
    desk.cx.run_until_parked();
}

/// Whether anything is marked in `view` as being composed.
pub(super) fn composes(desk: &mut Desk<'_>, view: &Entity<ThreadView>) -> bool {
    field(desk, view, |field, window, cx| {
        field.marked_text_range(window, cx).is_some()
    })
}

#[test]
fn a_syllable_stays_with_the_text_it_was_typed_in() {
    run("composing::syllable_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn syllable_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();

    // To another thread and back.
    desk.type_in(&view, "한");
    compose(&mut desk, &view, "글");
    desk.update(|this, cx| this.select(Some(id("b")), cx));
    assert_eq!(desk.shows(&view).0, "");
    assert!(!composes(&mut desk, &view));
    compose(&mut desk, &view, "나");
    desk.update(|this, cx| this.select(Some(id("a")), cx));
    assert_eq!(desk.shows(&view).0, "한글");
    assert!(!composes(&mut desk, &view));
    desk.update(|this, cx| this.select(Some(id("b")), cx));
    assert_eq!(desk.shows(&view).0, "나");
    desk.type_in(&view, "");
    desk.update(|this, cx| this.select(Some(id("a")), cx));

    // Sent by a click, and by the key.
    for key in [false, true] {
        desk.type_in(&view, "한");
        compose(&mut desk, &view, "글");
        if key {
            desk.cx.dispatch_action(Enter {
                secondary: false,
                shift: false,
            });
        } else {
            desk.press(&view, false);
        }
        let said = desk.said_once();
        assert_eq!(said.text, "한글", "by the key: {key}");
        assert_eq!(desk.shows(&view).0, "");
        assert!(!composes(&mut desk, &view));

        // What is composed as it comes back goes on as it was, and has it below once it is
        // done.
        compose(&mut desk, &view, "다");
        desk.refuse(&said);
        assert!(composes(&mut desk, &view));
        assert_eq!(desk.shows(&view).0, "다");
        field(&mut desk, &view, |field, window, cx| {
            field.replace_and_mark_text_in_range(None, "달", None, window, cx);
        });
        assert_eq!(desk.shows(&view).0, "달");
        field(&mut desk, &view, |field, window, cx| {
            field.replace_text_in_range(None, "달", window, cx);
        });
        assert_eq!(desk.shows(&view).0, "달\n\n한글");
        // The next one goes where the user was.
        field(&mut desk, &view, |field, window, cx| {
            field.replace_and_mark_text_in_range(None, "빛", None, window, cx);
        });
        assert_eq!(desk.shows(&view).0, "달빛\n\n한글");
        field(&mut desk, &view, |field, window, cx| {
            field.unmark_text(window, cx);
        });
    }

    // Nor is it held up where what was composed is taken away.
    desk.type_in(&view, "한글");
    desk.press(&view, false);
    let said = desk.said_once();
    compose(&mut desk, &view, "다");
    desk.refuse(&said);
    field(&mut desk, &view, |field, window, cx| {
        field.replace_and_mark_text_in_range(None, "", None, window, cx);
        field.unmark_text(window, cx);
    });
    assert_eq!(desk.shows(&view).0, "한글");
}

#[test]
fn a_syllable_goes_with_the_question_of_a_side_chat() {
    run("composing::aside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn aside_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    for key in [false, true] {
        desk.type_in(&view, "/side 정");
        compose(&mut desk, &view, "말");
        if key {
            desk.cx.dispatch_action(Enter {
                secondary: false,
                shift: false,
            });
        } else {
            desk.press(&view, false);
        }
        assert_eq!(desk.shows(&view).0, "", "by the key: {key}");
        assert!(!composes(&mut desk, &view));
        let side = desk.list_side_chat();
        let said = desk.said_once();
        assert_eq!((said.thread, said.text.as_str()), (side, "정말"));
    }
}

/// Where the caret of `view` is, in the text that it shows, and what is marked there.
fn caret(desk: &mut Desk<'_>, view: &Entity<ThreadView>) -> (String, usize, Option<String>) {
    let text = desk.shows(view).0;
    field(desk, view, |field, window, cx| {
        let marked = field.marked_text_range(window, cx);
        let marked = marked.and_then(|range| field.text_for_range(range, &mut None, window, cx));
        (text, field.cursor(), marked)
    })
}

/// What happens beside an input method at work.
type Meanwhile = (&'static str, fn(&mut Desk<'_>));

const MEANWHILE: [Meanwhile; 9] = [
    ("a queued message starts", |desk| {
        desk.hears("a", [run_updated(2, "first", 2, "running")]);
    }),
    ("the run ends", |desk| {
        desk.hears("a", [run_updated(3, "run", 1, "completed")]);
    }),
    ("an approval waits", |desk| {
        let told = Told {
            approvals: vec![("approval", true)],
            ..queue(&[])
        };
        desk.hears("a", [snapshot("a", &told)]);
    }),
    ("the connection comes back", |desk| {
        desk.reconnect();
        desk.hears("a", [snapshot("a", &queue(&[]))]);
    }),
    ("the language is another", |desk| {
        desk.cx
            .update(|_, cx| prefs::set_language(prefs::Language::Korean, cx));
        desk.draw();
    }),
    ("a subagent opens beside it", |desk| {
        desk.update(|this, cx| {
            this.change_shell(
                |shell| shell.threads.push(test_support::thread("child")),
                cx,
            );
            this.open_subagent_tab(id("child"), cx);
        });
    }),
    ("the provider cannot run", |desk| {
        desk.update(|this, cx| {
            let mut providers = this.providers().to_vec();
            providers[0].status = tern_protocol::server::ProviderStatus::Error;
            receive(this, Event::Providers(providers), cx);
        });
    }),
    ("a question waits", |desk| {
        let told = Told {
            questions: vec![("request", vec![question("first")])],
            ..queue(&[])
        };
        desk.hears("a", [snapshot("a", &told)]);
    }),
    ("the question is over", |desk| {
        desk.hears("a", [snapshot("a", &queue(&[]))]);
    }),
];

#[test]
fn what_is_composed_goes_on_whatever_happens_beside_it() {
    run("composing::beside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn beside_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.hears("a", [snapshot("a", &queue(&[("first", "One")]))]);
    desk.type_in(&view, "한 줄");
    compose(&mut desk, &view, "글");
    let text = "한 줄글";
    let composed = (text.to_owned(), text.len(), Some("글".to_owned()));
    assert_eq!(caret(&mut desk, &view), composed);
    for (name, happens) in MEANWHILE {
        happens(&mut desk);
        assert_eq!(caret(&mut desk, &view), composed, "{name}");
    }
}

#[test]
fn to_another_thread_and_back_at_once_keeps_what_was_typed() {
    run("composing::at_once_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn at_once_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    for composed in [false, true] {
        desk.type_in(&view, "한 줄");
        desk.attach(&view, "shot.png");
        if composed {
            compose(&mut desk, &view, "글");
        }
        let before = desk.shows(&view);
        desk.update(|this, cx| {
            this.select(Some(id("b")), cx);
            this.select(Some(id("a")), cx);
        });
        assert_eq!(desk.shows(&view), before, "composed: {composed}");
        assert!(!composes(&mut desk, &view));
        view.update(desk.cx, |view, cx| {
            view.with_files(cx, |files| files.take())
        });
    }
}

#[test]
fn undo_takes_back_what_was_typed_since_the_user_came() {
    run("composing::undo_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn undo_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let add = |desk: &mut Desk<'_>, text: &str| {
        field(desk, &view, |field, window, cx| {
            field.focus(window, cx);
            let end = field.value().len();
            field.set_selected_range(end..end, cx);
            field.insert(text.to_owned(), window, cx);
        });
    };
    let undone = |desk: &mut Desk<'_>| {
        desk.cx.dispatch_action(Undo);
        desk.shows(&view).0
    };
    let (first, both) = ("한 줄", "한 줄과 더");
    add(&mut desk, first);
    add(&mut desk, "과 더");
    for (name, happens) in MEANWHILE {
        happens(&mut desk);
        assert_eq!(undone(&mut desk), first, "{name}");
        desk.cx.dispatch_action(Redo);
        assert_eq!(desk.shows(&view).0, both, "{name}");
    }
    // What the composer held as it came to a thread is the first that it knows of there.
    desk.update(|this, cx| this.select(Some(id("b")), cx));
    add(&mut desk, "다른 글");
    desk.update(|this, cx| this.select(Some(id("a")), cx));
    assert_eq!(undone(&mut desk), both);
    add(&mut desk, "!");
    for _ in 0..2 {
        assert_eq!(undone(&mut desk), both);
    }
}

/// Has the user go to `thread` and, before anything is drawn there, the input method end what
/// it composed.
fn goes_as_it_ends(desk: &mut Desk<'_>, view: &Entity<ThreadView>, thread: &str) {
    let workspace = desk.workspace.clone();
    desk.cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.select(Some(id(thread)), cx));
        let field = view.read(cx).field(cx);
        field.update(cx, |field, cx| {
            field.replace_text_in_range(None, "글", window, cx);
        });
    });
    desk.cx.run_until_parked();
}

#[test]
fn a_thread_keeps_its_files_and_its_answer_as_the_user_comes_to_it_while_composing() {
    run("composing::comes_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn comes_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.update(|this, cx| this.select(Some(id("b")), cx));
    let chip = view.update(desk.cx, |view, cx| {
        view.with_files(cx, |files| {
            let file = files.begin("shot.png", true);
            let (file, chip) = (file.id.clone(), file.chip());
            let read = attachments::attach("shot.png", png());
            files.finish(&file, read, intake::preview(&png()));
            chip
        })
    });
    desk.type_in(&view, &format!("See {chip}"));
    let there = desk.shows(&view);
    assert_eq!(there.1, files(&["shot.png"]));

    desk.update(|this, cx| this.select(Some(id("a")), cx));
    compose(&mut desk, &view, "글");
    goes_as_it_ends(&mut desk, &view, "b");
    assert_eq!(desk.shows(&view), there);
    desk.type_in(&view, "See");
    assert_eq!(
        desk.shows(&view).1,
        files(&[]),
        "the file goes with its chip"
    );
    desk.type_in(&view, &there.0);
    assert_eq!(desk.shows(&view), there);
    desk.press(&view, false);
    assert_eq!(desk.said_once().files, ["shot.png"]);

    // What is typed is the answer where a question waits.
    let asks = Told {
        runs: vec![("run", "running", "Go")],
        questions: vec![("request", vec![question("first")])],
        ..Told::default()
    };
    let workspace = desk.workspace.clone();
    let answers = |desk: &mut Desk<'_>| {
        workspace.read_with(desk.cx, |this, _| {
            let shown = this.talk_shown(Pane::Main).question.unwrap();
            shown.draft.and_then(|draft| draft.custom)
        })
    };
    desk.hears("b", [snapshot("b", &asks)]);
    desk.type_in(&view, "Because");
    assert_eq!(answers(&mut desk).as_deref(), Some("Because"));
    desk.update(|this, cx| this.select(Some(id("a")), cx));
    desk.type_in(&view, "Mine");
    compose(&mut desk, &view, "글");
    let snapshot_of_b = serde_json::from_value(snapshot("b", &asks)).unwrap();
    desk.cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("b")), cx);
            receive(this, Event::Thread(id("b"), snapshot_of_b), cx);
            this.flush_rows(cx);
            this.show(cx);
        });
        let field = view.read(cx).field(cx);
        field.update(cx, |field, cx| {
            field.replace_text_in_range(None, "글", window, cx);
        });
    });
    desk.cx.run_until_parked();
    assert_eq!(desk.shows(&view).0, "Because");
    let answer = answers(&mut desk);
    assert!(answer.is_none_or(|answer| answer == "Because"));
    // From then on it goes by what is typed there.
    desk.type_in(&view, "Because of it");
    assert_eq!(answers(&mut desk).as_deref(), Some("Because of it"));
}

#[test]
fn what_is_composed_goes_on_as_the_edit_of_a_queued_message_ends() {
    run("composing::edits_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn edits_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let both = queue(&[("first", "One"), ("second", "Two")]);
    desk.hears("a", [snapshot("a", &both)]);
    let composed = |text: &str| (text.to_owned(), text.len(), Some("글".to_owned()));
    let ends = |desk: &mut Desk<'_>| {
        field(desk, &view, |field, window, cx| {
            field.unmark_text(window, cx);
        });
    };

    // The server refuses the edit while the next message is written. It is above that once
    // nothing is composed, and the caret is where it was.
    begin_edit(&mut desk, &view, "first");
    desk.type_in(&view, "One, at length");
    desk.press(&view, false);
    desk.type_in(&view, "다음 ");
    compose(&mut desk, &view, "글");
    let sent = (desk.sent)();
    let Some(RecordedSaid::Dispatch { command, .. }) = sent.last() else {
        panic!("the edit goes: {sent:?}");
    };
    let refused = Event::CommandFailed(Refused::of(command), REFUSED.into());
    desk.update(|this, cx| this.receive(&server(SERVER), refused, cx));
    assert_eq!(caret(&mut desk, &view), composed("다음 글"));
    ends(&mut desk);
    let all = "One, at length\n\n다음 글";
    assert_eq!(caret(&mut desk, &view), (all.to_owned(), all.len(), None));
    desk.cx.dispatch_action(Undo);
    assert_eq!(desk.shows(&view).0, "다음 글");

    // The run of the message starts while it is edited. What was there before is below it then,
    // with its files.
    desk.type_in(&view, "Mine");
    desk.attach(&view, "notes.md");
    let long = desk.begin_file(&view, "long.md");
    begin_edit(&mut desk, &view, "second");
    desk.type_in(&view, "Two, 더 ");
    compose(&mut desk, &view, "글");
    desk.hears("a", [run_updated(2, "second", 2, "running")]);
    assert_eq!(caret(&mut desk, &view), composed("Two, 더 글"));
    // One of them is read to its end only now.
    let read = TalkChange::FileRead {
        file: long,
        result: attachments::attach("long.md", b"# Long".to_vec()),
        preview: None,
    };
    desk.update(|this, cx| this.take(Input::Talk(read), cx));
    ends(&mut desk);
    let changed = "Two, 더 글";
    let all = format!("{changed}\n\nMine");
    assert_eq!(caret(&mut desk, &view), (all.clone(), changed.len(), None));
    assert_eq!(desk.shows(&view).1, files(&["notes.md", "long.md"]));
    desk.press(&view, false);
    let said = desk.said_once();
    assert_eq!(
        (said.text, said.files),
        (all, vec!["notes.md".into(), "long.md".into()])
    );
}
