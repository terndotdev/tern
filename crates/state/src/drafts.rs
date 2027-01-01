//! What the user typed and attached but did not send. A composer on screen holds its own: the
//! state has it only while no composer shows its place, or shows something else there, which
//! is a queued message being edited. So it is in one place at any time.

use std::collections::{HashMap, HashSet};

use tern_composer::drafts::{Draft, Drafts};
use tern_composer::queued_edit::QueuedEdit;
use tern_composer::returned::Returned;
use tern_connections::servers::{ServerKey, ServerProject};
use tern_core::Shell;
use tern_protocol::command::Command;
use tern_protocol::ids::{CommandId, RunId, ThreadId};

use super::answers::File;
use super::pictures::PictureId;
use super::sending::Sought;
use super::talk::Of;
use super::{Compose, Effect, Out, Pane, Reply, Server, ServerId, State};

/// Where a draft belongs. A composer is at one at a time, or at none.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DraftPlace {
    Thread(ThreadId),
    /// The new thread that is about to start in this project, which stands for none where
    /// that is its server's No project.
    New(ServerProject),
    /// The new subagent that this thread is about to start.
    NewSubagent(ThreadId),
}

/// Whose composer the user picks files for, as of when they were asked for them
/// ([`State::picks_for`]).
pub struct PicksFor {
    server: ServerKey,
    pane: Pane,
    place: DraftPlace,
    /// Whether the server listed it then. One that the lists leave out may be there still.
    is_listed: bool,
}

/// What takes the files that the user picked.
#[derive(Debug, PartialEq)]
pub enum TakesPicked {
    /// The composer that they were picked for, as it is there still.
    Composer,
    /// The draft that waits for it, which has these files, by their ids, until they are read
    /// ([`TalkChange::FileRead`](super::TalkChange::FileRead)).
    Draft(Vec<String>),
}

/// What the user does about a queued message in the composer.
pub enum EditAsk {
    /// They edit the message that starts `run`. The composer holds this until then.
    Begin {
        run: RunId,
        held: Draft<File>,
    },
    Cancel,
    /// They save it as this text.
    Save(String),
}

/// What became of an edit whose message left the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueNotice {
    /// Its text stays in the composer.
    Kept,
    /// It had not changed, so the composer holds what it did before.
    Discarded,
}

/// A place as one of the composers has it.
type Key = (Pane, DraftPlace);

/// The drafts, for as long as the window is open. The two composers have their own: a
/// subagent can show in the one and then in the other.
pub(super) struct Composers {
    drafts: Drafts<Key, File>,
    /// What came back to them, as its message did not go. It is with the draft once a composer
    /// takes that.
    returned: HashMap<Key, Returned<PictureId>>,
    /// The composers that were told of it and have not taken it yet.
    told: HashSet<Pane>,
    /// The queued messages that composers hold, each with where. The draft of that place is
    /// among the others meanwhile.
    edits: HashMap<Pane, (DraftPlace, QueuedEdit)>,
    /// The edits that were saved, by the commands that the servers have not answered.
    saved: HashMap<CommandId, Saved>,
    /// The main composer goes from the one place to the other with what it holds.
    carries: Option<(DraftPlace, DraftPlace)>,
}

/// An edit on its way, and where its text goes back to.
struct Saved {
    pane: Pane,
    place: DraftPlace,
    run: RunId,
    text: String,
    /// The connection that it went by.
    went: Option<ServerId>,
}

impl DraftPlace {
    /// Whether the server of `shell` lists what it belongs to.
    fn is_listed(&self, shell: &Shell) -> bool {
        match self {
            Self::Thread(thread) | Self::NewSubagent(thread) => {
                shell.threads.iter().any(|row| row.id == *thread)
            }
            Self::New(project) => shell.projects.iter().any(|row| row.id == project.id),
        }
    }
}

impl Composers {
    pub(super) fn none() -> Self {
        Self {
            drafts: Drafts::default(),
            returned: HashMap::new(),
            told: HashSet::new(),
            edits: HashMap::new(),
            saved: HashMap::new(),
            carries: None,
        }
    }

    pub(super) fn files(&self) -> impl Iterator<Item = &File> {
        let returned = self.returned.values().flat_map(Returned::files);
        self.drafts.attachments().chain(returned)
    }

    /// The file `id` of a draft or of what came back, to finish it.
    pub(super) fn file_mut(&mut self, id: &str) -> Option<&mut File> {
        let returned = self.returned.values_mut().flat_map(Returned::files_mut);
        let mut files = self.drafts.attachments_mut().chain(returned);
        files.find(|file| file.id == id)
    }

