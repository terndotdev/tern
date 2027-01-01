//! A draft is in one place at any time: in a composer, or kept for where it was typed.

use std::sync::Arc;

use tern_composer::drafts::Draft;
use tern_connections::servers::ServerProject;
use tern_conversation::QueuedText;
use tern_conversation::facts::Facts;
use tern_core::panel::PanelTab;
use tern_protocol::command::Command;
use tern_protocol::ids::RunId;

use super::super::super::{
    Compose, DraftPlace, EditAsk, File, Pane, PicksFor, QueueNotice, Reply, TabChange, TakesPicked,
    TalkChange,
};
use super::answers::{file, questions};
use super::beside::{id, listing, select};
use super::talk::{came, window_of_two};
use super::*;

pub(super) fn text(text: &str) -> Draft<File> {
    Draft {
        text: text.into(),
        attachments: Vec::new(),
    }
}

pub(super) fn with_file(said: &str, name: &str) -> Draft<File> {
    Draft {
        text: said.into(),
        attachments: vec![file(name, true)],
    }
}

pub(super) fn queue(queued: &[(&str, &str)]) -> Facts {
    let queued = queued.iter().map(|(run, text)| QueuedText {
        run: RunId((*run).into()),
        text: (*text).into(),
        has_attachments: false,
        now: None,
    });
    Facts {
        working: true,
        queued: queued.collect::<Arc<[_]>>(),
        ..came()
    }
}

impl Window {
    /// Where the composer of `pane` is to be.
    fn place(&self, pane: Pane) -> Option<DraftPlace> {
        self.state.talk(pane).place
    }

    /// Has the composer of `pane` go `from` a place where it `held` this to where it is to be,
    /// as the window does after each input. Gives what it holds then.
    pub(super) fn turned(
        &mut self,
        pane: Pane,
        from: Option<DraftPlace>,
        held: Draft<File>,
    ) -> Draft<File> {
        let out = self.take(Input::Talk(TalkChange::Turned { pane, from, held }));
        assert!(out.effects.is_empty() && out.requests.is_empty());
        let Some(Reply::Draft(draft)) = out.reply else {
            panic!("it gets what is kept there");
        };
        draft
    }

    /// Goes to the thread `to` with `held` in the composer, and gives what it holds then.
    pub(super) fn goes_with(&mut self, to: &str, held: Draft<File>) -> Draft<File> {
        let from = self.place(Pane::Main);
        self.take(select(to));
        self.turned(Pane::Main, from, held)
    }

    fn ask_edit(&mut self, ask: EditAsk) -> Out {
        let stream = self.stream(Pane::Main);
        self.take(Input::Talk(TalkChange::Edit { stream, ask }))
    }

    fn begin(&mut self, run: &str, held: Draft<File>) -> Out {
        let run = RunId(run.into());
        self.ask_edit(EditAsk::Begin { run, held })
    }

    fn editing(&self) -> Option<String> {
        let shown = self.talk_shown(Pane::Main);
        shown.composer.editing.map(|run| run.0)
    }

    /// Gives `draft` back to `place`, which was sent as number `order`.
    fn give_back(&mut self, pane: Pane, place: DraftPlace, order: u64, draft: Draft<File>) -> Out {
        let mut out = Out::nothing();
        self.state.give_draft_back(pane, place, (order, draft));
        self.state.offer_returned(&mut out);
        out
    }

    /// Has the composer of `pane`, which `held` this, take what came back to it, and gives
    /// what it holds then.
    pub(super) fn brings_back(&mut self, pane: Pane, mut held: Draft<File>) -> Draft<File> {
        let files = held.attachments.iter().map(|file| file.id.clone());
        let out = self.take(Input::Talk(TalkChange::BringBack {
            pane,
            text: held.text.clone(),
            files: files.collect(),
        }));
        assert!(out.effects.is_empty() && out.requests.is_empty());
        let Some(Reply::Returned(back)) = out.reply else {
            panic!("it hears what goes where");
        };
        for insertion in back {
            held.text.replace_range(insertion.at, &insertion.text);
            let at = insertion.files_at;
            held.attachments.splice(at..at, insertion.files);
        }
        held
    }
}

