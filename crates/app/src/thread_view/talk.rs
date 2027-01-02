//! What the state gives a conversation, and how the view tells it what the thread says and
//! what the user asks (docs/state.md).

use tern_protocol::command::Command;

use tern_composer::returned::Insertion;
use tern_composer::shown::Shown;
use tern_conversation::Thread;
use tern_conversation::context::ContextUsage;
use tern_conversation::outbox::{Handoff, Outbox};

use super::*;
use crate::state::{QueueNotice, ShownQuestion, ShownTalk, Starts, TalkFailure};

pub(super) struct Given {
    shown: ShownTalk,
    /// The stream the view follows, once the state gave it one.
    stream: Option<StreamId>,
    /// What the state last heard of that stream.
    told: Facts,
}

impl Given {
    pub(super) fn nothing() -> Self {
        Self {
            shown: ShownTalk::nothing(),
            stream: None,
            told: Facts::none(),
        }
    }

    pub(super) fn follow(&mut self, stream: StreamId) {
        if self.stream != Some(stream) {
            self.stream = Some(stream);
            self.told = Facts::none();
        }
    }

    /// What the state has to hear, where that is something else than it heard last.
    pub(super) fn tell(&mut self, facts: Facts) -> Option<TalkChange> {
        let stream = self.stream?;
        if facts == self.told {
            return None;
        }
        self.told = facts.clone();
        Some(TalkChange::Told { stream, facts })
    }

    /// The same where how full the model's context is was read anew.
    pub(super) fn tell_context(&mut self, context: Option<&ContextUsage>) -> Option<TalkChange> {
        if self.told.context.as_ref() == context {
            return None;
        }
        self.tell(Facts {
            context: context.cloned(),
            ..self.told.clone()
        })
    }

    pub(super) fn row(&self) -> Option<&tern_protocol::shell::ThreadShell> {
        self.shown.row.as_ref()
    }

    pub(super) fn failure(&self) -> Option<&TalkFailure> {
        self.shown.failure.as_ref()
    }

    /// What the composer goes by.
    pub(super) fn composer(&self) -> &Shown {
        &self.shown.composer
    }

    pub(super) fn stopping(&self) -> bool {
        self.composer().stopping
    }

    pub(super) fn silence(&self) -> Option<&Silence> {
        self.shown.silence.as_ref()
    }

    pub(super) fn question(&self) -> Option<&ShownQuestion> {
        self.shown.question.as_ref()
    }

    /// Whether the answer to `request` is on its way.
    pub(super) fn responding(&self, request: &RuntimeRequestId) -> bool {
        self.shown.responding.contains(request)
    }

    /// The run whose queued message the composer holds to edit.
    pub(super) fn editing(&self) -> Option<&RunId> {
        self.composer().editing.as_ref()
    }

    pub(super) fn queue_notice(&self) -> Option<QueueNotice> {
        self.shown.queue_notice
    }

    /// What the first message starts, where there is no thread yet.
    pub(super) fn starts(&self) -> Option<&Starts> {
        self.shown.starts.as_ref()
    }

    /// The messages on their way that show here.
    pub(super) fn sending(&self) -> &Outbox {
        &self.shown.sending
    }

    /// Takes out those whose server copy shows in `thread` now.
    pub(super) fn settle_sent(&mut self, thread: &Thread) -> Vec<(MessageId, Vec<Handoff>)> {
        self.shown.sending.settle(thread)
    }

    pub(super) fn stream(&self) -> Option<StreamId> {
        self.stream
    }
}

impl ThreadView {
    /// Goes on with what the state has of the conversation now. `previews` are those of the
    /// images on their way.
    pub fn show_talk(
        &mut self,
        shown: ShownTalk,
        previews: Vec<(String, Option<attach::Preview>)>,
        cx: &mut Context<Self>,
    ) {
        let edits = self.talk.editing() != shown.composer.editing.as_ref();
        let before = std::mem::replace(&mut self.talk.shown, shown);
        self.follow_sent(&before.sending, previews, cx);
        if edits {
            self.conversation.remeasure_queue(cx);
        }
        cx.notify();
    }

