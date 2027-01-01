//! An answer or an approval goes once, and to the request it was given for.

use std::sync::Arc;

use tern_composer::composer_attachments::ComposerAttachments;
use tern_composer::shown::Step;
use tern_conversation::facts::{Facts, WaitingApproval, WaitingQuestions};
use tern_protocol::command::Command;
use tern_protocol::ids::RuntimeRequestId;
use tern_protocol::thread::ApprovalDecision;

use super::super::super::{
    AnswerAsk, Carried, Compose, File, Pane, PictureId, QuestionKey, TalkAsk, TalkChange, ToSend,
};
use super::beside::id;
use super::talk::{came, window_of_two};
use super::*;

const PICKED: Duration = Duration::from_millis(200);

fn request(name: &str) -> RuntimeRequestId {
    RuntimeRequestId(name.into())
}

fn key(request_id: &str, index: usize) -> QuestionKey {
    (request(request_id), index)
}

/// The approvals that wait, each with whether an answer still reaches the provider.
fn approvals(waiting: &[(&str, bool)]) -> Facts {
    let waiting = waiting.iter().map(|(name, can_respond)| WaitingApproval {
        request: request(name),
        can_respond: *can_respond,
    });
    Facts {
        working: true,
        approvals: waiting.collect(),
        ..came()
    }
}

/// A request with a question for each of `names`, that takes `yes`, `no` or what is typed.
pub(super) fn questions(name: &str, names: &[&str]) -> Facts {
    let option = |label: &str| json!({ "label": label, "description": "" });
    let asked = names.iter().map(|name| {
        let question = json!({
            "id": name, "header": name, "question": name, "required": true,
            "options": [option("yes"), option("no")],
        });
        serde_json::from_value(question).unwrap()
    });
    let waiting = WaitingQuestions {
        request: request(name),
        questions: asked.collect(),
        can_respond: true,
    };
    Facts {
        working: true,
        questions: Arc::from([waiting]),
        ..came()
    }
}

/// A file of a composer, read to its end or not.
pub(super) fn file(name: &str, read: bool) -> File {
    let mut files = ComposerAttachments::default();
    let id = files.begin(name, false).id.clone();
    if read {
        let bytes = tern_composer::attachments::attach(name, name.into());
        files.finish(&id, bytes, Some(PictureId::fresh()));
    }
    files.into_items().remove(0)
}

impl Window {
    fn answers(&mut self, pane: Pane, ask: AnswerAsk) -> Out {
        let (stream, ask) = (self.stream(pane), TalkAsk::Answer(ask));
        self.take(Input::Talk(TalkChange::Asked { stream, ask }))
    }

    fn step(&mut self, question: QuestionKey, step: Step, files: Vec<File>) -> Out {
        let step = AnswerAsk::Step {
            question,
            step,
            composed: None,
            files,
        };
        self.answers(Pane::Main, step)
    }

    fn types(&mut self, question: QuestionKey, text: &str) {
        let text = text.to_owned();
        self.answers(Pane::Main, AnswerAsk::Type { question, text });
    }

    fn shown_question(&self) -> Option<(QuestionKey, bool)> {
        let shown = self.talk_shown(Pane::Main);
        let asked = shown.composer.question;
        let key = asked.as_ref().map(|asked| &asked.key);
        assert_eq!(key, shown.question.map(|shown| shown.active.key()).as_ref());
        asked.map(|asked| (asked.key, asked.moves_on))
    }
}

/// What the composer is to hold by `out`: its text, and the names of its files.
#[track_caller]
fn composed(out: Out) -> (Option<String>, Option<Vec<String>>) {
    let mut effects = out.effects.into_iter();
    let (Some(Effect::Compose(Compose { pane, text, files })), None) =
        (effects.next(), effects.next())
    else {
        panic!("the composer holds something else");
    };
    assert_eq!(pane, Pane::Main);
    let names = |files: Vec<File>| files.into_iter().map(|file| file.name).collect();
    (text, files.map(names))
}

/// The names of the files that go with the answer to each question.
type Attached = Vec<(String, Vec<String>)>;

/// The answers that go by `out`.
fn sent(out: &Out) -> Option<(Command, Attached)> {
    let [
        Request::Answer {
            command, attached, ..
        },
    ] = &out.requests[..]
    else {
        assert!(out.requests.is_empty());
        return None;
    };
    let attached = attached.iter().map(|(question, files)| {
        let files = files.iter().map(|file| file.attachment.name().to_owned());
        (question.clone(), files.collect())
    });
    Some(((**command).clone(), attached.collect()))
}