    /// The edits of messages of `thread` that went by a connection which `is_lost`.
    pub(super) fn lost_edits(
        &self,
        thread: &ThreadId,
        is_lost: impl Fn(Option<ServerId>) -> bool,
    ) -> impl Iterator<Item = Sought> {
        let place = DraftPlace::Thread(thread.clone());
        let saved = self.saved.iter();
        saved
            .filter(move |(_, saved)| saved.place == place && is_lost(saved.went))
            .map(|(command, saved)| Sought::Edit {
                command: command.clone(),
                run: saved.run.clone(),
                text: saved.text.clone(),
            })
    }

    /// The edit that the composer of `pane` holds, if it is at `place`.
    fn edit(&self, pane: Pane, place: Option<&DraftPlace>) -> Option<&QueuedEdit> {
        let (of, edit) = self.edits.get(&pane)?;
        (Some(of) == place).then_some(edit)
    }

    /// Ends the edit in `pane` and gives it with the draft that it was in place of. That has
    /// what came back to it, unless a question `has_composer`.
    fn end_edit(&mut self, pane: Pane, has_composer: bool) -> Option<(QueuedEdit, Draft<File>)> {
        let (place, edit) = self.edits.remove(&pane)?;
        Some((edit, self.take(&(pane, place), has_composer)))
    }

    /// Takes out the draft of `place`, with what came back to it unless a question
    /// `has_composer`.
    fn take(&mut self, place: &Key, has_composer: bool) -> Draft<File> {
        let draft = self.drafts.take(place);
        self.with_returned(place, draft, has_composer)
    }

    /// The same of a `draft` that was taken out.
    fn with_returned(
        &mut self,
        place: &Key,
        draft: Draft<File>,
        has_composer: bool,
    ) -> Draft<File> {
        match self.returned.get_mut(place) {
            Some(returned) if !has_composer => returned.join_draft(draft),
            _ => draft,
        }
    }

    /// What came back to `place`, for more to come. Its composer is told of it anew.
    fn returned_to(&mut self, pane: Pane, place: DraftPlace) -> &mut Returned<PictureId> {
        self.told.remove(&pane);
        self.returned.entry((pane, place)).or_default()
    }

    /// What waits for the composer of `pane` at `place`, unless it holds an edit there.
    fn waiting(
        &mut self,
        pane: Pane,
        place: Option<DraftPlace>,
    ) -> Option<&mut Returned<PictureId>> {
        if self.edit(pane, place.as_ref()).is_some() {
            return None;
        }
        let returned = self.returned.get_mut(&(pane, place?))?;
        returned.waits().then_some(returned)
    }

    /// Whether there is anything to take.
    fn has(&self, place: &Key) -> bool {
        self.drafts.has(place) || self.returned.get(place).is_some_and(Returned::waits)
    }

    /// The composer of `pane` goes `from` where it is `to` another place, where a question
    /// `has_composer` or not, and holds what is given.
    fn turn(
        &mut self,
        pane: Pane,
        from: Option<DraftPlace>,
        held: Draft<File>,
        to: Option<DraftPlace>,
        has_composer: bool,
    ) -> Draft<File> {
        let key = |place| (pane, place);
        self.told.remove(&pane);
        let carries = self.carries.take();
        // The text of an edit stays with the queue that it was of.
        if self.edits.remove(&pane).is_some() {
            return to.map_or_else(Draft::nothing, |to| self.take(&key(to), has_composer));
        }
        let is_carried = match (&carries, &from, &to) {
            (Some((left, taken)), Some(from), Some(to)) => left == from && taken == to,
            _ => false,
        };
        let to = to.map(key);
        // What was typed there before stays there, and the other where it was typed.
        if is_carried && !to.as_ref().is_some_and(|to| self.has(to)) {
            return held;
        }
        let draft = self.drafts.switch(from.map(key), held, to.as_ref());
        match to {
            Some(to) => self.with_returned(&to, draft, has_composer),
            None => draft,
        }
    }
}

impl State {
    /// The place that the composer of `pane` is at.
    pub(super) fn draft_place(&self, pane: Pane) -> Option<DraftPlace> {
        match self.on_screen.talks().of(pane).of() {
            Of::Nothing => None,
            Of::Thread(thread) => Some(DraftPlace::Thread(thread.clone())),
            Of::New(project) => {
                let server = self.servers.active_key()?.clone();
                Some(DraftPlace::New(ServerProject::new(server, project.clone())))
            }
            Of::NewSubagent(parent) => Some(DraftPlace::NewSubagent(parent.clone())),
        }
    }

