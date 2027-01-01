//! What the state gives a conversation, and how the view tells it what the thread says and
//! what the user asks (docs/state.md).

use tern_protocol::command::Command;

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
        let composer = shown.composer.clone();
        self.composer.update(cx, |this, cx| this.show(composer, cx));
        let before = std::mem::replace(&mut self.talk.shown, shown);
        self.follow_sent(&before.sending, previews, cx);
        if edits {
            self.conversation.remeasure_queue(cx);
        }
        cx.notify();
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
            self.asks.send(PaneAsk::Talk(stream, ask), cx);
        }
    }

    /// Sends a command that was made from the items of the thread.
    pub(super) fn dispatch(&self, command: Command, cx: &mut Context<Self>) {
        self.ask(TalkAsk::Send(Box::new(command)), cx);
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