/// The question whose answer is carried on by `out`, and how.
#[track_caller]
fn carried(out: &Out) -> Option<(&QuestionKey, Carried)> {
    match &out.effects[..] {
        [] => None,
        [Effect::AnswerCarried(Pane::Main, question, was)] => Some((question, *was)),
        _ => panic!("something else comes of it"),
    }
}

fn decision(out: Out) -> Option<(ThreadIdOf, ApprovalDecision, Command)> {
    let mut requests = out.requests.into_iter();
    let request = requests.next()?;
    assert!(requests.next().is_none());
    let Request::Dispatch { command, .. } = request else {
        panic!("only a command goes");
    };
    let Command::RuntimeRequestRespond {
        thread_id,
        request_id,
        decision: Some(decision),
        ..
    } = &*command
    else {
        panic!("only a decision goes, not {command:?}");
    };
    Some((
        (thread_id.0.clone(), request_id.0.clone()),
        *decision,
        (*command).clone(),
    ))
}

/// A thread, and a request there.
type ThreadIdOf = (String, String);

#[test]
fn an_approval_is_answered_once_and_only_while_it_waits() {
    let (mut window, _) = window_of_two();
    for (pane, thread) in [(Pane::Main, "a"), (Pane::Beside, "child")] {
        let stream = window.stream(pane);
        let waiting = [("one", true), ("two", true), ("late", false)];
        window.tells(stream, approvals(&waiting));
        let respond = |name: &str, decision| AnswerAsk::Respond {
            request: request(name),
            decision,
        };
        let accepted = decision(window.answers(pane, respond("one", ApprovalDecision::Accept)));
        let (of, was, accept) = accepted.unwrap();
        assert_eq!(of, (thread.to_owned(), "one".to_owned()));
        assert_eq!(was, ApprovalDecision::Accept);
        for (name, why) in [
            ("one", "its answer is on its way"),
            ("late", "nobody is there to take it"),
            ("other", "it does not wait here"),
        ] {
            let again = window.answers(pane, respond(name, ApprovalDecision::Decline));
            assert!(decision(again).is_none(), "{why}");
        }

        // The refusal of another answer leaves this one on its way.
        let other = decision(window.answers(pane, respond("two", ApprovalDecision::Accept)));
        window.refuse_talk(&other.unwrap().2);
        let responding = |window: &Window| window.talk_shown(pane).responding;
        assert_eq!(responding(&window), [request("one")].into());
        window.refuse_talk(&accept);
        assert!(responding(&window).is_empty());
        window.answers(pane, respond("one", ApprovalDecision::Accept));

        // Resolved, it takes no more, and the next of the same thread does.
        window.tells(stream, approvals(&[("two", true)]));
        assert!(responding(&window).is_empty());
        let late = window.answers(pane, respond("one", ApprovalDecision::Decline));
        assert!(decision(late).is_none());
    }
}

#[test]
fn a_message_declines_what_waits_in_its_own_thread() {
    let (mut window, _) = window_of_two();
    let (main, beside) = (window.stream(Pane::Main), window.stream(Pane::Beside));
    window.tells(
        main,
        approvals(&[("answered", true), ("waits", true), ("late", false)]),
    );
    window.tells(beside, approvals(&[("other", true)]));
    let accept = AnswerAsk::Respond {
        request: request("answered"),
        decision: ApprovalDecision::Accept,
    };
    window.answers(Pane::Main, accept);
    // Sends a message, and gives what goes before it with the message's id.
    let send = |window: &mut Window| {
        let out = window.sends(Pane::Main, "Do this instead");
        let [
            Request::Send {
                send: ToSend::Message {
                    command, before, ..
                },
                ..
            },
        ] = &out.requests[..]
        else {
            panic!("the message goes");
        };
        let Command::MessageDispatch { message_id, .. } = &**command else {
            panic!("only a message goes, not {command:?}");
        };
        let declines = before.iter().map(|decline| {
            let Command::RuntimeRequestRespond { request_id, .. } = decline else {
                panic!("only an answer declines, not {decline:?}");
            };
            request_id.0.clone()
        });
        (declines.collect::<Vec<_>>(), message_id.clone())
    };
    let (declines, first) = send(&mut window);
    assert_eq!(declines, ["waits"]);
    let (declines, second) = send(&mut window);
    assert_eq!(declines, [""; 0]);
    let responding = |window: &Window| window.talk_shown(Pane::Main).responding.len();
    assert_eq!(responding(&window), 2);
    // Only the message that they went before has them wait again.
    window.take(Input::MessageRefused(second));
    assert_eq!(responding(&window), 2);
    window.take(Input::MessageRefused(first));
    assert_eq!(responding(&window), 1);
}

