//! What each message becomes that the user sends, and where what it held is until its server
//! has it.

use tern_composer::dispatch::FollowUp;
use tern_composer::drafts::Draft;
use tern_conversation::facts::{Facts, UnderWay};
use tern_conversation::side_chat::Blocked;
use tern_conversation::{QueuedText, SendsNow};
use tern_protocol::command::{Command, started_subagent_message};
use tern_protocol::ids::{MessageId, RunId, ThreadId};
use tern_providers::setup::Progress;

use super::super::super::{
    CannotSend, ClaudeSetupChange, Compose, DraftPlace, EditAsk, File, HeldBack, NoSideChat, Pane,
    PictureId, Reply, SendAsk, SideChatEnd, Sought, SubagentChange, TalkAsk, TalkChange,
    TalkFailure, ToSend,
};
use super::answers::{file, questions};
use super::beside::{id, listing, select, window};
use super::drafts::{queue, text, with_file};
use super::talk::came;
use super::*;

/// What went to a server.
#[derive(Debug, PartialEq)]
enum Went {
    /// To this thread, by this mode.
    Message(String, String, tern_protocol::command::DispatchMode),
    Subagent(String, String),
    /// To a new thread in this project.
    Launch(String, String),
}

/// What goes by `out`, with the names of its files.
fn went(out: &Out) -> Vec<(Went, Vec<String>)> {
    let sends = out.requests.iter().filter_map(|request| {
        let Request::Send { send, .. } = request else {
            return None;
        };
        Some(send)
    });
    let went = sends.map(|send| match send {
        ToSend::Message {
            command,
            attachments,
            ..
        } => {
            let files = attachments.iter().map(|file| file.attachment.name().into());
            let went = if let Command::MessageDispatch {
                thread_id,
                text,
                dispatch_mode,
                ..
            } = &**command
            {
                Went::Message(thread_id.0.clone(), text.clone(), *dispatch_mode)
            } else if let Command::SubagentStart {
                parent_thread_id,
                text,
                ..
            } = &**command
            {
                Went::Subagent(parent_thread_id.0.clone(), text.clone())
            } else {
                panic!("no message goes by {command:?}");
            };
            (went, files.collect())
        }
        ToSend::Launch {
            launch,
            attachments,
        } => {
            let files = attachments.iter().map(|file| file.attachment.name().into());
            let text = launch.initial_message.text.clone();
            (
                Went::Launch(launch.project_id.0.clone(), text),
                files.collect(),
            )
        }
    });
    went.collect()
}

fn message(thread: &str, text: &str) -> Went {
    let mode = tern_protocol::command::DispatchMode::StartImmediately;
    Went::Message(thread.into(), text.into(), mode)
}

/// Whether the composer of `pane` is emptied by `out`.
fn clears(out: &Out, pane: Pane) -> bool {
    out.effects.iter().any(|effect| {
        let Effect::Compose(Compose {
            pane: of,
            text,
            files,
        }) = effect
        else {
            return false;
        };
        let empty = Some("") == text.as_deref() && files.as_ref().is_some_and(Vec::is_empty);
        *of == pane && empty
    })
}

impl Window {
    /// Sends `text` from the composer of `pane`.
    pub(super) fn sends(&mut self, pane: Pane, said: &str) -> Out {
        self.sends_held(pane, text(said))
    }

    fn sends_held(&mut self, pane: Pane, held: Draft<File>) -> Out {
        self.sends_as(pane, held, FollowUp::Steer, false)
    }

    fn sends_as(
        &mut self,
        pane: Pane,
        held: Draft<File>,
        follow_up: FollowUp,
        alternate: bool,
    ) -> Out {
        let shown = self.talk_shown(pane);
        let ask = SendAsk {
            place: self.state.talk(pane).place.unwrap(),
            question: shown.question.map(|shown| shown.active.key()),
            editing: shown.editing,
            held,
            composed: None,
            follow_up,
            alternate,
            time: self.time(),
        };
        let ask = Box::new(ask);
        self.take(Input::Talk(TalkChange::Send { pane, ask }))
    }

    /// The messages that the conversation in `pane` shows on their way.
    fn on_its_way(&self, pane: Pane) -> Vec<(MessageId, String)> {
        let sending = self.talk_shown(pane).sending;
        let sent = sending.shown().chain(sending.queued());
        sent.map(|sent| (sent.message.clone(), sent.text.clone()))
            .collect()
    }

    fn why_not(&self, pane: Pane) -> Option<CannotSend> {
        match self.talk_shown(pane).failure? {
            TalkFailure::Cannot(why) => Some(why),
            TalkFailure::Of(..) | TalkFailure::NoFolder(_) => panic!("something else failed"),
        }
    }

