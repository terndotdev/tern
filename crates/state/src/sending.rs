//! The messages on their way. Each is known here until its server has it or it is back where
//! it was typed.

use std::sync::Arc;

use jiff::Timestamp;
use tern_composer::composer_attachments::{Kind, State as FileState};
use tern_composer::drafts::Draft;
use tern_conversation::outbox::{Intent, LocalAttachment, Outbox, Sent};
use tern_core::outgoing::Outgoing;
use tern_protocol::ids::{CommandId, MessageId, ThreadId};

use super::answers::File;
use super::drafts::DraftPlace;
use super::pictures::PictureId;
use super::talk::Pane;
use super::{Out, State};

/// A message as it leaves its composer.
#[derive(Clone)]
pub struct Leaves {
    /// Where it was typed.
    pub place: DraftPlace,
    /// The thread it goes to, or the one it starts.
    pub thread: ThreadId,
    pub message: MessageId,
    pub text: String,
    pub attachments: Vec<Outgoing>,
    pub intent: Intent,
    /// The command whose answer is its own, or `None` where it starts a thread by a launch.
    pub command: Option<CommandId>,
    pub time: Timestamp,
}

/// The messages on their way, for as long as the window is open.
pub(super) struct Sending {
    sent: Vec<OnItsWay>,
}

struct OnItsWay {
    /// The composer that it was sent from, and where that was.
    pane: Pane,
    place: DraftPlace,
    /// The command whose answer is its own, or `None` where it starts a thread by a launch.
    command: Option<CommandId>,
    sent: Arc<Sent>,
    /// The previews of its images by their ids.
    previews: Vec<(String, Option<PictureId>)>,
    /// What the composer held, until the server has the message.
    typed: Option<Draft<File>>,
}

impl Sending {
    pub(super) fn none() -> Self {
        Self { sent: Vec::new() }
    }

    pub(super) fn files(&self) -> impl Iterator<Item = &File> {
        let typed = self.sent.iter().filter_map(|sent| sent.typed.as_ref());
        typed.flat_map(|typed| &typed.attachments)
    }

    /// The messages that the conversation of `thread` in `pane` shows.
    pub(super) fn shown(&self, pane: Pane, thread: Option<&ThreadId>) -> Outbox {
        Outbox::new(self.to(pane, thread).map(|sent| sent.sent.clone()))
    }

    /// The previews of their images.
    pub(super) fn previews(
        &self,
        pane: Pane,
        thread: Option<&ThreadId>,
    ) -> Vec<(String, Option<PictureId>)> {
        let sent = self.to(pane, thread);
        sent.flat_map(|sent| sent.previews.clone()).collect()
    }

    fn to<'a>(
        &'a self,
        pane: Pane,
        thread: Option<&'a ThreadId>,
    ) -> impl Iterator<Item = &'a OnItsWay> {
        let sent = self.sent.iter();
        sent.filter(move |sent| sent.pane == pane && Some(&sent.sent.thread) == thread)
    }

    /// Lets go of what the server has, unless its conversation shows it until the server's
    /// copy does. `shows` says which thread each shows.
    pub(super) fn let_go(&mut self, shows: impl Fn(Pane) -> Option<ThreadId>) {
        self.sent.retain(|sent| {
            sent.typed.is_some() || shows(sent.pane).as_ref() == Some(&sent.sent.thread)
        });
    }

    /// The server's copies of these show.
    pub(super) fn settle(&mut self, messages: &[MessageId]) {
        self.sent
            .retain(|sent| !messages.contains(&sent.sent.message));
    }

    /// The server took a command, so nothing of a message that went by it comes back.
    fn taken(&mut self, is_it: impl Fn(&OnItsWay) -> bool) {
        for sent in self.sent.iter_mut().filter(|sent| is_it(sent)) {
            sent.typed = None;
        }
    }
}

impl State {
    /// `message` leaves the composer of `pane`, which `typed` was in.
    pub(super) fn message_leaves(&mut self, pane: Pane, typed: Draft<File>, message: Leaves) {
        let Leaves {
            place,
            thread,
            message,
            text,
            attachments,
            intent,
            command,
            time,
        } = message;
        if !matches!(place, DraftPlace::Thread(_)) {
            self.on_screen.talks_mut().of_mut(pane).launching = Some(thread.clone());
        }
        let sent = (thread, message, text);
        let sent = sent_message(sent, &typed, &attachments, intent, time);
        let images = typed.attachments.iter();
        let images = images.filter(|file| file.kind == Kind::Image);
        self.window.sending_mut().sent.push(OnItsWay {
            pane,
            place,
            command,
            sent: Arc::new(sent),
            previews: images.map(|file| (file.id.clone(), file.preview)).collect(),
            typed: Some(typed),
        });
    }

    /// `message` did not go, for whichever reason, so what it held goes back to where it was
    /// typed. Gives the conversation to say so in: that of its composer, where that is still
    /// there. `None` for one that no composer sent.
    pub(super) fn take_back(&mut self, message: &MessageId, out: &mut Out) -> Option<Option<Pane>> {
        let sent = &mut self.window.sending_mut().sent;
        let at = sent.iter().position(|sent| sent.sent.message == *message)?;
        let OnItsWay {
            pane,
            place,
            sent,
            typed,
            ..
        } = sent.remove(at);
        let talk = self.on_screen.talks_mut().of_mut(pane);
        talk.launching.take_if(|thread| *thread == sent.thread);
        let shows = self.draft_place(pane).as_ref() == Some(&place);
        if let Some(typed) = typed {
            self.give_draft_back(pane, place, typed, out);
        }
        Some(shows.then_some(pane))
    }

    /// The server has the message that `command` sent.
    pub(super) fn message_taken(&mut self, command: &CommandId) {
        let sending = self.window.sending_mut();
        sending.taken(|sent| sent.command.as_ref() == Some(command));
        self.let_sent_go();
    }

    /// The server has started `thread` with its first message.
    pub(super) fn thread_launched(&mut self, thread: &ThreadId) {
        let sending = self.window.sending_mut();
        sending.taken(|sent| sent.command.is_none() && sent.sent.thread == *thread);
        self.let_sent_go();
    }

    /// Lets go of the messages that servers have and that no conversation shows.
    pub(super) fn let_sent_go(&mut self) {
        let talks = self.on_screen.talks();
        let shows = |pane| talks.of(pane).shows().cloned();
        self.window.sending_mut().let_go(shows);
    }
}

fn sent_message(
    (thread, message, text): (ThreadId, MessageId, String),
    typed: &Draft<File>,
    outgoing: &[Outgoing],
    intent: Intent,
    time: Timestamp,
) -> Sent {
    let files = typed.attachments.iter();
    // The chips go in the order of the ready attachments.
    let ready: Vec<&File> = files
        .filter(|file| matches!(file.state, FileState::Ready(_)))
        .collect();
    let chips = outgoing.iter().map(|outgoing| outgoing.chip.clone());
    let context = ready.iter().zip(chips);
    let context = context.filter_map(|(file, chip)| Some(chip?.record(file.id.clone())));
    let attachments = ready.iter().map(|file| LocalAttachment {
        id: file.id.clone(),
        name: file.name.clone(),
        image: file.kind == Kind::Image,
    });
    let attachments = attachments.collect();
    Sent::new(thread, message, text, attachments, intent, time.to_string())
        .with_context(context.collect())
}