#[test]
fn questions_keep_what_was_given_for_each_until_all_go() {
    let (mut window, _) = window_of_two();
    let stream = window.stream(Pane::Main);
    window.tells(stream, questions("request", &["first", "second"]));
    assert_eq!(window.shown_question(), Some((key("request", 0), false)));
    let nothing = window.step(key("request", 0), Step::Next, Vec::new());
    assert!(
        nothing.effects.is_empty() && sent(&nothing).is_none(),
        "it needs an answer"
    );

    window.types(key("request", 0), "Because");
    assert_eq!(window.shown_question(), Some((key("request", 0), true)));
    let out = window.step(key("request", 0), Step::Next, vec![file("a.md", true)]);
    assert_eq!(composed(out), (Some(String::new()), Some(Vec::new())));
    // A file answers on its own.
    let asked = window.talk_shown(Pane::Main).composer.question.unwrap();
    assert!(!asked.moves_on && asked.moves_on_with_files);
    let back = window.step(key("request", 1), Step::Previous, vec![file("b.png", true)]);
    assert_eq!(
        composed(back),
        (Some("Because".into()), Some(vec!["a.md".into()]))
    );
    // What was clicked for the question before does nothing now.
    let late = window.step(key("request", 1), Step::Next, Vec::new());
    assert!(late.effects.is_empty());
    let on = window.step(key("request", 0), Step::Next, vec![file("a.md", true)]);
    assert_eq!(
        composed(on),
        (Some(String::new()), Some(vec!["b.png".into()]))
    );

    let files = vec![file("b.png", true)];
    let out = window.step(key("request", 1), Step::Next, files.clone());
    let (answer, attached) = sent(&out).unwrap();
    let named = |question: &str, file: &str| (question.to_owned(), vec![file.to_owned()]);
    assert_eq!(attached, [named("first", "a.md"), named("second", "b.png")]);
    assert_eq!(composed(out), (Some(String::new()), Some(Vec::new())));
    assert!(window.talk_shown(Pane::Main).question.unwrap().responding);
    let again = window.step(key("request", 1), Step::Next, files);
    assert!(sent(&again).is_none() && again.effects.is_empty());
    assert_eq!(window.state.pictures().len(), 2, "they may come back");

    // Refused, it comes back to a composer that holds nothing else.
    let out = window.refuse_talk(&answer);
    assert!(matches!(
        out.effects[..],
        [Effect::AnswerRefused(Pane::Main)]
    ));
    let back = window.answers(Pane::Main, AnswerAsk::BringBack { text: true });
    assert_eq!(composed(back), (None, Some(vec!["b.png".into()])));
    window.tells(stream, came());
    assert_eq!(window.shown_question(), None);
    assert!(window.state.pictures().is_empty(), "nothing waits for them");
}

#[test]
fn an_answer_waits_for_the_files_that_are_still_read() {
    let (mut window, _) = window_of_two();
    let stream = window.stream(Pane::Main);
    window.tells(stream, questions("request", &["first", "second"]));
    window.types(key("request", 0), "See the notes");
    let read = file("notes.md", false);
    let id = read.id.clone();
    let stays = window.step(key("request", 0), Step::Next, vec![read.clone()]);
    assert!(stays.effects.is_empty());

    // It can also have been left by going back.
    window.step(key("request", 0), Step::Next, Vec::new());
    window.types(key("request", 1), "And these");
    window.step(key("request", 1), Step::Previous, vec![read]);
    window.step(key("request", 0), Step::Next, Vec::new());
    let last = vec![file("other.md", true)];
    // Now the first keeps one that is read, as the window has it.
    let first = file("late.md", false);
    let late = first.id.clone();
    window.step(key("request", 1), Step::Previous, last.clone());
    let kept = window.step(key("request", 0), Step::Previous, vec![first]);
    assert!(kept.effects.is_empty(), "there is none before the first");
    for file in [id, late] {
        let result = tern_composer::attachments::attach("notes.md", b"# Notes".to_vec());
        window.take(Input::Talk(TalkChange::FileRead {
            file,
            result,
            preview: None,
        }));
    }
    window.step(key("request", 0), Step::Next, Vec::new());
    let out = window.step(key("request", 1), Step::Next, last);
    assert!(sent(&out).is_some());
}