    /// Has the server refuse `message`, and gives what the composer in `pane`, which was empty,
    /// holds then.
    #[track_caller]
    fn refuses(&mut self, message: &MessageId, pane: Pane) -> Option<Draft<File>> {
        self.refuses_over(message, pane, text(""))
    }

    /// The same where it `held` something.
    #[track_caller]
    fn refuses_over(
        &mut self,
        message: &MessageId,
        pane: Pane,
        held: Draft<File>,
    ) -> Option<Draft<File>> {
        let out = self.take(Input::MessageRefused(message.clone()));
        assert!(
            matches!(out.reply, Some(Reply::TakenBack(_))),
            "it is known"
        );
        let back = out.effects.iter();
        let mut back = back.filter(|effect| matches!(effect, Effect::DraftBack(of) if *of == pane));
        back.next()?;
        Some(self.brings_back(pane, held))
    }

    /// Takes in that the server on screen has this command, or not.
    fn answers_command(&mut self, command: &Command, taken: bool) -> Out {
        let server = self.state.servers().active().unwrap().id();
        self.take(command_answered(
            server,
            command.id().clone(),
            taken.then_some(9),
        ))
    }

    /// Has the server at [`HOME`] be paired again, and lists `threads` there.
    fn pairs_again(&mut self, threads: &[(&str, &str)]) -> (ServerId, Out) {
        self.take(Input::ServerLeft);
        let again = self.follow(HOME, "again");
        self.take(Input::ServerShown(key(HOME)));
        self.link(again, Link::Connected);
        self.shell(again, listing(threads));
        let out = self.shell_out(again, json!({ "kind": "synchronized" }));
        (again, out)
    }
}

/// The command that sends the message of `out`.
#[track_caller]
fn command_of(out: &Out) -> Command {
    let sends = out.requests.iter().filter_map(|request| {
        let Request::Send { send, .. } = request else {
            return None;
        };
        Some(send)
    });
    let sends: Vec<&ToSend> = sends.collect();
    let [ToSend::Message { command, .. }] = sends[..] else {
        panic!("one message goes");
    };
    (**command).clone()
}

#[track_caller]
fn message_of(out: &Out) -> MessageId {
    let command = command_of(out);
    if let Command::MessageDispatch { message_id, .. } = &command {
        message_id.clone()
    } else {
        started_subagent_message(command.id())
    }
}

fn asks_aside(window: &mut Window, home: ServerId) {
    let config = json!({
        "providers": [{
            "instanceId": "codex", "driver": "codex", "enabled": true, "installed": true,
            "status": "ready", "models": [{ "slug": "fake-model", "name": "Fake" }],
        }],
        "environment": { "environmentId": "home", "capabilities": { "sideChats": true } },
    });
    window.config(home, config);
}

const MAIN: Pane = Pane::Main;
const BESIDE: Pane = Pane::Beside;

#[test]
fn nothing_goes_while_a_file_is_read() {
    let (mut window, _) = window();
    for said in ["Look", "/side Look"] {
        let held = Draft {
            text: said.into(),
            attachments: vec![file("notes.md", false)],
        };
        let out = window.sends_held(MAIN, held);
        assert!(out.requests.is_empty() && out.effects.is_empty(), "{said}");
    }
    assert_eq!(window.talk_shown(MAIN).failure, None);
}

#[test]
fn an_edit_that_holds_files_is_not_saved_without_them() {
    let (mut window, _) = window();
    let stream = window.stream(MAIN);
    window.tells(stream, queue(&[("one", "One")]));
    let mine = with_file("Mine", "notes.md");
    let ask = EditAsk::Begin {
        run: RunId("one".into()),
        held: mine.clone(),
    };
    window.take(Input::Talk(TalkChange::Edit { stream, ask }));
    let out = window.sends_held(MAIN, with_file("One, at length", "shot.png"));
    assert!(out.requests.is_empty() && out.effects.is_empty());
    assert_eq!(window.why_not(MAIN), Some(CannotSend::EditTakesNoFiles));
    // It is edited still, and goes without them. The draft has its own again.
    let out = window.sends(MAIN, "One, at length");
    assert_eq!(out.requests.len(), 1);
    let [Effect::Compose(Compose { text, files, .. })] = &out.effects[..] else {
        panic!("the composer gets the draft");
    };
    assert_eq!(text.as_ref(), Some(&mine.text));
    assert_eq!(files.as_ref(), Some(&mine.attachments));
}