/// What the main composer holds by `out`.
#[track_caller]
fn composed(out: Out) -> Draft<File> {
    let mut effects = out.effects.into_iter();
    let (Some(Effect::Compose(composed)), None) = (effects.next(), effects.next()) else {
        panic!("the composer holds something else");
    };
    let Compose { pane, text, files } = composed;
    assert_eq!(pane, Pane::Main);
    Draft {
        text: text.unwrap(),
        attachments: files.unwrap(),
    }
}

#[test]
fn each_place_keeps_its_own_draft_and_its_pictures() {
    let (mut window, _) = window_of_two();
    let mine = with_file("For a", "shot.png");
    let picture = mine.attachments[0].preview.unwrap();
    assert_eq!(window.goes_with("b", mine.clone()), text(""));
    assert_eq!(window.state.pictures(), [picture].into());
    assert_eq!(window.goes_with("a", text("For b")), mine);
    assert!(window.state.pictures().is_empty(), "the composer has it");
    assert_eq!(window.goes_with("b", text(" ")), text("For b"));
}

#[test]
fn the_composer_of_the_panel_keeps_its_own() {
    let (mut window, _) = window_of_two();
    let from = window.place(Pane::Beside);
    assert_eq!(from, Some(DraftPlace::Thread(id("child"))));
    window.tab(TabChange::Close(PanelTab::Subagent(id("child"))));
    assert_eq!(window.place(Pane::Beside), None);
    window.turned(Pane::Beside, from, text("For the child"));
    // The same thread in the main one has another.
    assert_eq!(window.goes_with("child", text("")), text(""));
    window.goes_with("a", text(""));
    window.tab(TabChange::Open(PanelTab::Subagent(id("child"))));
    let draft = window.turned(Pane::Beside, None, text(""));
    assert_eq!(draft, text("For the child"));
}

#[test]
fn a_new_thread_has_its_draft_by_its_server_and_project() {
    let (mut window, server) = window_of_two();
    window.shell(server, project(2, "other", "/other"));
    let from = window.place(Pane::Main);
    window.take(new_thread("project"));
    let place = window.place(Pane::Main);
    let project = ServerProject::new(key(HOME), ProjectId("project".into()));
    assert_eq!(place, Some(DraftPlace::New(project)));
    window.turned(Pane::Main, from, text(""));

    // Nowhere for a moment, the same new thread is still the one there.
    window.take(Input::Select(None));
    assert_eq!(window.place(Pane::Main), place);
    window.take(new_thread("other"));
    assert_eq!(
        window.turned(Pane::Main, place.clone(), text("Here")),
        text("")
    );

    // On its server alone.
    let other = window.place(Pane::Main);
    window.take(Input::ServerLeft);
    assert_eq!(window.place(Pane::Main), None);
    assert_eq!(window.turned(Pane::Main, other, text("There")), text(""));
    window.take(Input::ServerShown(key(HOME)));
    window.take(new_thread("project"));
    assert_eq!(window.turned(Pane::Main, None, text("")), text("Here"));
}

#[test]
fn what_was_typed_goes_along_unless_something_waits_there() {
    let (mut window, server) = window_of_two();
    for (sequence, name) in [(2, "one"), (3, "two"), (4, "three")] {
        window.shell(server, project(sequence, name, "/a"));
    }
    let carries = |project: &str| Input::Draft {
        project: ProjectId(project.into()),
        carries: true,
    };
    let go = |window: &mut Window, input: Input, held: Draft<File>| {
        let from = window.place(Pane::Main);
        window.take(input);
        window.turned(Pane::Main, from, held)
    };
    // Not from a thread.
    assert_eq!(go(&mut window, carries("one"), text("Its own")), text(""));
    let mine = with_file("Mine", "shot.png");
    assert_eq!(go(&mut window, carries("two"), mine.clone()), mine);
    assert_eq!(go(&mut window, new_thread("one"), mine.clone()), text(""));
    assert_eq!(go(&mut window, carries("two"), text("More")), mine);
    assert_eq!(go(&mut window, new_thread("one"), mine), text("More"));
    // The same one again takes nothing along later.
    window.take(carries("one"));
    assert_eq!(go(&mut window, new_thread("three"), text("Here")), text(""));
}

/// Two drafts that came back, and what a composer holds that had `Since` with a file of its
/// own before.
fn one_and_two() -> ([Draft<File>; 2], Draft<File>, Draft<File>) {
    let sent = [with_file("One", "a.png"), with_file("Two", "b.png")];
    let since = with_file("Since", "mine.md");
    let drafts = [&since, &sent[0], &sent[1]];
    let all = Draft {
        text: "Since\n\nOne\n\nTwo".into(),
        attachments: drafts.map(|draft| draft.attachments[0].clone()).into(),
    };
    (sent, since, all)
}

