//! Answers to the questions and approvals that the provider waits on: each goes once, whole,
//! and to what it was given for.

use gpui_kit::component::input::Enter;
use jiff::{Timestamp, ToSpan as _};
use tern_protocol::shell::ShellThreadStatus;

use super::composing::{compose, composes};
use super::*;
use crate::state::SubagentChange;

#[test]
fn questions_are_answered_one_after_the_other_with_their_files() {
    run("answers::questions_in_scratch");
}

/// A question by its id, with the names of the files that go with its answer.
type Attached = (String, Vec<String>);

/// The answers that went, with their files.
fn answers(desk: &mut Scene<'_>) -> Vec<(Value, Vec<Attached>)> {
    let sent = sent_answers(desk).into_iter();
    sent.map(|(command, files)| (given(&command), files))
        .collect()
}

/// The commands that answer, with the files of each question.
fn sent_answers(desk: &mut Scene<'_>) -> Vec<(Command, Vec<Attached>)> {
    desk.cx.run_until_parked();
    let sent = (desk.sent)().into_iter();
    let answers = sent.filter_map(|sent| match sent {
        RecordedSaid::Answer { command, files } => Some((command, files)),
        RecordedSaid::Dispatch { .. } | RecordedSaid::Launch { .. } => None,
    });
    answers.collect()
}

/// What `command` answers to each question.
fn given(command: &Command) -> Value {
    serde_json::to_value(command).unwrap()["answers"].clone()
}

/// The thread `a` as it waits for the answers to these questions.
fn asks(names: &[&str]) -> Told {
    let questions = names.iter().map(|name| question(name)).collect();
    Told {
        runs: vec![("run", "running", "Go")],
        questions: vec![("request", questions)],
        ..Told::default()
    }
}

/// Presses the button back to the question before.
fn go_back(desk: &mut Scene<'_>, view: &Entity<PaneView>) {
    desk.cx.update(|window, cx| {
        view.update(cx, |view, cx| view.previous_question(window, cx));
    });
}

/// Chooses an option of the question shown.
fn pick(desk: &mut Scene<'_>, view: &Entity<PaneView>, value: &str) {
    desk.cx.update(|window, cx| {
        view.update(cx, |view, cx| view.option_clicked(value.into(), window, cx));
    });
}

/// Has the server refuse `command`.
fn refuse(desk: &mut Scene<'_>, command: &Command) {
    let refused = Event::CommandFailed(Refused::of(command), REFUSED.into());
    desk.update(|this, cx| receive(this, refused, cx));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn questions_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.hears("a", [snapshot("a", &asks(&["first", "second"]))]);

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
    go_back(&mut desk, &view);
    assert_eq!(desk.shows(&view), ("Because".into(), files(&["notes.md"])));
    desk.press(&view, false);
    assert_eq!(desk.shows(&view), ("And so".into(), files(&["shot.png"])));
    assert_eq!(answers(&mut desk), []);
    desk.press(&view, false);
    let sent = sent_answers(&mut desk);
    let [(answer, attached)] = &sent[..] else {
        panic!("the answers go once: {sent:?}");
    };
    assert_eq!(
        given(answer),
        json!({ "first": "Because", "second": "And so" })
    );
    let named = |question: &str, file: &str| (question.to_owned(), vec![file.to_owned()]);
    assert_eq!(
        *attached,
        [named("first", "notes.md"), named("second", "shot.png")]
    );
    assert_eq!(desk.shows(&view), (String::new(), files(&[])));
    // Nothing more goes while the server has not said.
    desk.press(&view, false);
    assert_eq!(answers(&mut desk), []);

    // The answer was refused, so it is back where it was given.
    refuse(&mut desk, answer);
    assert_eq!(desk.shows(&view), ("And so".into(), files(&["shot.png"])));
    desk.press(&view, false);
    assert_eq!(answers(&mut desk).len(), 1);
}