#[test]
fn sending_saves_an_edit_first_which_goes_to_no_side_chat() {
    let (mut window, home) = window();
    asks_aside(&mut window, home);
    let stream = window.stream(MAIN);
    window.tells(stream, queue(&[("one", "One")]));
    let ask = EditAsk::Begin {
        run: RunId("one".into()),
        held: text("Mine"),
    };
    window.take(Input::Talk(TalkChange::Edit { stream, ask }));
    let out = window.sends(MAIN, "/side One");
    assert!(out.requests.is_empty() && out.effects.is_empty());
    assert_eq!(window.why_not(MAIN), Some(CannotSend::SideChatNotQueued));

    let out = window.sends(MAIN, "One, at length");
    let [Request::Dispatch { command, .. }] = &out.requests[..] else {
        panic!("the edit goes");
    };
    assert!(matches!(&**command, Command::QueuedRunEdit { text, .. } if text == "One, at length"));
    assert_eq!(window.talk_shown(MAIN).failure, None);
}

#[test]
fn a_side_chat_is_asked_even_while_a_question_waits() {
    let (mut window, home) = window();
    let blocked = |why| Some(CannotSend::SideChatBlocked(why));
    window.sends(MAIN, "/side Is it so?");
    assert_eq!(window.why_not(MAIN), blocked(Blocked::Unsupported));
    asks_aside(&mut window, home);
    let stream = window.stream(MAIN);
    window.tells(stream, questions("request", &["first"]));
    let held = with_file("/side Is it so?", "shot.png");
    let picture = held.attachments[0].preview.unwrap();
    let out = window.sends_held(MAIN, held.clone());
    assert!(clears(&out, MAIN));
    assert_eq!(window.state.pictures(), [picture].into());
    let side = window.state.starting_side_chat().unwrap().clone();
    // One starts at a time, and the other stays in the composer.
    let out = window.sends(MAIN, "/btw And this?");
    assert!(out.effects.is_empty());
    let why = CannotSend::SideChatNotStarted(NoSideChat::AnotherStarts);
    assert_eq!(window.why_not(MAIN), Some(why));

    // Its question goes as its own first message, and comes back to its own composer.
    let threads = [("a", "/a"), (side.as_str(), "/a")];
    let out = window.shell_out(home, listing(&threads));
    let files = vec!["shot.png".to_owned()];
    assert_eq!(went(&out), [(message(side.as_str(), "Is it so?"), files)]);
    let ended = out.effects.iter().any(|effect| {
        let end = &SideChatEnd::Listed;
        matches!(effect, Effect::SideChatEnded { end: of, by_user: true, .. } if of == end)
    });
    assert!(ended);
    assert_eq!(window.state.pictures(), [picture].into());
    let message = message_of(&out);
    let place = window.state.talk(BESIDE).place;
    assert_eq!(place, Some(DraftPlace::Thread(side)));
    let back = window.refuses(&message, BESIDE).unwrap();
    assert_eq!(
        (back.text.as_str(), back.attachments),
        ("Is it so?", held.attachments)
    );
    assert!(window.state.pictures().is_empty());

    // From a side chat or a subagent there is none.
    window.sends(BESIDE, "/side More");
    assert!(matches!(
        window.why_not(BESIDE),
        Some(CannotSend::SideChatBlocked(_))
    ));
}

#[test]
fn a_question_for_a_side_chat_that_does_not_start_is_back_where_it_was_typed() {
    let place = || DraftPlace::Thread(id("a"));
    for ends in ["refused", "left"] {
        let (mut window, home) = window();
        asks_aside(&mut window, home);
        let held = with_file("/side Is it so?", "shot.png");
        window.sends_held(MAIN, held.clone());
        let side = window.state.starting_side_chat().unwrap().clone();
        if ends == "refused" {
            let refused = super::super::super::SideChatChange::Refused {
                side,
                reason: "no".into(),
            };
            let out = window.take(Input::SideChats(refused));
            let back = |effect: &Effect| matches!(effect, Effect::DraftBack(Pane::Main));
            assert!(out.effects.iter().any(back));
            window.take(select("b"));
        } else {
            window.take(Input::ServerLeft);
            window.turned(MAIN, Some(place()), text(""));
            window.take(Input::ServerShown(key(HOME)));
            window.take(select("b"));
        }
        window.turned(MAIN, None, text(""));
        window.take(select("a"));
        let from = Some(DraftPlace::Thread(id("b")));
        assert_eq!(window.turned(MAIN, from, text("")), held, "{ends}");
    }
}