#[test]
fn a_single_choice_moves_on_by_itself_while_its_question_shows() {
    let (mut window, _) = window_of_two();
    let stream = window.stream(Pane::Main);
    window.tells(stream, questions("request", &["first", "second"]));
    let pick = |request: &str| AnswerAsk::Pick {
        question: key(request, 0),
        value: "yes".into(),
    };
    let wake = |window: &mut Window| {
        let time = window.time();
        window.take(Input::Woke(time)).effects.len()
    };
    let out = window.answers(Pane::Main, pick("request"));
    assert_eq!(
        composed(out),
        (Some(String::new()), None),
        "it takes the place of the text"
    );
    assert!(window.state.wakes().earliest() <= window.now + PICKED);
    window.now += PICKED - Duration::from_millis(1);
    assert_eq!(wake(&mut window), 0);
    window.now += Duration::from_millis(1);
    assert_eq!(wake(&mut window), 1);
    assert_eq!(wake(&mut window), 0, "once");

    // Another request shows by then.
    window.answers(Pane::Main, pick("request"));
    window.tells(stream, questions("next", &["first", "second"]));
    window.now += PICKED;
    assert_eq!(wake(&mut window), 0);
    // Nor after the stream started over.
    window.answers(Pane::Main, pick("next"));
    window.take(Input::Select(Some(id("b"))));
    window.now += PICKED;
    assert_eq!(wake(&mut window), 0);
}

#[test]
fn an_option_is_picked_only_for_the_question_that_shows() {
    let (mut window, _) = window_of_two();
    let stream = window.stream(Pane::Main);
    window.tells(stream, questions("next", &["first", "second"]));
    window.types(key("next", 0), "Because");
    // What was drawn is over by then, or its turn is.
    for passed in [key("request", 0), key("next", 1)] {
        let question = passed.clone();
        let value = "yes".into();
        let out = window.answers(Pane::Main, AnswerAsk::Pick { question, value });
        assert!(out.effects.is_empty(), "{passed:?}");
        window.now += PICKED;
        let time = window.time();
        assert!(window.take(Input::Woke(time)).effects.is_empty());
        assert_eq!(window.shown_question(), Some((key("next", 0), true)));
    }
}

#[test]
fn what_was_given_stays_while_the_same_request_waits_over_a_connection_that_comes_back() {
    let reconnect = |window: &mut Window, server| {
        let link = Link::Connecting;
        window.take(Input::Linked { server, link });
        // The thread is on its way, and nothing shows until it came.
        assert_eq!(window.shown_question(), None);
        window.stream(Pane::Main)
    };
    let (mut window, server) = window_of_two();
    let stream = window.stream(Pane::Main);
    let both = || questions("request", &["first", "second"]);
    window.tells(stream, both());
    window.types(key("request", 0), "Because");
    let files = vec![file("a.png", true)];
    window.step(key("request", 0), Step::Next, files);
    // A choice that was about to go on does not, and is picked still.
    let pick = AnswerAsk::Pick {
        question: key("request", 1),
        value: "yes".into(),
    };
    window.answers(Pane::Main, pick);
    let stream = reconnect(&mut window, server);
    assert_eq!(window.state.pictures().len(), 1);
    let out = window.tells(stream, both());
    let [Effect::AnswerCarried(Pane::Main, question, Carried::Typed)] = &out.effects[..] else {
        panic!("the composer has its answer");
    };
    assert_eq!(*question, key("request", 1));
    let holds = AnswerAsk::Holds {
        question: question.clone(),
        text: String::new(),
    };
    window.answers(Pane::Main, holds);
    assert_eq!(window.shown_question(), Some((key("request", 1), true)));
    window.now += PICKED;
    let time = window.time();
    assert!(window.take(Input::Woke(time)).effects.is_empty());
    let back = window.step(key("request", 1), Step::Previous, Vec::new());
    let first = (Some("Because".to_owned()), Some(vec!["a.png".to_owned()]));
    assert_eq!(composed(back), first);

    // Another request took its place, so nothing of it is left.
    let stream = reconnect(&mut window, server);
    window.tells(stream, questions("other", &["first"]));
    assert_eq!(window.shown_question(), Some((key("other", 0), false)));
    let stream = reconnect(&mut window, server);
    window.tells(stream, both());
    assert_eq!(window.shown_question(), Some((key("request", 0), false)));
}