    /// Has the composer go to `place`, and gives where it was with what it held there. What it
    /// holds there comes next, by [`Self::hold`].
    pub fn leave_place(
        &mut self,
        place: Option<DraftPlace>,
        cx: &mut Context<Self>,
    ) -> Option<(Option<DraftPlace>, Draft<Staged<attach::Preview>>)> {
        let left = self.held.leave(place, cx)?;
        self.attach_error = None;
        // The files that it found are of the folder there.
        self.mention_menu.reset();
        Some(left)
    }

    pub fn hold(&mut self, draft: Draft<Staged<attach::Preview>>, cx: &mut Context<Self>) {
        self.held.hold(draft);
        cx.notify();
    }

    /// Something came back to the composer, which asks for it once it can take it.
    pub fn draft_came(&mut self, cx: &mut Context<Self>) {
        self.held.draft_waits = true;
        cx.emit(ThreadViewEvent::TakeDraft);
    }

    /// The text and the ids of the files that the composer holds, where it is to take what
    /// came back now. While an input method composes in the field, which goes by what was
    /// there as it began, that waits.
    pub fn takes_draft(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(String, Vec<String>)> {
        if !self.held.draft_waits || self.text_composed(window, cx).is_some() {
            return None;
        }
        self.held.draft_waits = false;
        self.held.end_browsing();
        self.held.show_waiting(window, cx);
        let files = self.held.attachments.items().iter();
        Some((
            self.held.text(cx),
            files.map(|file| file.id.clone()).collect(),
        ))
    }

    /// Has the composer hold this too. What it holds stays.
    pub fn take_back(
        &mut self,
        back: Vec<Insertion<attach::Preview>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for insertion in back {
            // They all stay, for the user to take some out.
            if let Err(over) = self.held.take_back(insertion, window, cx) {
                let text = tern_composer_view::text::t(cx);
                self.attach_error = Some((text.attach_error)(&over).into());
            }
        }
        cx.notify();
    }

    /// The text that the composer holds.
    pub fn typed(&self, cx: &App) -> String {
        self.held.text(cx)
    }

    /// Has the composer hold what the state says, at once: what is typed next goes after it.
    pub fn compose(
        &mut self,
        text: Option<String>,
        files: Option<Vec<Staged<attach::Preview>>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(files) = files {
            self.held.attachments = attach::Attachments::from_items(files);
            self.attach_error = None;
        }
        if let Some(text) = text {
            self.held.history.clear();
            self.held.put_text(text);
        }
        cx.notify();
    }

    /// Has the composer hold `text` over what it holds.
    pub fn compose_over(&mut self, text: String, cx: &mut Context<Self>) {
        self.held.end_browsing();
        let held = self.held.draft(cx);
        self.held.put_text(drafts::under(text, held).text);
        cx.notify();
    }

    /// Puts the text that waits for a window in the field, where one is at hand.
    pub fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.held.show_waiting(window, cx);
    }

    /// Starts over where the state says that the thread is sent anew. It goes to another
    /// thread by [`ThreadView::open`] alone, which keeps the draft of the one before first.
    pub fn follow_stream(&mut self, talk: &OpenTalk, cx: &mut Context<Self>) {
        if self.open == talk.thread && self.talk.stream != Some(talk.stream) {
            self.talk.follow(talk.stream);
            self.reset(cx);
        }
    }

    /// Has the state do what the user asks. It hears it once this update is over.
    pub(super) fn ask(&self, ask: TalkAsk, cx: &mut Context<Self>) {
        if let Some(stream) = self.talk.stream {
            cx.emit(ThreadViewEvent::Ask(stream, ask));
        }
    }

    /// Sends a command that was made from the items of the thread.
    pub(super) fn dispatch(&self, command: Command, cx: &mut Context<Self>) {
        self.ask(TalkAsk::Send(Box::new(command)), cx);
    }

    /// Why the last file was turned away.
    #[cfg(test)]
    pub(crate) fn attach_error(&self) -> Option<&str> {
        self.attach_error.as_deref()
    }

    /// What the composer says failed.
    #[cfg(test)]
    pub(crate) fn failure(&self, cx: &App) -> Option<(Attempt, String)> {
        match self.talk.failure()? {
            TalkFailure::Of(attempt, reason) => Some((*attempt, reason.clone())),
            TalkFailure::Cannot(why) => Some((why.attempt(), sending::reason(*why, cx))),
            TalkFailure::NoFolder(_) => None,
        }
    }
}