#[test]
fn a_question_is_answered_only_by_what_was_sent_for_it() {
    let (mut window, _) = window();
    let stream = window.stream(MAIN);
    let place = DraftPlace::Thread(id("a"));
    let ask = |window: &Window, question| SendAsk {
        place: place.clone(),
        question,
        editing: None,
        held: text("Because"),
        composed: None,
        follow_up: FollowUp::Steer,
        alternate: false,
        time: window.time(),
    };
    // The key was pressed before the question came, so it was for no question.
    let late = Box::new(ask(&window, None));
    window.tells(stream, questions("request", &["first"]));
    let out = window.take(Input::Talk(TalkChange::Send {
        pane: MAIN,
        ask: late,
    }));
    assert!(out.requests.is_empty() && out.effects.is_empty());

    let first = window.talk_shown(MAIN).question.unwrap().active.key();
    // What the composer held before it showed answers nothing.
    let out = window.sends(MAIN, "Mine");
    assert!(out.requests.is_empty() && out.effects.is_empty());
    let mut composed = ask(&window, Some(first.clone()));
    composed.composed = Some("Because".into());
    let ask_composed = Box::new(composed);
    let out = window.take(Input::Talk(TalkChange::Send {
        pane: MAIN,
        ask: ask_composed,
    }));
    assert!(matches!(out.requests[..], [Request::Answer { .. }]));
    assert!(clears(&out, MAIN));
    window.tells(stream, questions("next", &["first"]));
    let late = Box::new(ask(&window, Some(first)));
    let out = window.take(Input::Talk(TalkChange::Send {
        pane: MAIN,
        ask: late,
    }));
    assert!(out.requests.is_empty() && out.effects.is_empty());
}

#[test]
fn nothing_typed_sends_the_first_of_the_queue_where_the_keys_say_so() {
    let (mut window, _) = window();
    let out = window.sends(MAIN, " \n");
    assert!(out.requests.is_empty() && out.effects.is_empty());
    let joins = |message: &QueuedText| QueuedText {
        now: Some(SendsNow::Joins(RunId("run".into()))),
        ..message.clone()
    };
    let waiting = queue(&[("first", "One"), ("second", "Two")]);
    let can_go = Facts {
        under_way: Some(UnderWay { can_steer: true }),
        queued: waiting.queued.iter().map(joins).collect(),
        ..waiting.clone()
    };
    let stream = window.stream(MAIN);
    window.fail(MAIN, TalkFailure::NoFolder("/gone".into()));
    let ends_it = |window: &Window| window.talk_shown(MAIN).failure.is_none();
    // One that cannot go yet stays, and so does what was said.
    window.tells(
        stream,
        Facts {
            under_way: can_go.under_way,
            ..waiting
        },
    );
    let out = window.sends_as(MAIN, text(""), FollowUp::Queue, true);
    assert!(out.requests.is_empty() && !ends_it(&window));

    window.tells(stream, can_go);
    // Only the keys that would steer do so.
    for (follow_up, alternate) in [
        (FollowUp::Queue, false),
        (FollowUp::Steer, false),
        (FollowUp::Steer, true),
    ] {
        let out = window.sends_as(MAIN, text(""), follow_up, alternate);
        assert!(out.requests.is_empty() && out.effects.is_empty());
    }
    let out = window.sends_as(MAIN, text(""), FollowUp::Queue, true);
    assert_eq!(joined(&out), ["first"]);
    assert!(ends_it(&window));
    // What is typed goes itself.
    let out = window.sends_as(MAIN, text("Now"), FollowUp::Queue, true);
    assert_eq!(went(&out).len(), 1);

    // The command does so whatever is typed, and a button for its own message.
    let asked = |ask| Input::Talk(TalkChange::Asked { stream, ask });
    let out = window.take(asked(TalkAsk::SendNext));
    assert_eq!(joined(&out), ["first"]);
    let of = |run: &str| TalkAsk::SendQueued(RunId(run.into()));
    let out = window.take(asked(of("second")));
    assert_eq!(joined(&out), ["second"]);
    assert!(window.take(asked(of("gone"))).requests.is_empty());
}

/// The runs of the queued messages that `out` has join the one under way.
fn joined(out: &Out) -> Vec<String> {
    let requests = out.requests.iter();
    let joined = requests.filter_map(|request| match request {
        Request::Dispatch { command, .. } => match &**command {
            Command::QueuedMessagePromoteToSteer { queued_run_id, .. } => {
                Some(queued_run_id.0.clone())
            }
            _ => None,
        },
        _ => None,
    });
    joined.collect()
}

#[test]
fn a_message_steers_the_run_under_way_or_waits_for_it_as_the_user_and_the_provider_say() {
    use tern_protocol::command::DispatchMode::{QueueAfterActive, StartImmediately};
    let (mut window, _) = window();
    let stream = window.stream(MAIN);
    let runs = |can_steer| Some(UnderWay { can_steer });
    for (under_way, follow_up, alternate, mode) in [
        (None, FollowUp::Queue, false, StartImmediately),
        (None, FollowUp::Steer, true, StartImmediately),
        (runs(true), FollowUp::Steer, false, StartImmediately),
        (runs(true), FollowUp::Steer, true, QueueAfterActive),
        (runs(true), FollowUp::Queue, false, QueueAfterActive),
        (runs(true), FollowUp::Queue, true, StartImmediately),
        (runs(false), FollowUp::Steer, false, QueueAfterActive),
        (runs(false), FollowUp::Queue, true, QueueAfterActive),
    ] {
        window.tells(
            stream,
            Facts {
                under_way,
                ..came()
            },
        );
        let out = window.sends_as(MAIN, text("Hi"), follow_up, alternate);
        let goes = Went::Message("a".into(), "Hi".into(), mode);
        let case = format!("{under_way:?}, {follow_up:?}, {alternate}");
        assert_eq!(went(&out), [(goes, Vec::new())], "{case}");
    }
}