#[test]
fn what_was_given_stays_while_the_user_is_in_another_thread_or_on_another_server() {
    let another_thread = |window: &mut Window| {
        window.take(Input::Select(Some(id("b"))));
    };
    let another_server = |window: &mut Window| {
        window.take(Input::Select(None));
        window.take(Input::ServerLeft);
        window.take(Input::ServerShown(super::key(HOME)));
    };
    for goes in [another_thread, another_server] {
        let (mut window, _) = window_of_two();
        let both = || questions("request", &["first", "second"]);
        window.tells(window.stream(Pane::Main), both());
        window.types(key("request", 0), "Because");
        window.step(key("request", 0), Step::Next, vec![file("a.png", true)]);
        window.types(key("request", 1), "And so");
        goes(&mut window);
        assert_eq!(window.state.pictures().len(), 1);
        // Back for a moment alone, before the thread came.
        window.take(Input::Select(Some(id("a"))));
        goes(&mut window);
        window.take(Input::Select(Some(id("a"))));
        assert_eq!(window.shown_question(), None);
        let out = window.tells(window.stream(Pane::Main), both());
        assert_eq!(carried(&out), Some((&key("request", 1), Carried::Typed)));
        assert_eq!(window.shown_question(), Some((key("request", 1), true)));
        let back = window.step(key("request", 1), Step::Previous, Vec::new());
        let first = (Some("Because".to_owned()), Some(vec!["a.png".to_owned()]));
        assert_eq!(composed(back), first);

        // Another request took its place meanwhile, so nothing of it is left.
        window.step(key("request", 0), Step::Next, vec![file("a.png", true)]);
        goes(&mut window);
        window.take(Input::Select(Some(id("a"))));
        let other = questions("other", &["first", "second"]);
        assert!(
            window
                .tells(window.stream(Pane::Main), other)
                .effects
                .is_empty()
        );
        assert_eq!(window.shown_question(), Some((key("other", 0), false)));
        assert!(window.state.pictures().is_empty());
    }
}