#[test]
fn a_message_that_comes_back_is_no_part_of_an_answer() {
    run("answers::back_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn back_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let none = || (String::new(), files(&[]));
    let back = || ("Look at this".to_owned(), files(&["shot.png"]));
    let over = Told {
        runs: vec![("run", "running", "Go")],
        ..Told::default()
    };
    for typed in [true, false] {
        for withdrawn in [false, true] {
            let case = format!("typed: {typed}, withdrawn: {withdrawn}");
            desk.hears("a", [snapshot("a", &over)]);
            desk.type_in(&view, "Look at this");
            desk.attach(&view, "shot.png");
            desk.press(&view, false);
            let said = desk.said_once();
            desk.hears("a", [snapshot("a", &asks(&["first"]))]);
            if typed {
                desk.type_in(&view, "Because");
            }
            desk.refuse(&said);
            let answer = if typed { "Because" } else { "" };
            assert_eq!(desk.shows(&view), (answer.into(), files(&[])), "{case}");
            assert_eq!(desk.failure(&view).as_deref(), Some(REFUSED), "{case}");
            if !withdrawn {
                if !typed {
                    pick(&mut desk, &view, "yes");
                }
                desk.press(&view, false);
                let given = sent_answers(&mut desk);
                let [(command, attached)] = &given[..] else {
                    panic!("one answer goes: {case}");
                };
                let answer = if typed { "Because" } else { "yes" };
                let of = serde_json::to_value(command).unwrap()["answers"].clone();
                assert_eq!(of, json!({ "first": answer }), "{case}");
                assert_eq!(*attached, [], "{case}");
                assert_eq!(desk.shows(&view), none(), "{case}");
                // The answer is back first, and its question waits again.
                refuse(&mut desk, command);
                let holds = if typed { "Because" } else { "" };
                assert_eq!(desk.shows(&view).0, holds, "{case}");
                desk.press(&view, false);
                assert_eq!(answers(&mut desk).len(), 1, "{case}");
                assert_eq!(desk.shows(&view), none(), "{case}");
            }
            desk.hears("a", [snapshot("a", &over)]);
            let all = if typed && withdrawn {
                (format!("Because\n\n{}", back().0), back().1)
            } else {
                back()
            };
            assert_eq!(desk.shows(&view), all, "{case}");
            view.update(desk.cx, |view, cx| {
                drop(view.with_files(cx, |files| files.take()))
            });
            desk.type_in(&view, "");
        }
    }
}

#[test]
fn a_single_choice_moves_on_after_a_moment_from_its_own_question_alone() {
    run("answers::choice_in_scratch");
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
    let wait = |desk: &mut Scene<'_>, millis: u64| {
        let wait = std::time::Duration::from_millis(millis);
        desk.cx.executor().advance_clock(wait);
        desk.draw();
    };
    desk.hears("a", [snapshot("a", &told("one"))]);
    desk.type_in(&view, "Never mind");
    pick(&mut desk, &view, "yes");
    assert_eq!(
        desk.shows(&view).0,
        "",
        "a choice takes the place of the text"
    );
    wait(&mut desk, 200);
    pick(&mut desk, &view, "no");
    wait(&mut desk, 199);
    assert_eq!(answers(&mut desk), []);
    wait(&mut desk, 1);
    let given = json!({ "first": "yes", "second": "no" });
    assert_eq!(answers(&mut desk), [(given, Vec::new())]);

    // Another request took its place meanwhile.
    desk.hears("a", [snapshot("a", &told("two"))]);
    pick(&mut desk, &view, "yes");
    desk.hears("a", [snapshot("a", &told("three"))]);
    desk.type_in(&view, "Mine");
    wait(&mut desk, 200);
    assert_eq!(desk.shows(&view).0, "Mine");
    assert_eq!(answers(&mut desk), []);
}

/// What the user does to leave a question.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Leave {
    Next,
    Enter,
    Previous,
    Pick,
}