#[test]
fn a_message_goes_once_and_shows_until_the_server_s_copy_does() {
    let (mut window, _) = window();
    window.fail(MAIN, TalkFailure::NoFolder("/gone".into()));
    let held = with_file("Look", "shot.png");
    let out = window.sends_held(MAIN, held);
    let files = vec!["shot.png".to_owned()];
    assert_eq!(went(&out), [(message("a", "Look"), files)]);
    assert!(clears(&out, MAIN));
    assert_eq!(window.talk_shown(MAIN).failure, None);
    let message = message_of(&out);
    let shown = [(message.clone(), "Look".to_owned())];
    assert_eq!(window.on_its_way(MAIN), shown);
    let [(_, preview)] = &window.talk_shown(MAIN).previews[..] else {
        panic!("its picture shows");
    };
    assert_eq!(window.state.pictures(), preview.iter().copied().collect());

    // The composer is empty by the time that the key is heard again.
    assert!(window.sends(MAIN, "").requests.is_empty());

    // The server has it, so nothing is kept to give back, and it shows until its copy does.
    window.answers_command(&command_of(&out), true);
    assert!(window.state.pictures().is_empty());
    assert_eq!(window.on_its_way(MAIN), shown);
    window.take(Input::Talk(TalkChange::Echoed(vec![message.clone()])));
    assert_eq!(window.on_its_way(MAIN), []);
    assert!(window.take(Input::MessageRefused(message)).reply.is_none());

    // One that the server has is let go of as the user leaves its thread.
    let out = window.sends(MAIN, "More");
    window.answers_command(&command_of(&out), true);
    window.goes_with("b", text(""));
    window.goes_with("a", text(""));
    assert_eq!(window.on_its_way(MAIN), []);
}

#[test]
fn a_message_that_did_not_go_is_back_where_it_was_typed_wherever_the_user_is() {
    let held = with_file("Look", "shot.png");
    // At its composer, where something was typed since or not.
    for (since, all) in [("", "Look"), ("Since", "Since\n\nLook")] {
        let (mut window, _) = window();
        let out = window.sends_held(MAIN, held.clone());
        let back = window.refuses_over(&message_of(&out), MAIN, text(since));
        let all = Draft {
            text: all.into(),
            ..held.clone()
        };
        assert_eq!(back, Some(all));
        assert_eq!(window.on_its_way(MAIN), []);
        assert!(window.state.pictures().is_empty());
    }
    // In another thread, and on another server.
    let (mut window, _) = window();
    let out = window.sends_held(MAIN, held.clone());
    window.goes_with("b", text(""));
    let refused = window.take(Input::MessageRefused(message_of(&out)));
    assert!(matches!(refused.reply, Some(Reply::TakenBack(None))));
    assert!(refused.effects.is_empty());
    assert_eq!(window.goes_with("a", text("")), held);

    let out = window.sends_held(MAIN, held.clone());
    window.take(Input::ServerLeft);
    window.turned(MAIN, Some(DraftPlace::Thread(id("a"))), text(""));
    window.take(Input::MessageRefused(message_of(&out)));
    window.take(Input::ServerShown(key(HOME)));
    window.take(select("a"));
    assert_eq!(window.turned(MAIN, None, text("")), held);
}

#[test]
fn a_subagent_starts_from_text_alone() {
    let (mut window, _) = window();
    window.take(Input::Subagents(SubagentChange::OpenNew));
    let out = window.sends_held(BESIDE, with_file("Look", "shot.png"));
    assert!(out.requests.is_empty() && out.effects.is_empty());
    assert_eq!(
        window.why_not(BESIDE),
        Some(CannotSend::SubagentTakesNoFiles)
    );
    let out = window.sends(BESIDE, "Look");
    let started = Went::Subagent("a".into(), "Look".into());
    assert_eq!(went(&out), [(started, Vec::new())]);
    assert_eq!(window.talk_shown(BESIDE).failure, None);
    // It shows in the tab as the subagent will have it.
    let message = message_of(&out);
    assert_eq!(
        window.on_its_way(BESIDE),
        [(message.clone(), "Look".into())]
    );
    assert_eq!(window.refuses(&message, BESIDE), Some(text("Look")));
    assert_eq!(window.state.on_screen.talks().of(BESIDE).launching, None);
}