#[test]
fn what_did_not_go_comes_back_below_what_was_typed_since() {
    let pane = Pane::Main;
    let place = |thread: &str| DraftPlace::Thread(id(thread));
    for orders in [[1, 2], [2, 1]] {
        let ([one, two], since, all) = one_and_two();
        let sent = orders.map(|order| (order, if order == 1 { &one } else { &two }));
        let (mut window, _) = window_of_two();

        // The composer takes them one by one.
        let mut held = since.clone();
        for (order, draft) in sent {
            let out = window.give_back(pane, place("a"), order, draft.clone());
            assert!(matches!(out.effects[..], [Effect::DraftBack(Pane::Main)]));
            held = window.brings_back(pane, held);
        }
        assert_eq!(held, all, "{orders:?}");
        // Nothing of them stays.
        assert_eq!(window.brings_back(pane, held.clone()), held);
        assert!(window.state.pictures().is_empty());

        // The user leaves before it could.
        for (order, draft) in sent {
            window.give_back(pane, place("a"), order, draft.clone());
        }
        assert_eq!(window.state.pictures().len(), 2);
        assert_eq!(window.goes_with("b", since.clone()), text(""));
        // And one that comes back to where they are not.
        for (order, draft) in sent {
            let out = window.give_back(pane, place("c"), order, draft.clone());
            assert!(out.effects.is_empty());
        }
        assert_eq!(window.goes_with("a", text("")), all, "{orders:?}");
        let both = window.goes_with("c", text(""));
        assert_eq!(both.text, "One\n\nTwo", "{orders:?}");
        assert!(window.state.pictures().is_empty());
    }

    // Where the user went on with the first that came back.
    let ([one, two], ..) = one_and_two();
    let (mut window, _) = window_of_two();
    window.give_back(pane, place("a"), 1, one);
    let mut held = window.brings_back(pane, text(""));
    held.text.push_str(", at length");
    window.give_back(pane, place("a"), 2, two);
    let held = window.brings_back(pane, held);
    assert_eq!(held.text, "One, at length\n\nTwo");
    assert_eq!(held.attachments.len(), 2);
}

#[test]
fn what_did_not_go_waits_until_the_edit_of_a_queued_message_is_over() {
    let pane = Pane::Main;
    let place = || DraftPlace::Thread(id("a"));
    type End = fn(&mut Window) -> Draft<File>;
    let ends: [(&str, End); 4] = [
        ("cancelled", |window| {
            composed(window.ask_edit(EditAsk::Cancel))
        }),
        ("saved", |window| {
            composed(window.ask_edit(EditAsk::Save("One, at length".into())))
        }),
        ("overtaken", |window| {
            let stream = window.stream(Pane::Main);
            window.tells(stream, queue(&[]));
            let (pane, text) = (Pane::Main, "Queued".to_owned());
            composed(window.take(Input::Talk(TalkChange::EditOvertaken { pane, text })))
        }),
        ("left", |window| {
            window.goes_with("b", text("Queued, at length"));
            window.goes_with("a", text(""))
        }),
    ];
    for (how, end) in ends {
        let ([one, two], since, all) = one_and_two();
        let (mut window, _) = window_of_two();
        let stream = window.stream(pane);
        window.tells(stream, queue(&[("queued", "Queued")]));
        window.begin("queued", since);
        for (order, draft) in [(2, two), (1, one)] {
            let out = window.give_back(pane, place(), order, draft);
            assert!(out.effects.is_empty(), "the edit has the composer");
        }
        // Nor does one that was about to.
        let edit = text("Queued, at len");
        assert_eq!(window.brings_back(pane, edit.clone()), edit);
        assert_eq!(window.state.pictures().len(), 3);
        assert_eq!(end(&mut window), all, "{how}");
        assert!(window.state.pictures().is_empty(), "{how}");
    }
}

