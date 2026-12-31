//! What the user typed and attached but did not send. A composer on screen holds its own: the
//! state has it only while no composer shows its place, or shows something else there, which
//! is a queued message being edited. So it is in one place at any time.

use std::collections::HashMap;

use tern_composer::drafts::{Draft, Drafts, under};
use tern_composer::queued_edit::{Overtaken, QueuedEdit};
use tern_connections::servers::ServerProject;
use tern_protocol::command::Command;
use tern_protocol::ids::{CommandId, RunId, ThreadId};

use super::answers::File;
use super::sending::{Sought, is_lost};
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

/// The drafts, for as long as the window is open. The two composers have their own: a
/// subagent can show in the one and then in the other.
pub(super) struct Composers {
    drafts: Drafts<(Pane, DraftPlace), File>,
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

impl Composers {
    pub(super) fn none() -> Self {
        Self {
            drafts: Drafts::default(),
            edits: HashMap::new(),
            saved: HashMap::new(),
            carries: None,
        }
    }

    pub(super) fn files(&self) -> impl Iterator<Item = &File> {
        self.drafts.attachments()
    }

    /// The file `id` of a draft, to finish it.
    pub(super) fn file_mut(&mut self, id: &str) -> Option<&mut File> {
        self.drafts.attachments_mut().find(|file| file.id == id)
    }

    /// The edits of messages of `thread` that went by another connection than that of
    /// `server` now.
    pub(super) fn lost_edits(
        &self,
        thread: &ThreadId,
        server: ServerId,
    ) -> impl Iterator<Item = Sought> {
        let place = DraftPlace::Thread(thread.clone());
        let saved = self.saved.iter();
        saved
            .filter(move |(_, saved)| saved.place == place && is_lost(saved.went, server))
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

    /// Ends the edit in `pane` and gives it with the draft that it was in place of.
    fn end_edit(&mut self, pane: Pane) -> Option<(QueuedEdit, Draft<File>)> {
        let (place, edit) = self.edits.remove(&pane)?;
        Some((edit, self.drafts.take(&(pane, place))))
    }

    /// The composer of `pane` goes `from` where it is `to` another place, and holds what is
    /// given.
    fn turn(
        &mut self,
        pane: Pane,
        from: Option<DraftPlace>,
        held: Draft<File>,
        to: Option<DraftPlace>,
    ) -> Draft<File> {
        let key = |place| (pane, place);
        let carries = self.carries.take();
        // The text of an edit stays with the queue that it was of.
        if self.edits.remove(&pane).is_some() {
            return to.map_or_else(Draft::nothing, |to| self.drafts.take(&key(to)));
        }
        let is_carried = match (&carries, &from, &to) {
            (Some((left, taken)), Some(from), Some(to)) => left == from && taken == to,
            _ => false,
        };
        // What was typed there before stays there, and the other where it was typed.
        if is_carried
            && !to
                .as_ref()
                .is_some_and(|to| self.drafts.has(&key(to.clone())))
        {
            return held;
        }
        self.drafts
            .switch(from.map(key), held, to.map(key).as_ref())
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
        let draft = self.window.composers_mut().turn(pane, from, held, to);
        self.let_sent_go();
        let mut out = Out::nothing();
        out.reply = Some(Reply::Draft(draft));
        out
    }

    /// Gives `draft` back to `place`, as when its message did not go, unless something was
    /// typed there since.
    pub(super) fn give_draft_back(
        &mut self,
        pane: Pane,
        place: DraftPlace,
        draft: Draft<File>,
        out: &mut Out,
    ) {
        let shows = self.draft_place(pane).as_ref() == Some(&place);
        let composers = self.window.composers_mut();
        let is_kept = composers.drafts.put_back((pane, place.clone()), draft);
        if is_kept && shows && composers.edit(pane, Some(&place)).is_none() {
            out.effects.push(Effect::DraftBack(pane));
        }
    }

    /// The composer of `pane` can take the draft that came back to it, if it has `room`.
    pub(super) fn bring_draft_back(&mut self, pane: Pane, room: bool) -> Out {
        let mut out = Out::nothing();
        let Some(place) = self.draft_place(pane) else {
            return out;
        };
        let composers = self.window.composers_mut();
        if composers.edit(pane, Some(&place)).is_none() {
            let draft = composers.drafts.take(&(pane, place));
            if room {
                out.effects.push(compose(pane, draft));
            }
        }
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
                let (_, draft) = composers.end_edit(pane)?;
                out.effects.push(compose(pane, draft));
                None
            }
            EditAsk::Save(text) => {
                let (edit, draft) = composers.end_edit(pane)?;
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
    pub(super) fn edit_answered(&mut self, command: &CommandId, is_taken: bool, out: &mut Out) {
        let saved = self.window.composers_mut().saved.remove(command);
        let Some(saved) = saved.filter(|_| !is_taken) else {
            return;
        };
        let Saved {
            pane, place, text, ..
        } = saved;
        let shows = self.draft_place(pane).as_ref() == Some(&place);
        let composers = self.window.composers_mut();
        if shows && composers.edit(pane, Some(&place)).is_none() {
            out.effects.push(Effect::ComposeOver(pane, text));
        } else {
            let key = (pane, place);
            let draft = composers.drafts.take(&key);
            composers.drafts.put_away(key, under(text, draft));
        }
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
    pub(super) fn end_overtaken(&mut self, pane: Pane, text: String) -> Out {
        let mut out = Out::nothing();
        if !self.overtaken(pane) {
            return out;
        }
        if let Some((edit, draft)) = self.window.composers_mut().end_edit(pane) {
            let (draft, notice) = match edit.overtaken(text, draft) {
                Overtaken::Kept(draft) => (draft, QueueNotice::Kept),
                Overtaken::Discarded(draft) => (draft, QueueNotice::Discarded),
            };
            let talk = self.on_screen.talks_mut().of_mut(pane);
            talk.queue_notice = Some(notice);
            out.effects.push(compose(pane, draft));
        }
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