/// The thread that `out` starts, with its first message.
fn launched(out: &Out) -> (ThreadId, MessageId) {
    let [
        Request::Send {
            send: ToSend::Launch { launch, .. },
            ..
        },
    ] = &out.requests[..]
    else {
        panic!("one thread starts");
    };
    let message = &launch.initial_message.message_id;
    (launch.thread_id.clone(), message.clone())
}

#[test]
fn a_new_thread_shows_its_message_until_it_opens_or_gives_it_back() {
    let (mut window, server) = window();
    window.take(new_thread("project"));
    let place = window.state.talk(MAIN).place;
    let held = with_file("Look", "shot.png");
    let out = window.sends_held(MAIN, held.clone());
    let files = vec!["shot.png".to_owned()];
    assert_eq!(
        went(&out),
        [(Went::Launch("project".into(), "Look".into()), files)]
    );
    let (thread, message) = launched(&out);
    assert_eq!(window.on_its_way(MAIN), [(message.clone(), "Look".into())]);
    assert_eq!(window.refuses(&message, MAIN), Some(held.clone()));
    assert_eq!(window.on_its_way(MAIN), []);
    assert_eq!(window.state.on_screen.talks().of(MAIN).launching, None);
    assert_ne!(thread, launched(&window.sends_held(MAIN, held.clone())).0);

    // Begun again, it no longer shows what it sent, which still comes back there.
    let out = window.sends_held(MAIN, held.clone());
    window.take(new_thread("project"));
    assert_eq!(window.on_its_way(MAIN), []);
    assert_eq!(window.refuses(&launched(&out).1, MAIN), Some(held.clone()));

    // Its message goes along as the thread opens.
    let out = window.sends_held(MAIN, held);
    let (thread, message) = launched(&out);
    let launched = Input::Launched {
        server,
        thread: thread.clone(),
    };
    window.take(launched);
    window.take(Input::Select(Some(thread)));
    window.turned(MAIN, place, text(""));
    assert_eq!(window.on_its_way(MAIN), [(message, "Look".into())]);
}

/// The server says how far the install of the SDK is.
fn sdk(window: &mut Window, server: ServerId, phase: Value) -> Out {
    window.take(Input::ProviderSetup {
        server,
        instance: "codex".into(),
        progress: Progress::Install(serde_json::from_value(phase).unwrap()),
    })
}

/// A window whose server lacks the SDK of its one provider, which Claude has.
fn window_without_sdk() -> (Window, ServerId) {
    let (mut window, home) = window();
    window.config(
        home,
        json!({ "providers": [{
            "instanceId": "codex", "driver": "claudeAgent", "enabled": true, "installed": true,
            "setup": { "canAuthenticate": true, "canInstall": true },
            "status": "ready", "models": [{ "slug": "fake-model", "name": "Fake" }],
        }] }),
    );
    sdk(&mut window, home, json!({ "phase": "idle" }));
    (window, home)
}

#[test]
fn a_message_that_waits_for_the_sdk_shows_and_goes_or_comes_back_once() {
    let (mut window, home) = window_without_sdk();
    let held = with_file("Look", "shot.png");
    let out = window.sends_held(MAIN, held.clone());
    assert!(went(&out).is_empty());
    let asks = |effect: &Effect| matches!(effect, Effect::AskForSdk { .. });
    assert!(out.effects.iter().any(asks));
    assert!(clears(&out, MAIN));
    let [(message, _)] = &window.on_its_way(MAIN)[..] else {
        panic!("it shows as sent");
    };
    let message = message.clone();

    // Declined, it is back, and nothing of it goes later.
    let declined = ClaudeSetupChange::DeclineSdk(key(HOME));
    let out = window.take(Input::ClaudeSetup(declined));
    let [Effect::HeldBack(HeldBack { messages, .. })] = &out.effects[..] else {
        panic!("it is told of");
    };
    assert_eq!(messages[..], [(message.clone(), id("a"))]);
    assert_eq!(window.refuses(&message, MAIN), Some(held.clone()));
    let installed = json!({ "phase": "succeeded", "installedVersion": "0.3.321" });
    assert!(went(&sdk(&mut window, home, installed.clone())).is_empty());

    // It goes once it can, by the connection of then, and comes back once if it is refused.
    sdk(&mut window, home, json!({ "phase": "idle" }));
    window.sends_held(MAIN, held.clone());
    window.sends(MAIN, "And this");
    let (again, out) = window.pairs_again(&[("a", "/a")]);
    assert!(out.effects.is_empty(), "nothing of it went before");
    window.take(select("a"));
    let out = sdk(&mut window, again, installed);
    let said: Vec<Went> = went(&out).into_iter().map(|(went, _)| went).collect();
    assert_eq!(said, [message_to_a("Look"), message_to_a("And this")]);
    let shown = window.on_its_way(MAIN);
    assert_eq!(shown.len(), 2);
    assert_eq!(window.refuses(&shown[0].0, MAIN), Some(held));
    assert!(
        window
            .take(Input::MessageRefused(shown[0].0.clone()))
            .reply
            .is_none()
    );
    assert_eq!(window.on_its_way(MAIN), shown[1..]);
}