#[test]
fn what_did_not_go_waits_until_no_question_has_the_composer() {
    let pane = Pane::Main;
    let place = || DraftPlace::Thread(id("a"));
    let asked = || questions("request", &["first"]);
    let dead = || {
        let mut asked = asked();
        let mut waiting = asked.questions.to_vec();
        waiting[0].can_respond = false;
        asked.questions = waiting.into();
        asked
    };
    let connects = |window: &mut Window, server| {
        let link = Link::Connecting;
        window.take(Input::Linked { server, link })
    };
    type End<'a> = &'a dyn Fn(&mut Window, ServerId) -> Out;
    let ends: [(&str, End<'_>); 4] = [
        // As it was answered, was withdrawn or its run stopped.
        ("it is over", &|window, _| {
            window.tells(window.stream(pane), came())
        }),
        ("nobody takes an answer any more", &|window, _| {
            window.tells(window.stream(pane), dead())
        }),
        ("the next one is over too", &|window, _| {
            let next = questions("next", &["first"]);
            assert!(window.tells(window.stream(pane), next).effects.is_empty());
            window.tells(window.stream(pane), came())
        }),
        ("the thread came again without it", &|window, server| {
            assert!(connects(window, server).effects.is_empty());
            window.tells(window.stream(pane), came())
        }),
    ];
    for (how, end) in ends {
        let (mut window, server) = window_of_two();
        window.tells(window.stream(pane), asked());
        let came = window.give_back(pane, place(), 1, with_file("One", "a.png"));
        assert!(came.effects.is_empty(), "{how}");
        let answer = text("Because");
        assert_eq!(window.brings_back(pane, answer.clone()), answer, "{how}");
        assert_eq!(window.state.pictures().len(), 1);
        let out = end(&mut window, server);
        let back = |effect: &&Effect| matches!(effect, Effect::DraftBack(Pane::Main));
        assert_eq!(out.effects.iter().filter(back).count(), 1, "{how}");
        let held = window.brings_back(pane, answer);
        assert_eq!(held.text, "Because\n\nOne", "{how}");
        assert_eq!(held.attachments.len(), 1, "{how}");
    }

    // The same one is there again with its thread, so it goes on waiting.
    let (mut window, server) = window_of_two();
    window.tells(window.stream(pane), asked());
    window.give_back(pane, place(), 1, text("One"));
    connects(&mut window, server);
    let out = window.tells(window.stream(pane), asked());
    assert!(matches!(out.effects[..], [Effect::AnswerCarried(..)]));
    assert_eq!(window.brings_back(pane, text("")), text(""));
    // A thread that is gone is left, and has it with its draft should it be there again.
    window.shell(server, listing(&[("b", "/a")]));
    let draft = window.turned(pane, Some(place()), text("Because"));
    assert_eq!(draft, text(""));
    window.shell(server, listing(&[("a", "/a"), ("b", "/a")]));
    // What was the answer is one until the thread says that nothing waits.
    let draft = window.goes_with("a", text(""));
    assert_eq!(draft, text("Because"));
    let out = window.tells(window.stream(pane), came());
    assert!(matches!(out.effects[..], [Effect::DraftBack(Pane::Main)]));
    assert_eq!(window.brings_back(pane, draft), text("Because\n\nOne"));
}

#[test]
fn what_did_not_go_waits_for_a_question_also_as_the_user_goes_away_and_back() {
    let pane = Pane::Main;
    let place = || DraftPlace::Thread(id("a"));
    let asked = || questions("request", &["first"]);
    let (mut window, server) = window_of_two();
    window.tells(window.stream(pane), asked());
    window.give_back(pane, place(), 1, text("One"));
    let mut rows = listing(&[("a", "/a"), ("b", "/a")]);
    rows["snapshot"]["threads"][0]["pendingRuntimeRequest"] = json!({
        "id": "request", "kind": "user_input", "createdAt": "2026-12-01T12:00:00Z",
    });
    window.shell_out(server, rows);
    assert_eq!(window.goes_with("b", text("Because")), text(""));
    // The server says of the thread that something waits before the thread is there.
    assert_eq!(window.goes_with("a", text("")), text("Because"));
    let out = window.tells(window.stream(pane), asked());
    assert!(matches!(out.effects[..], [Effect::AnswerCarried(..)]));
    assert_eq!(window.goes_with("b", text("Because")), text(""));
    assert_eq!(window.goes_with("a", text("")), text("Because"));
    let out = window.tells(window.stream(pane), came());
    assert!(matches!(out.effects[..], [Effect::DraftBack(Pane::Main)]));
    let held = window.brings_back(pane, text("Because"));
    assert_eq!(held, text("Because\n\nOne"));

    // Nor does the end of an edit put it in what is the answer by then.
    window.tells(window.stream(pane), queue(&[("queued", "Queued")]));
    window.begin("queued", text("Mine"));
    window.give_back(pane, place(), 2, text("Two"));
    let both = Facts {
        queued: queue(&[("queued", "Queued")]).queued,
        ..asked()
    };
    window.tells(window.stream(pane), both);
    assert_eq!(composed(window.ask_edit(EditAsk::Cancel)), text("Mine"));
    window.tells(window.stream(pane), came());
    let held = window.brings_back(pane, text("Mine"));
    assert_eq!(held, text("Mine\n\nTwo"));
}

#[test]
fn an_edit_gives_the_composer_back_what_it_held() {
    let (mut window, _) = window_of_two();
    let stream = window.stream(Pane::Main);
    let mine = with_file("Mine", "shot.png");
    window.tells(stream, queue(&[("one", "One"), ("two", "Two")]));
    assert!(window.begin("gone", mine.clone()).effects.is_empty());
    assert_eq!(composed(window.begin("one", mine.clone())), text("One"));
    assert_eq!(window.editing().as_deref(), Some("one"));
    assert_eq!(window.state.pictures().len(), 1);
    // Another one takes its place, and the first draft stays.
    assert_eq!(
        composed(window.begin("two", text("One, at length"))),
        text("Two")
    );
    assert_eq!(composed(window.ask_edit(EditAsk::Cancel)), mine);
    assert_eq!(window.editing(), None);
    assert!(window.ask_edit(EditAsk::Cancel).effects.is_empty(), "once");

    window.begin("one", mine.clone());
    let mut saved = window.ask_edit(EditAsk::Save("One, at length".into()));
    let Some(Request::Dispatch { command, .. }) = saved.requests.pop() else {
        panic!("the edit goes");
    };
    assert!(matches!(
        *command,
        Command::QueuedRunEdit { run_id, text, .. } if run_id.0 == "one" && text == "One, at length"
    ));
    assert_eq!(composed(saved), mine);
    // The same text is none.
    window.begin("one", text(""));
    assert!(
        window
            .ask_edit(EditAsk::Save("One".into()))
            .requests
            .is_empty()
    );

    // A question has the composer.
    let asked = Facts {
        queued: queue(&[("one", "One")]).queued,
        ..questions("request", &["first"])
    };
    window.tells(stream, asked);
    assert!(window.begin("one", text("")).effects.is_empty());
}

#[test]
fn an_edit_ends_as_its_message_leaves_the_queue_or_the_user_leaves_the_thread() {
    let (mut window, server) = window_of_two();
    let pane = Pane::Main;
    let overtaken = |window: &mut Window, text: &str| {
        let text = text.to_owned();
        window.take(Input::Talk(TalkChange::EditOvertaken { pane, text }))
    };
    let notice = |window: &Window| window.talk_shown(pane).queue_notice;
    let stream = window.stream(pane);
    for (typed, kept, says) in [
        (
            "One, at length",
            "One, at length\n\nMine",
            QueueNotice::Kept,
        ),
        ("One", "Mine", QueueNotice::Discarded),
    ] {
        window.tells(stream, queue(&[("one", "One")]));
        window.begin("one", text("Mine"));
        assert_eq!(notice(&window), None);
        assert!(
            overtaken(&mut window, typed).effects.is_empty(),
            "it waits still"
        );
        let out = window.tells(stream, queue(&[("two", "Two")]));
        assert!(matches!(
            out.effects[..],
            [Effect::EditOvertaken(Pane::Main)]
        ));
        let out = overtaken(&mut window, typed);
        let held = match says {
            // The composer goes on with the text that it holds, and takes the draft below it.
            QueueNotice::Kept => {
                assert!(matches!(out.effects[..], [Effect::DraftBack(Pane::Main)]));
                window.brings_back(pane, text(typed))
            }
            QueueNotice::Discarded => composed(out),
        };
        assert_eq!(held, text(kept));
        assert_eq!(notice(&window), Some(says));
    }

    // A new stream starts without a queue.
    window.tells(stream, queue(&[("one", "One")]));
    window.begin("one", text("Mine"));
    let link = Link::Connecting;
    let out = window.take(Input::Linked { server, link });
    assert!(matches!(
        out.effects[..],
        [Effect::EditOvertaken(Pane::Main)]
    ));
    overtaken(&mut window, "One");

    // Its text stays behind, and the draft with its thread.
    let stream = window.stream(pane);
    window.tells(stream, queue(&[("one", "One")]));
    window.begin("one", text("Mine"));
    assert_eq!(window.goes_with("b", text("One, at length")), text(""));
    assert_eq!((window.editing(), notice(&window)), (None, None));
    assert_eq!(window.goes_with("a", text("")), text("Mine"));
}

#[test]
fn an_edit_that_was_refused_comes_back_over_what_is_there() {
    let pane = Pane::Main;
    let (mut window, home) = window_of_two();
    // Saves an edit, and gives how its server answers it.
    let save = |window: &mut Window, held: Draft<File>| {
        let stream = window.stream(pane);
        window.tells(stream, queue(&[("one", "One")]));
        window.begin("one", held);
        let mut out = window.ask_edit(EditAsk::Save("One, at length".into()));
        let Some(Request::Dispatch { command, .. }) = out.requests.pop() else {
            panic!("the edit goes");
        };
        move |taken| command_answered(home, command.id().clone(), taken)
    };
    let answer = save(&mut window, text(""));
    let out = window.take(answer(None));
    assert!(matches!(out.effects[..], [Effect::DraftBack(Pane::Main)]));
    let since = with_file(" Since", "shot.png");
    let held = window.brings_back(pane, since.clone());
    assert_eq!(held.text, "One, at length\n\n Since");
    assert_eq!(held.attachments, since.attachments);
    assert!(window.take(answer(None)).effects.is_empty(), "once");

    // While a question has the composer it waits, as a message that comes back does.
    let answer = save(&mut window, text(""));
    let stream = window.stream(pane);
    window.tells(stream, questions("request", &["first"]));
    assert!(window.take(answer(None)).effects.is_empty());
    let out = window.tells(stream, came());
    assert!(matches!(out.effects[..], [Effect::DraftBack(Pane::Main)]));
    let held = window.brings_back(pane, text(""));
    assert_eq!(held, text("One, at length"));

    let answer = save(&mut window, text(""));
    assert!(window.take(answer(Some(1))).effects.is_empty());

    // Over what the composer held before another edit.
    let mine = with_file("Mine", "shot.png");
    let over = Draft {
        text: "One, at length\n\nMine".into(),
        ..mine.clone()
    };
    let answer = save(&mut window, text(""));
    window.begin("one", mine.clone());
    assert!(window.take(answer(None)).effects.is_empty());
    assert_eq!(composed(window.ask_edit(EditAsk::Cancel)), over);

    // And where it was typed, whatever the user went to since.
    let answer = save(&mut window, text(""));
    assert_eq!(window.goes_with("b", mine.clone()), text(""));
    assert!(window.take(answer(None)).effects.is_empty());
    assert_eq!(window.goes_with("a", text("For b")), over);
    let answer = save(&mut window, text(""));
    let from = window.place(pane);
    window.take(Input::ServerLeft);
    window.turned(pane, from, text(""));
    assert!(window.take(answer(None)).effects.is_empty());
    window.take(Input::ServerShown(key(HOME)));
    window.take(select("a"));
    assert_eq!(window.turned(pane, None, text("")), text("One, at length"));
}

#[test]
fn a_file_is_read_to_its_end_where_its_draft_waits() {
    let (mut window, _) = window_of_two();
    let stream = window.stream(Pane::Main);
    window.tells(stream, queue(&[("one", "One")]));
    let read = file("notes.md", false);
    let id = read.id.clone();
    let held = Draft {
        text: "Look".into(),
        attachments: vec![read],
    };
    window.begin("one", held);
    let result = tern_composer::attachments::attach("notes.md", b"# Notes".to_vec());
    window.take(Input::Talk(TalkChange::FileRead {
        file: id,
        result,
        preview: None,
    }));
    let draft = composed(window.ask_edit(EditAsk::Cancel));
    assert_eq!(draft.attachments[0].size_bytes(), Some(7));
}

#[test]
fn a_file_is_read_to_its_end_where_its_draft_waits_to_come_back() {
    let (mut window, _) = window_of_two();
    let pane = Pane::Main;
    let stream = window.stream(pane);
    let edited = "One, at length";
    for is_asked in [false, true] {
        window.tells(stream, queue(&[("one", "One")]));
        let read = file("notes.md", false);
        let id = read.id.clone();
        let held = Draft {
            text: "Look".into(),
            attachments: vec![read],
        };
        window.begin("one", held);
        // The run of the message starts, and what was there waits for the composer, which an
        // input method or a question has.
        window.tells(stream, came());
        let overtaken = TalkChange::EditOvertaken {
            pane,
            text: edited.into(),
        };
        window.take(Input::Talk(overtaken));
        if is_asked {
            window.tells(stream, questions("request", &["first"]));
        }
        let result = tern_composer::attachments::attach("notes.md", b"# Notes".to_vec());
        window.take(Input::Talk(TalkChange::FileRead {
            file: id,
            result,
            preview: None,
        }));
        window.tells(stream, came());
        let back = window.brings_back(pane, text(edited));
        assert_eq!(back.text, "One, at length\n\nLook");
        assert_eq!(back.attachments[0].size_bytes(), Some(7), "{is_asked}");
    }
}

#[test]
fn picked_files_go_to_the_conversation_that_they_were_picked_for() {
    let pane = Pane::Main;
    let names = ["notes.md".to_owned(), "shot.png".to_owned()];
    let picks = |window: &Window| {
        let place = window.place(pane).unwrap();
        window.state.picks_for(pane, place).unwrap()
    };
    let picked = |window: &mut Window, picks: PicksFor| {
        let names = names.to_vec();
        let out = window.take(Input::Talk(TalkChange::Picked { picks, names }));
        assert!(out.effects.is_empty() && out.requests.is_empty());
        let reply = out.reply?;
        let Reply::Picked(takes) = reply else {
            panic!("it hears what takes them: {reply:?}");
        };
        Some(takes)
    };
    let listing_without_a = || listing(&[("b", "/b"), ("child", "/child")]);

    // The conversation is there still.
    let (mut window, _) = window_of_two();
    let asked = picks(&window);
    assert_eq!(picked(&mut window, asked), Some(TakesPicked::Composer));

    // It is another one by then, of this server or of another.
    for away in [false, true] {
        let (mut window, home) = window_of_two();
        let asked = picks(&window);
        window.goes_with("b", text("See"));
        if away {
            window.follow(AWAY, "token");
            window.take(Input::ServerShown(key(AWAY)));
        }
        let Some(TakesPicked::Draft(files)) = picked(&mut window, asked) else {
            panic!("its draft takes them");
        };
        let result = tern_composer::attachments::attach(&names[0], b"# Notes".to_vec());
        window.take(Input::Talk(TalkChange::FileRead {
            file: files[0].clone(),
            result,
            preview: None,
        }));
        if away {
            window.take(Input::ServerShown(key(HOME)));
            window.link(home, Link::Connected);
        }
        let held = window.goes_with("a", text(""));
        let ids = held.attachments.iter().map(|file| &file.id);
        assert!(ids.eq(&files));
        let chips = held.attachments.iter().map(|file| file.chip() + " ");
        assert_eq!(held.text, format!("See {}", chips.collect::<String>()));
        let sizes = held.attachments.iter().map(|file| file.size_bytes());
        assert!(sizes.eq([Some(7), None]), "the other is read still");
    }

    // It is gone by then, or its server is.
    let (mut window, home) = window_of_two();
    let asked = picks(&window);
    window.goes_with("b", text("See"));
    window.shell(home, listing_without_a());
    assert_eq!(picked(&mut window, asked), None);
    let asked = picks(&window);
    window.take(Input::ServerDropped(key(HOME)));
    assert_eq!(picked(&mut window, asked), None);

    // Before the list of the server is whole, and for one that the lists leave out, not
    // being listed says nothing.
    let (mut window, _) = window_of_two();
    let asked = picks(&window);
    window.goes_with("b", text(""));
    window.follow(HOME, "another");
    assert!(matches!(
        picked(&mut window, asked),
        Some(TakesPicked::Draft(_))
    ));
    let (mut window, _) = window_of_two();
    window.take(Input::SelectUnlisted {
        thread: id("worker"),
        title: "Worker".into(),
        parent: Some(id("a")),
    });
    let asked = picks(&window);
    window.goes_with("b", text(""));
    assert!(matches!(
        picked(&mut window, asked),
        Some(TakesPicked::Draft(_))
    ));
}