#[test]
fn a_syllable_still_composed_is_in_the_answer_however_the_question_is_left() {
    run("answers::syllable_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn syllable_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    for leave in [Leave::Next, Leave::Enter, Leave::Previous, Leave::Pick] {
        desk.hears("a", [snapshot("a", &asks(&["first", "second"]))]);
        desk.type_in(&view, "One");
        desk.press(&view, false);
        desk.type_in(&view, "한");
        compose(&mut desk, &view, "글");
        let second = match leave {
            Leave::Next => {
                desk.press(&view, false);
                "한글"
            }
            Leave::Enter => {
                desk.cx.dispatch_action(Enter {
                    secondary: false,
                    shift: false,
                });
                "한글"
            }
            Leave::Previous => {
                go_back(&mut desk, &view);
                assert_eq!(desk.shows(&view).0, "One");
                assert!(!composes(&mut desk, &view));
                desk.press(&view, false);
                assert_eq!(desk.shows(&view).0, "한글");
                desk.press(&view, false);
                "한글"
            }
            // It takes the place of all that was typed, the syllable too.
            Leave::Pick => {
                pick(&mut desk, &view, "yes");
                assert_eq!(desk.shows(&view).0, "");
                assert!(!composes(&mut desk, &view));
                desk.press(&view, false);
                "yes"
            }
        };
        let answers = answers(&mut desk);
        let given = json!({ "first": "One", "second": second });
        assert_eq!(answers, [(given, Vec::new())], "{leave:?}");
        assert_eq!(desk.shows(&view).0, "");
        assert!(!composes(&mut desk, &view));
        // The next asks anew.
        desk.hears("a", [snapshot("a", &Told::default())]);
    }
}

#[test]
fn an_answer_waits_for_its_files_to_be_read() {
    run("answers::read_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn read_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.hears("a", [snapshot("a", &asks(&["first", "second"]))]);
    desk.type_in(&view, "Because");
    desk.press(&view, false);
    desk.type_in(&view, "See the picture");
    // That of this process alone.
    let path = std::env::current_dir().unwrap().join("shot.png");
    std::fs::write(&path, png()).unwrap();
    desk.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let paths = gpui_kit::ExternalPaths(vec![path].into());
            view.drop_files(&paths, window, cx);
            view.advance_question(window, cx);
        });
        // It is still read as the question before shows.
        view.update(cx, |view, cx| view.previous_question(window, cx));
    });
    desk.cx.run_until_parked();
    assert_eq!(answers(&mut desk), []);
    assert_eq!(desk.shows(&view), ("Because".into(), files(&[])));
    desk.press(&view, false);
    let second = ("See the picture".to_owned(), files(&["shot.png"]));
    assert_eq!(desk.shows(&view), second);
    desk.press(&view, false);
    let given = json!({ "first": "Because", "second": "See the picture" });
    let attached = ("second".to_owned(), vec!["shot.png".to_owned()]);
    assert_eq!(answers(&mut desk), [(given, vec![attached])]);
}

#[test]
fn a_refused_command_enables_only_the_buttons_that_it_was_about() {
    run("answers::refused_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn refused_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let told = Told {
        approvals: vec![("one", true), ("two", true)],
        ..asks(&[])
    };
    desk.hears("a", [snapshot("a", &told)]);
    let request = |name: &str| RuntimeRequestId(name.into());
    let respond = |desk: &mut Scene<'_>, name: &str| {
        view.update(desk.cx, |view, cx| {
            view.respond(request(name), ApprovalDecision::Accept, cx);
        });
        desk.cx.run_until_parked();
        let sent = (desk.sent)().into_iter().map(|sent| match sent {
            RecordedSaid::Dispatch { command, .. } => command,
            other => panic!("only a command goes, not {other:?}"),
        });
        sent.collect::<Vec<_>>()
    };
    let one = respond(&mut desk, "one").remove(0);
    let two = respond(&mut desk, "two").remove(0);
    view.update(desk.cx, |view, cx| view.stop(cx));
    desk.cx.run_until_parked();
    let waits = |desk: &mut Scene<'_>| {
        view.read_with(desk.cx, |view, cx| {
            let responding = ["one", "two"].map(|name| view.responding(&request(name), cx));
            (responding, view.stopping(cx))
        })
    };
    refuse(&mut desk, &tern_core::command::delete_thread(id("a")));
    assert_eq!(waits(&mut desk), ([true, true], true));
    refuse(&mut desk, &two);
    assert_eq!(waits(&mut desk), ([true, false], true));
    (desk.sent)();
    assert!(respond(&mut desk, "one").is_empty(), "its answer went");
    refuse(&mut desk, &one);
    assert_eq!(waits(&mut desk), ([false, false], true));
    assert_eq!(respond(&mut desk, "one").len(), 1);
}