fn message_to_a(text: &str) -> Went {
    message("a", text)
}

#[test]
fn what_went_by_a_connection_that_is_no_more_is_looked_for_in_its_thread() {
    let threads = [("a", "/a"), ("b", "/b")];
    let held = with_file("Look", "shot.png");
    for has in [false, true] {
        let (mut window, _) = window();
        let sent = message_of(&window.sends_held(MAIN, held.clone()));
        let from = window.state.talk(MAIN).place;
        window.pairs_again(&threads);
        // Another thread says nothing of it, and it waits where it is.
        window.take(select("b"));
        window.turned(MAIN, from, text(""));
        let stream = window.stream(MAIN);
        assert!(window.tells(stream, came()).effects.is_empty());
        window.goes_with("a", text(""));
        assert_eq!(window.on_its_way(MAIN), [(sent.clone(), "Look".into())]);

        let stream = window.stream(MAIN);
        let out = window.tells(stream, came());
        let sought = Sought::Message(sent.clone());
        let [Effect::LookFor(Pane::Main, looks)] = &out.effects[..] else {
            panic!("it is looked for");
        };
        assert_eq!((looks.len(), &looks[0]), (1, &sought));
        let looked = TalkChange::LookedFor(vec![(sought, has)]);
        let out = window.take(Input::Talk(looked));
        if has {
            assert!(out.effects.is_empty());
            assert!(window.state.pictures().is_empty());
            // It shows as the server's copy, which the view says next.
            assert!(
                window
                    .take(Input::Talk(TalkChange::Echoed(vec![sent])))
                    .effects
                    .is_empty()
            );
        } else {
            // It takes the way back that all others take.
            assert!(matches!(out.effects[..], [Effect::HeldBack(_)]));
            assert_eq!(window.refuses(&sent, MAIN), Some(held.clone()));
        }
        // The thread is asked once.
        assert!(window.tells(stream, came()).effects.is_empty());
    }
}

#[test]
fn a_message_waits_while_its_server_is_not_there() {
    let (mut window, _) = window();
    let held = with_file("Look", "shot.png");
    let sent = message_of(&window.sends_held(MAIN, held.clone()));
    let from = window.state.talk(MAIN).place;
    window.take(Input::ServerLeft);
    window.take(Input::ServerDropped(key(HOME)));
    window.turned(MAIN, from, text(""));
    assert_eq!(window.state.pictures().len(), 1, "it is not dropped");
    window.pairs_again(&[("a", "/a")]);
    window.take(select("a"));
    window.turned(MAIN, None, text(""));
    let stream = window.stream(MAIN);
    window.tells(stream, came());
    window.take(Input::Talk(TalkChange::LookedFor(vec![(
        Sought::Message(sent.clone()),
        false,
    )])));
    assert_eq!(window.refuses(&sent, MAIN), Some(held));
}

#[test]
fn a_thread_that_was_to_start_by_a_connection_that_is_no_more_is_looked_for_in_the_list() {
    for started in [false, true] {
        let (mut window, _) = window();
        window.take(new_thread("project"));
        let from = window.state.talk(MAIN).place;
        let out = window.sends(MAIN, "Look");
        let (thread, sent) = launched(&out);
        let mut threads = vec![("a", "/a")];
        if started {
            threads.push((thread.as_str(), "/a"));
        }
        let (_, out) = window.pairs_again(&threads);
        let back = |effect: &Effect| matches!(effect, Effect::HeldBack(_));
        assert_eq!(out.effects.iter().any(back), !started);
        window.turned(MAIN, from.clone(), text(""));
        let out = window.take(Input::MessageRefused(sent));
        if started {
            // The server has it.
            assert!(out.reply.is_none());
        } else {
            window.take(new_thread("project"));
            assert_eq!(window.turned(MAIN, None, text("")), text("Look"));
        }
    }
}