    /// Has what the main composer holds go along from one new thread to another.
    pub(super) fn carry_draft(&mut self, from: Option<DraftPlace>) {
        let to = self.draft_place(Pane::Main);
        let is_new = |place: &DraftPlace| matches!(place, DraftPlace::New(_));
        self.window.composers_mut().carries = from
            .zip(to)
            .filter(|(from, to)| from != to && is_new(from) && is_new(to));
    }

    pub(super) fn turn_composer(
        &mut self,
        pane: Pane,
        from: Option<DraftPlace>,
        held: Draft<File>,
    ) -> Out {
        let to = self.draft_place(pane);
        let asks = self.question_has_composer(pane);
        let composers = self.window.composers_mut();
        let draft = composers.turn(pane, from, held, to, asks);
        self.let_sent_go();
        let mut out = Out::nothing();
        out.reply = Some(Reply::Draft(draft));
        out
    }

    /// Notes whose composer the user is asked for files for: that of `pane`, at `place`. It is
    /// for [`TalkChange::Picked`](super::TalkChange::Picked).
    pub fn picks_for(&self, pane: Pane, place: DraftPlace) -> Option<PicksFor> {
        let server = self.servers.active_key()?.clone();
        let is_listed = place.is_listed(self.servers.active()?.shell());
        Some(PicksFor {
            server,
            pane,
            place,
            is_listed,
        })
    }

    /// The user picked files of these `names`, and may have gone elsewhere meanwhile. Nothing
    /// takes them where the conversation is gone, or its server.
    pub(super) fn take_picked(&mut self, picks: PicksFor, names: &[String]) -> Out {
        let PicksFor {
            server,
            pane,
            place,
            is_listed,
        } = picks;
        let mut out = Out::nothing();
        let Some(shell) = self.servers.get(&server).map(Server::shell) else {
            return out;
        };
        if self.draft_place(pane).as_ref() == Some(&place) {
            out.reply = Some(Reply::Picked(TakesPicked::Composer));
            return out;
        }
        // Until the list is whole, one that is not on it may still be there.
        if is_listed && shell.synchronized && !place.is_listed(shell) {
            return out;
        }
        let drafts = &mut self.window.composers_mut().drafts;
        let key = (pane, place);
        let mut draft = drafts.take(&key);
        let files = draft.begin(names);
        drafts.put_away(key, draft);
        out.reply = Some(Reply::Picked(TakesPicked::Draft(files)));
        out
    }

    /// Gives `draft` back to `place`, as its message did not go. It was sent as number `order`
    /// and goes below what is there by now ([`tern_composer::returned`]).
    pub(super) fn give_draft_back(
        &mut self,
        pane: Pane,
        place: DraftPlace,
        (order, draft): (u64, Draft<File>),
    ) {
        if draft.is_empty() {
            return;
        }
        let returned = self.window.composers_mut().returned_to(pane, place);
        returned.came(order, draft);
    }

    /// Whether a question has the composer of `pane`: what that holds is its answer then, and
    /// goes with it. Until its thread is there, the list of the server says whether one may
    /// wait, and so does one that showed as the stream before ended.
    fn question_has_composer(&self, pane: Pane) -> bool {
        let talk = self.on_screen.talks().of(pane);
        let Some(thread) = talk.thread() else {
            return false;
        };
        if talk.facts().loaded {
            return talk.takes_answer();
        }
        let row = self.row(thread);
        talk.has_carried() || row.is_some_and(|row| row.pending_runtime_request.is_some())
    }

    /// Has each composer on screen take what came back to it, once neither the edit of a
    /// queued message nor a question has it. It runs after each input, so however those end.
    pub(super) fn offer_returned(&mut self, out: &mut Out) {
        for pane in [Pane::Main, Pane::Beside] {
            let place = self.draft_place(pane);
            if self.question_has_composer(pane) {
                continue;
            }
            let composers = self.window.composers_mut();
            if composers.waiting(pane, place).is_some() && composers.told.insert(pane) {
                out.effects.push(Effect::DraftBack(pane));
            }
        }
    }

    /// The composer of `pane` takes what came back to it, where it holds `text` and the files
    /// of these ids.
    pub(super) fn bring_draft_back(&mut self, pane: Pane, text: &str, files: Vec<String>) -> Out {
        let place = self.draft_place(pane);
        let asks = self.question_has_composer(pane);
        let composers = self.window.composers_mut();
        composers.told.remove(&pane);
        let waiting = composers.waiting(pane, place).filter(|_| !asks);
        let back = waiting.map(|returned| returned.join(text, files));
        let mut out = Out::nothing();
        out.reply = Some(Reply::Returned(back.unwrap_or_default()));
        out
    }