#[test]
fn an_answer_on_its_way_goes_once_also_as_the_user_leaves_its_thread() {
    let asked = || questions("request", &["first"]);
    let sends = || {
        let (mut window, server) = window_of_two();
        window.tells(window.stream(Pane::Main), asked());
        window.types(key("request", 0), "Because");
        let out = window.step(key("request", 0), Step::Next, vec![file("a.png", true)]);
        let (answer, _) = sent(&out).unwrap();
        window.take(Input::Select(Some(id("b"))));
        (window, server, answer)
    };
    let comes_back = |window: &mut Window| {
        window.take(Input::Select(Some(id("a"))));
        window.tells(window.stream(Pane::Main), asked())
    };
    let given = || (Some("Because".to_owned()), Some(vec!["a.png".to_owned()]));

    // It is on its way still, and the composer has it back as it is refused.
    let (mut window, _, answer) = sends();
    assert!(comes_back(&mut window).effects.is_empty());
    assert!(window.talk_shown(Pane::Main).question.unwrap().responding);
    let again = window.step(key("request", 0), Step::Next, Vec::new());
    assert!(sent(&again).is_none());
    let refused = window.refuse_talk(&answer).effects;
    assert!(matches!(refused[..], [Effect::AnswerRefused(Pane::Main)]));

    // It was refused, or nobody hears of it any more, before the thread was there again.
    type Ends<'a> = &'a dyn Fn(&mut Window, ServerId, &Command);
    let connects = |window: &mut Window, server| {
        let link = Link::Connecting;
        window.take(Input::Linked { server, link });
    };
    let ends: [(&str, Ends<'_>); 4] = [
        ("refused elsewhere", &|window, _, answer| {
            assert!(window.refuse_talk(answer).effects.is_empty());
        }),
        ("refused on the way back", &|window, _, answer| {
            window.take(Input::Select(Some(id("a"))));
            assert!(window.refuse_talk(answer).effects.is_empty());
        }),
        ("a connection is lost", &|window, server, _| {
            connects(window, server);
        }),
        ("the server is followed anew", &|window, _, _| {
            window.follow(HOME, "another");
        }),
    ];
    for (how, end) in ends {
        let (mut window, server, answer) = sends();
        end(&mut window, server, &answer);
        let out = comes_back(&mut window);
        let back = Some((&key("request", 0), Carried::Sent));
        assert_eq!(carried(&out), back, "{how}");
        let back = window.answers(Pane::Main, AnswerAsk::BringBack { text: true });
        assert_eq!(composed(back), given(), "{how}");
    }

    // The server took it, so nothing waits.
    let (mut window, _, _) = sends();
    window.take(Input::Select(Some(id("a"))));
    window.tells(window.stream(Pane::Main), came());
    assert!(window.state.pictures().is_empty());
}

#[test]
fn an_answer_that_nobody_heard_of_can_be_given_again_if_its_question_waits_still() {
    let (mut window, server) = window_of_two();
    let stream = window.stream(Pane::Main);
    let asked = || questions("request", &["first"]);
    window.tells(stream, asked());
    window.types(key("request", 0), "Because");
    let files = vec![file("a.png", true)];
    let out = window.step(key("request", 0), Step::Next, files.clone());
    let (answer, _) = sent(&out).unwrap();
    // Once more before the thread came.
    for _ in 0..2 {
        let link = Link::Connecting;
        window.take(Input::Linked { server, link });
    }
    // The refusal that comes of it is of nothing any more.
    assert!(window.refuse_talk(&answer).effects.is_empty());
    let stream = window.stream(Pane::Main);
    let out = window.tells(stream, asked());
    assert!(matches!(
        out.effects[..],
        [Effect::AnswerCarried(Pane::Main, _, Carried::Sent)]
    ));
    assert!(!window.talk_shown(Pane::Main).question.unwrap().responding);
    let back = window.answers(Pane::Main, AnswerAsk::BringBack { text: true });
    let given = (Some("Because".to_owned()), Some(vec!["a.png".to_owned()]));
    assert_eq!(composed(back), given);
    assert!(window.tells(stream, asked()).effects.is_empty(), "once");
    let out = window.step(key("request", 0), Step::Next, files);
    assert!(sent(&out).is_some());

    // The server had it, so nothing waits.
    let link = Link::Connecting;
    window.take(Input::Linked { server, link });
    let stream = window.stream(Pane::Main);
    assert!(window.tells(stream, came()).effects.is_empty());
    assert!(window.state.pictures().is_empty());
}

#[test]
fn a_suggested_answer_stays_as_its_thread_came_again_unless_something_was_typed() {
    let (mut window, server) = window_of_two();
    let mut asked = questions("request", &["first"]);
    let mut waiting = asked.questions[0].clone();
    waiting.questions[0].initial_answer = Some("As it is".into());
    asked.questions = Arc::from([waiting]);
    let stream = window.stream(Pane::Main);
    window.tells(stream, asked.clone());
    let link = Link::Connecting;
    window.take(Input::Linked { server, link });
    let stream = window.stream(Pane::Main);
    window.tells(stream, asked);
    let holds = |text: &str| AnswerAsk::Holds {
        question: key("request", 0),
        text: text.into(),
    };
    // The composer never held what the question suggests, so nothing there takes that away.
    // Once something was typed, taking that out again leaves nothing.
    for (text, custom) in [("", "As it is"), ("Mine", "Mine"), ("", "")] {
        window.answers(Pane::Main, holds(text));
        let shown = window.talk_shown(Pane::Main).question.unwrap();
        assert_eq!(shown.draft.unwrap().custom.as_deref(), Some(custom));
    }
}

#[test]
fn an_option_stays_picked_as_its_thread_came_again_also_where_an_answer_is_suggested() {
    let (mut window, server) = window_of_two();
    let mut asked = questions("request", &["first"]);
    let mut waiting = asked.questions[0].clone();
    waiting.questions[0].initial_answer = Some("As it is".into());
    asked.questions = Arc::from([waiting]);
    let stream = window.stream(Pane::Main);
    window.tells(stream, asked.clone());
    let pick = AnswerAsk::Pick {
        question: key("request", 0),
        value: "yes".into(),
    };
    window.answers(Pane::Main, pick);
    let given = |window: &Window| window.talk_shown(Pane::Main).question.unwrap().draft;
    let before = given(&window);
    let link = Link::Connecting;
    window.take(Input::Linked { server, link });
    let stream = window.stream(Pane::Main);
    window.tells(stream, asked);
    let holds = AnswerAsk::Holds {
        question: key("request", 0),
        text: String::new(),
    };
    window.answers(Pane::Main, holds);
    assert_eq!(given(&window), before);
    assert_eq!(before.unwrap().selected, ["yes"]);
}