#[test]
fn an_edit_by_a_connection_that_is_no_more_is_looked_for_too() {
    for has in [false, true] {
        let (mut window, _) = window();
        let stream = window.stream(MAIN);
        window.tells(stream, queue(&[("one", "One")]));
        let ask = EditAsk::Begin {
            run: RunId("one".into()),
            held: text(""),
        };
        window.take(Input::Talk(TalkChange::Edit { stream, ask }));
        window.sends(MAIN, "One, at length");
        window.pairs_again(&[("a", "/a")]);
        window.take(select("a"));
        let stream = window.stream(MAIN);
        let out = window.tells(stream, came());
        let [Effect::LookFor(Pane::Main, sought)] = &out.effects[..] else {
            panic!("it is looked for");
        };
        let [Sought::Edit { run, text, .. }] = &sought[..] else {
            panic!("only the edit is");
        };
        assert_eq!((run.0.as_str(), text.as_str()), ("one", "One, at length"));
        let looked = TalkChange::LookedFor(vec![(sought[0].clone(), has)]);
        let out = window.take(Input::Talk(looked));
        assert_eq!(
            matches!(out.effects[..], [Effect::ComposeOver(Pane::Main, _)]),
            !has
        );
    }
}

/// Goes to the server at [`AWAY`], which is the one at [`HOME`] by another address: it lists
/// the same threads, and that at [`HOME`] is still followed. Opens `a` there, and gives what
/// follows as that came.
fn goes_to_the_same_by_another_address(window: &mut Window) -> Out {
    let from = window.state.talk(MAIN).place;
    let away = window.follow(AWAY, "away");
    window.take(Input::ServerLeft);
    window.turned(MAIN, from, text(""));
    window.take(Input::ServerShown(key(AWAY)));
    window.link(away, Link::Connected);
    window.shell(away, listing(&[("a", "/a")]));
    window.shell(away, json!({ "kind": "synchronized" }));
    window.take(select("a"));
    window.turned(MAIN, None, text(""));
    let stream = window.stream(MAIN);
    window.tells(stream, came())
}

#[test]
fn a_message_by_a_connection_that_is_still_there_waits_for_the_answer_of_that() {
    let held = with_file("Look", "shot.png");
    for taken in [true, false] {
        let (mut window, home) = window();
        let out = window.sends_held(MAIN, held.clone());
        let looked = goes_to_the_same_by_another_address(&mut window);
        assert!(looked.effects.is_empty(), "nothing is lost");
        assert_eq!(window.state.pictures().len(), 1);
        if taken {
            window.take(command_answered(
                home,
                command_of(&out).id().clone(),
                Some(9),
            ));
            assert!(window.state.pictures().is_empty());
        } else {
            let back = window.refuses(&message_of(&out), MAIN);
            assert_eq!(back, Some(held.clone()));
        }
    }
}

#[test]
fn an_edit_by_a_connection_that_is_still_there_waits_for_the_answer_of_that() {
    for taken in [true, false] {
        let (mut window, home) = window();
        let stream = window.stream(MAIN);
        window.tells(stream, queue(&[("one", "One")]));
        let ask = EditAsk::Begin {
            run: RunId("one".into()),
            held: text(""),
        };
        window.take(Input::Talk(TalkChange::Edit { stream, ask }));
        let out = window.sends(MAIN, "One, at length");
        let [Request::Dispatch { command, .. }] = &out.requests[..] else {
            panic!("the edit goes");
        };
        let looked = goes_to_the_same_by_another_address(&mut window);
        assert!(looked.effects.is_empty(), "nothing is lost");
        let out = window.take(command_answered(
            home,
            command.id().clone(),
            taken.then_some(9),
        ));
        let back = matches!(out.effects[..], [Effect::ComposeOver(Pane::Main, _)]);
        assert_eq!(back, !taken);
    }
}

#[test]
fn an_answer_from_a_server_that_is_not_on_screen_ends_what_waits_for_it_alone() {
    let (mut window, home) = window();
    let sent = window.sends_held(MAIN, with_file("Look", "shot.png"));
    let command = command_of(&sent);
    let away = window.follow(AWAY, "away");
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(AWAY)));
    window.take(new_thread("project"));
    let out = window.take(Input::Launched {
        server: home,
        thread: id("elsewhere"),
    });
    assert!(out.requests.is_empty() && out.effects.is_empty());
    window.take(command_answered(home, command.id().clone(), Some(3)));
    assert!(window.state.pictures().is_empty());
    // It opens nothing here, also as this server lists one of that name.
    window.shell(away, listing(&[("elsewhere", "/a")]));
    assert_eq!(window.state.selected(), None);
}

#[test]
fn a_picture_is_one_of_the_state_only_while_that_has_its_file() {
    let (mut window, _) = window();
    let ids = |window: &Window| {
        window
            .state
            .pictures()
            .into_iter()
            .collect::<Vec<PictureId>>()
    };
    let out = window.sends_held(MAIN, with_file("Look", "shot.png"));
    assert_eq!(ids(&window).len(), 1);
    window.refuses(&message_of(&out), MAIN);
    assert_eq!(ids(&window), []);
}