#[test]
fn no_picture_stays_once_nothing_holds_it_though_nothing_is_drawn() {
    run("answers::pictures_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn pictures_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.hears("a", [snapshot("a", &asks(&["first", "second"]))]);
    desk.type_in(&view, "Because");
    desk.attach(&view, "shot.png");
    let held = |desk: &mut Scene<'_>| {
        let workspace = desk.workspace.clone();
        workspace.read_with(desk.cx, |this, _| this.stage.conversations.pictures.count())
    };
    assert_eq!(held(&mut desk), 0, "the composer has it");
    desk.press(&view, false);
    assert_eq!(held(&mut desk), 1);

    // It waits for the user to come back to the question.
    desk.update(|this, cx| this.select(Some(id("b")), cx));
    assert_eq!(held(&mut desk), 1);
    desk.update(|this, cx| this.select(Some(id("a")), cx));

    // As the question is over, in an update after which nothing is drawn: a window that is
    // covered or minimized draws nothing either.
    let over = serde_json::from_value(snapshot("a", &Told::default())).unwrap();
    desk.workspace.update(desk.cx, |this, cx| {
        receive(this, Event::Thread(id("a"), over), cx);
        this.flush_rows(cx);
        this.show(cx);
    });
    assert_eq!(held(&mut desk), 0);
}

