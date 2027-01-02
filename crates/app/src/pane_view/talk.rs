//! What the state gives a conversation, and how the view tells it what the thread says and
//! what the user asks (docs/state.md).

use std::rc::Rc;

use tern_composer::shown::Shown;
use tern_conversation::context::ContextUsage;

use super::*;
use crate::state::{QueueNotice, ShownQuestion, ShownTalk, Starts, TalkChange, TalkFailure};

/// What the state has to hear of a conversation, if anything. It comes out of an update of the
/// view, where rustc tells of one that is dropped by its type alone, and never of an `Option`.
#[must_use = "the state has to hear of it before anything else comes in"]
pub struct ToHear(pub Option<TalkChange>);

pub(super) struct Given {
    shown: ShownTalk,
    /// The thread that the conversation is of, if any. What the server sends of any other is
    /// not for it.
    thread: Option<ThreadId>,
    /// The stream the view follows, once the state gave it one.
    stream: Option<StreamId>,
    /// What the state last heard of that stream.
    told: Facts,
}

impl Given {
    pub(super) fn nothing() -> Self {
        Self {
            shown: ShownTalk::nothing(),
            thread: None,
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
    pub(super) fn tell(&mut self, facts: Facts) -> ToHear {
        let Some(stream) = self.stream else {
            return ToHear(None);
        };
        if facts == self.told {
            return ToHear(None);
        }
        self.told = facts.clone();
        ToHear(Some(TalkChange::Told { stream, facts }))
    }

    /// The same where how full the model's context is was read anew.
    pub(super) fn tell_context(&mut self, context: Option<&ContextUsage>) -> ToHear {
        if self.told.context.as_ref() == context {
            return ToHear(None);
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

    pub(super) fn question(&self) -> Option<&ShownQuestion> {
        self.shown.question.as_ref()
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

    pub(super) fn thread(&self) -> Option<&ThreadId> {
        self.thread.as_ref()
    }

    /// Is of `thread` from now on. Tells whether that is another.
    pub(super) fn go(&mut self, thread: Option<&ThreadId>) -> bool {
        let goes = self.thread() != thread;
        if goes {
            self.thread = thread.cloned();
        }
        goes
    }

    pub(super) fn stream(&self) -> Option<StreamId> {
        self.stream
    }
}

impl PaneView {
    /// Goes on with what the state has of the conversation now. `previews` are those of the
    /// images on their way.
    pub fn show_talk(
        &mut self,
        mut shown: ShownTalk,
        previews: Vec<(String, Option<attach::Preview>)>,
        cx: &mut Context<Self>,
    ) {
        let composer = shown.composer.clone();
        let of_conversation = conversation::Shown {
            sending: std::mem::take(&mut shown.sending),
            stopping: composer.stopping,
            silence: shown.silence.take(),
            responding: Rc::new(std::mem::take(&mut shown.responding)),
            editing: composer.editing.clone(),
            asks: shown.question.is_some(),
            can_rewind: shown.can_rewind,
        };
        self.talk.shown = shown;
        self.composer.update(cx, |this, cx| this.show(composer, cx));
        self.conversation
            .update(cx, |this, cx| this.show(of_conversation, previews, cx));
        cx.notify();
    }

    /// Starts over where the state says that the thread is sent anew. It goes to another
    /// thread by [`PaneView::open`] alone, which keeps the draft of the one before first.
    pub fn follow_stream(&mut self, talk: &OpenTalk, cx: &mut Context<Self>) {
        if self.talk.thread == talk.thread && self.talk.stream != Some(talk.stream) {
            self.follow(talk.stream, cx);
            self.reset(cx);
        }
    }

    /// Has the conversation name `stream` in what it asks, as its thread comes by that one.
    pub(super) fn follow(&mut self, stream: StreamId, cx: &mut Context<Self>) {
        self.talk.follow(stream);
        self.ask_by(Some(stream), cx);
    }

    /// What the composer says failed.
    #[cfg(test)]
    pub(crate) fn failure(&self, cx: &App) -> Option<(tern_core::command::Attempt, String)> {
        match self.talk.failure()? {
            TalkFailure::Of(attempt, reason) => Some((*attempt, reason.clone())),
            TalkFailure::Cannot(why) => Some((why.attempt(), sending::reason(*why, cx))),
            TalkFailure::NoFolder(_) => None,
        }
    }
}
