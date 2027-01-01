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
    Compose, DraftPlace, EditAsk, File, Pane, QueueNotice, Reply, TabChange, TalkChange,
};
use super::answers::{file, questions};
use super::beside::{id, select};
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
        shown.editing.map(|run| run.0)
    }

    fn give_back(&mut self, pane: Pane, place: DraftPlace, draft: Draft<File>) -> Out {
        let mut out = Out::nothing();
        self.state.give_draft_back(pane, place, draft, &mut out);
        out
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

#[test]
fn what_did_not_go_comes_back_unless_something_was_typed_since() {
    let (mut window, _) = window_of_two();
    let place = |thread: &str| DraftPlace::Thread(id(thread));
    for room in [true, false] {
        let out = window.give_back(Pane::Main, place("a"), text("Failed"));
        assert!(matches!(out.effects[..], [Effect::DraftBack(Pane::Main)]));
        let pane = Pane::Main;
        let out = window.take(Input::Talk(TalkChange::BringBack { pane, room }));
        if room {
            assert_eq!(composed(out), text("Failed"));
        } else {
            assert!(out.effects.is_empty());
        }
    }
    // Nothing of it stays, and one from elsewhere waits there.
    let out = window.give_back(Pane::Main, place("b"), text("From b"));
    assert!(out.effects.is_empty());
    assert_eq!(window.goes_with("b", text("")), text("From b"));
    assert_eq!(window.goes_with("a", text("Since")), text(""));
    window.give_back(Pane::Main, place("b"), text("Late"));
    assert_eq!(window.goes_with("b", text("")), text("Since"));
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
        assert_eq!(composed(overtaken(&mut window, typed)), text(kept));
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
        move |taken| Input::CommandAnswered {
            server: home,
            command: command.id().clone(),
            taken,
        }
    };
    let answer = save(&mut window, text(""));
    let out = window.take(answer(None));
    let [Effect::ComposeOver(Pane::Main, back)] = &out.effects[..] else {
        panic!("the composer gets it");
    };
    assert_eq!(back, "One, at length");
    assert!(window.take(answer(None)).effects.is_empty(), "once");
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