#[test]
fn a_connection_that_comes_back_keeps_the_answer_to_a_question_that_waits_still() {
    run("answers::reconnect_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn reconnect_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let both = asks(&["first", "second"]);
    desk.hears("a", [snapshot("a", &both)]);
    desk.type_in(&view, "Because");
    desk.attach(&view, "notes.md");
    desk.press(&view, false);
    desk.type_in(&view, "And");
    desk.reconnect();
    // What is typed until the question shows again is of its answer too.
    desk.type_in(&view, "And so");
    desk.hears("a", [snapshot("a", &both)]);
    go_back(&mut desk, &view);
    assert_eq!(desk.shows(&view), ("Because".into(), files(&["notes.md"])));
    desk.press(&view, false);
    assert_eq!(desk.shows(&view).0, "And so");
    desk.press(&view, false);
    let given = json!({ "first": "Because", "second": "And so" });
    let attached = ("first".to_owned(), vec!["notes.md".to_owned()]);
    let went = [(given, vec![attached])];
    assert_eq!(answers(&mut desk), went);
    assert_eq!(desk.shows(&view), (String::new(), files(&[])));

    // Nobody hears how that went, and the question waits, so it can go again.
    desk.reconnect();
    desk.hears("a", [snapshot("a", &both)]);
    assert_eq!(desk.shows(&view).0, "And so");
    desk.press(&view, false);
    assert_eq!(answers(&mut desk), went);

    // Another question has nothing of it.
    desk.reconnect();
    let other = Told {
        questions: vec![("other", vec![question("first")])],
        ..Told::default()
    };
    desk.hears("a", [snapshot("a", &other)]);
    assert_eq!(desk.shows(&view), (String::new(), files(&[])));
    desk.press(&view, false);
    assert_eq!(answers(&mut desk), []);
}

#[test]
fn an_answer_stays_one_while_the_user_is_in_another_thread() {
    run("answers::elsewhere_in_scratch");
}

/// Has the conversation of `view` show another thread and then its own again, which the server
/// sends as `told` says.
fn leaves_and_comes_back(desk: &mut Scene<'_>, view: &Entity<PaneView>, told: &Told) {
    if *view == desk.main() {
        desk.update(|this, cx| this.select(Some(id("b")), cx));
        desk.draw();
        desk.update(|this, cx| this.select(Some(id("a")), cx));
        desk.hears("a", [snapshot("a", told)]);
    } else {
        desk.update(|this, cx| this.take(Input::Subagents(SubagentChange::OpenNew), cx));
        desk.draw();
        desk.update(|this, cx| this.open_subagent_tab(id("b"), cx));
        desk.hears("b", [snapshot("b", told)]);
    }
    desk.draw();
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn elsewhere_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let both = asks(&["first", "second"]);
    desk.hears("a", [snapshot("a", &both)]);
    desk.update(|this, cx| this.open_subagent_tab(id("b"), cx));
    desk.hears("b", [snapshot("b", &both)]);
    for view in [desk.beside(), desk.main()] {
        // What was typed for the one that shows goes on by itself, and the one before it keeps
        // its text and its files.
        desk.type_in(&view, "Because");
        desk.attach(&view, "notes.md");
        desk.press(&view, false);
        desk.type_in(&view, "And so");
        leaves_and_comes_back(&mut desk, &view, &both);
        assert_eq!(desk.shows(&view), ("And so".into(), files(&[])));
        go_back(&mut desk, &view);
        assert_eq!(desk.shows(&view), ("Because".into(), files(&["notes.md"])));

        // The same with an option picked there instead, and the last one typed.
        pick(&mut desk, &view, "yes");
        desk.press(&view, false);
        assert_eq!(desk.shows(&view).0, "And so");
        leaves_and_comes_back(&mut desk, &view, &both);
        desk.press(&view, false);
        let given = json!({ "first": "yes", "second": "And so" });
        let attached = ("first".to_owned(), vec!["notes.md".to_owned()]);
        assert_eq!(answers(&mut desk), [(given, vec![attached])]);
    }
}

#[test]
fn what_is_left_of_an_answer_answers_no_other_question() {
    run("answers::other_question_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn other_question_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let first = asks(&["first"]);
    desk.hears("a", [snapshot("a", &first)]);
    desk.update(|this, cx| this.open_subagent_tab(id("b"), cx));
    desk.hears("b", [snapshot("b", &first)]);
    let other = Told {
        questions: vec![("other", vec![question("first")])],
        ..Told::default()
    };
    for view in [desk.beside(), desk.main()] {
        desk.type_in(&view, "Because");
        leaves_and_comes_back(&mut desk, &view, &other);
        // The text is there still, and is an answer once the user goes on with it.
        assert_eq!(desk.shows(&view).0, "Because");
        desk.press(&view, false);
        assert_eq!(answers(&mut desk), []);
        desk.type_in(&view, "Because of it");
        desk.press(&view, false);
        let given = json!({ "first": "Because of it" });
        assert_eq!(answers(&mut desk), [(given, vec![])]);
    }
}

#[test]
fn what_was_typed_since_an_answer_was_sent_is_the_answer_as_its_question_waits_still() {
    run("answers::typed_since_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn typed_since_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let asked = asks(&["first"]);
    desk.hears("a", [snapshot("a", &asked)]);
    desk.type_in(&view, "Because");
    desk.press(&view, false);
    assert_eq!(answers(&mut desk).len(), 1);
    desk.reconnect();
    desk.type_in(&view, "On second thought");
    desk.hears("a", [snapshot("a", &asked)]);
    assert_eq!(desk.shows(&view).0, "On second thought");
    desk.press(&view, false);
    let went = json!({ "first": "On second thought" });
    assert_eq!(answers(&mut desk), [(went, vec![])]);
}

#[test]
fn a_digit_picks_an_option_only_where_the_banner_has_the_keys() {
    run("answers::digits_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn digits_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    let mut first = question("first");
    first["multiSelect"] = json!(true);
    let told = Told {
        runs: vec![("run", "running", "Go")],
        questions: vec![("request", vec![first, question("second")])],
        ..Told::default()
    };
    desk.hears("a", [snapshot("a", &told)]);
    desk.draw();
    let picked = |desk: &mut Scene<'_>| {
        desk.draw();
        let shown = desk.update(|this, _| this.talk_shown(Pane::Main).question.unwrap());
        shown.draft.map_or_else(Vec::new, |draft| draft.selected)
    };
    let click = |desk: &mut Scene<'_>, name: &'static str| {
        let at = desk.cx.debug_bounds(name).expect(name).center();
        desk.cx.simulate_click(at, Modifiers::none());
    };

    // The composer takes it as text.
    desk.cx.update(|window, cx| {
        view.update(cx, |view, cx| view.focus_composer(window, cx));
    });
    desk.cx.simulate_input("1");
    assert!(picked(&mut desk).is_empty());
    assert_eq!(desk.shows(&view).0, "1");
    desk.type_in(&view, "");

    // A click on an option gives the banner the keys.
    click(&mut desk, "question-option-0");
    assert_eq!(picked(&mut desk), ["yes"]);
    desk.cx.simulate_keystrokes("2");
    assert_eq!(picked(&mut desk), ["yes", "no"]);
    desk.cx.simulate_keystrokes("3 a ctrl-1");
    assert_eq!(picked(&mut desk), ["yes", "no"]);
    desk.cx.simulate_keystrokes("1");
    assert_eq!(picked(&mut desk), ["no"]);

    // Folded it shows none to pick.
    click(&mut desk, "question-header");
    desk.cx.simulate_keystrokes("1");
    assert_eq!(picked(&mut desk), ["no"]);
    click(&mut desk, "question-header");
    desk.cx.simulate_keystrokes("1");
    assert_eq!(picked(&mut desk), ["no", "yes"]);
}

#[test]
fn the_notice_of_a_usage_limit_resumes_and_snoozes_its_thread() {
    run("answers::limit_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn limit_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let now = Timestamp::now();
    let (stopped, resets) = (now - 1.hours(), now + 2.hours());
    desk.update(|this, cx| {
        let limited = |shell: &mut Shell| {
            let row = shell.threads.iter_mut().find(|row| row.id == id("a"));
            let row = row.unwrap();
            row.status = ShellThreadStatus::Failed;
            row.latest_run_id = Some(RunId("run".into()));
            row.latest_run_completed_at = Some(stopped.to_string());
            row.last_error_class = Some("usage_limit".into());
            row.usage_limit_reset_at = Some(resets.to_string());
        };
        this.change_shell(limited, cx);
    });
    for (button, resumes, snoozes) in [
        ("limit-resume", Some(true), None),
        ("limit-snooze", None, Some(true)),
    ] {
        desk.draw();
        (desk.sent)();
        let at = desk.cx.debug_bounds(button).expect(button).center();
        desk.cx.simulate_click(at, Modifiers::none());
        desk.cx.run_until_parked();
        let sent = (desk.sent)();
        let [RecordedSaid::Dispatch { command, .. }] = &sent[..] else {
            panic!("{button} sends one command: {sent:?}");
        };
        let Command::ThreadMetadataUpdate {
            thread_id,
            limit_recovery,
            ..
        } = command
        else {
            panic!("{button} sends {command:?}");
        };
        assert_eq!(*thread_id, id("a"));
        let asked = (limit_recovery.auto_resume, limit_recovery.snooze);
        assert_eq!(asked, (resumes, snoozes), "{button}");
    }
}