    /// Does what the user asks about a queued message, and gives the command that calls for.
    pub(super) fn edit_queued(
        &mut self,
        pane: Pane,
        ask: EditAsk,
        out: &mut Out,
    ) -> Option<Command> {
        let place = self.draft_place(pane)?;
        let server = self.servers.active().map(Server::id);
        let asks = self.question_has_composer(pane);
        let DraftPlace::Thread(thread) = &place else {
            return None;
        };
        let talk = self.on_screen.talks_mut().of_mut(pane);
        let composers = self.window.composers_mut();
        match ask {
            EditAsk::Begin { run, held } => {
                let facts = talk.facts();
                let message = facts.queued.iter().find(|message| message.run == run)?;
                // It holds the composer.
                if !facts.questions.is_empty() {
                    return None;
                }
                let text = message.text.clone();
                talk.queue_notice = None;
                let is_new = composers.edit(pane, Some(&place)).is_none();
                if is_new {
                    composers.drafts.put_away((pane, place.clone()), held);
                }
                let edit = QueuedEdit::new(run, text.clone());
                composers.edits.insert(pane, (place, edit));
                let attachments = Vec::new();
                out.effects.push(compose(pane, Draft { text, attachments }));
                None
            }
            EditAsk::Cancel => {
                let (_, draft) = composers.end_edit(pane, asks)?;
                out.effects.push(compose(pane, draft));
                None
            }
            EditAsk::Save(text) => {
                let (edit, draft) = composers.end_edit(pane, asks)?;
                out.effects.push(compose(pane, draft));
                let run = edit.run().clone();
                let edit = edit.save(thread.clone(), &talk.facts().queued, &text)?;
                let saved = Saved {
                    pane,
                    place,
                    run,
                    text,
                    went: server,
                };
                composers.saved.insert(edit.id().clone(), saved);
                Some(edit)
            }
        }
    }

    /// A server took `command` or refused it. The text of an edit that was refused goes back to
    /// where it was typed, over what is there by now.
    pub(super) fn edit_answered(&mut self, command: &CommandId, is_taken: bool) {
        let saved = self.window.composers_mut().saved.remove(command);
        let Some(saved) = saved.filter(|_| !is_taken) else {
            return;
        };
        let Saved {
            pane, place, text, ..
        } = saved;
        let returned = self.window.composers_mut().returned_to(pane, place);
        returned.came_above(text);
    }

    /// Has the composer of `pane` say what it holds, where that is an edit whose message left
    /// the queue.
    pub(super) fn look_at_edit(&self, pane: Pane, out: &mut Out) {
        if self.overtaken(pane) {
            out.effects.push(Effect::EditOvertaken(pane));
        }
    }

    fn overtaken(&self, pane: Pane) -> bool {
        let place = self.draft_place(pane);
        let edit = self.window.composers().edit(pane, place.as_ref());
        let queued = &self.on_screen.talks().of(pane).facts().queued;
        edit.is_some_and(|edit| !edit.waits_in(queued))
    }

    /// Ends an edit whose message left the queue, as when its run started, with `text` in the
    /// composer.
    pub(super) fn end_overtaken(&mut self, pane: Pane, text: &str) -> Out {
        let mut out = Out::nothing();
        if !self.overtaken(pane) {
            return out;
        }
        let asks = self.question_has_composer(pane);
        let composers = self.window.composers_mut();
        let Some((place, edit)) = composers.edits.remove(&pane) else {
            return out;
        };
        let key = (pane, place);
        let notice = if edit.is_changed(text) {
            // The composer goes on with it, and what it held before the edit follows.
            let before = composers.drafts.take(&key);
            if !before.is_empty() {
                composers.returned_to(pane, key.1).came(0, before);
            }
            QueueNotice::Kept
        } else {
            let before = composers.take(&key, asks);
            out.effects.push(compose(pane, before));
            QueueNotice::Discarded
        };
        let talk = self.on_screen.talks_mut().of_mut(pane);
        talk.queue_notice = Some(notice);
        out
    }

    /// The run whose message the composer of `pane` holds to edit.
    pub(super) fn editing(&self, pane: Pane) -> Option<&RunId> {
        let place = self.draft_place(pane);
        let edit = self.window.composers().edit(pane, place.as_ref())?;
        Some(edit.run())
    }
}

impl Effect {
    /// The composer of `pane` holds nothing now, as it was sent.
    pub(super) fn clear(pane: Pane) -> Self {
        compose(pane, Draft::nothing())
    }
}

fn compose(pane: Pane, draft: Draft<File>) -> Effect {
    let Draft { text, attachments } = draft;
    Effect::Compose(Compose {
        pane,
        text: Some(text),
        files: Some(attachments),
    })
}
