//! A message shows the moment it is sent, as upstream's optimistic user
//! messages do: in the conversation, or in the queue, with the thread
//! working, until the server's copy takes its place. The state knows which
//! are on their way, and why one cannot go.

use tern_conversation_view::sent_images::ratio;

use super::*;
use crate::state::{CannotSend, NoSideChat};

impl ThreadView {
    /// Whether the thread works, or a message just sent is about to make it.
    pub(crate) fn working(&self) -> bool {
        let is_sent = || self.talk.sending().shown().next().is_some();
        self.conversation.thread.is_working() || is_sent()
    }

    /// Goes on with the messages on their way, as they were `before`. The
    /// previews stand for the images they carry until the stored ones load.
    /// One without shows as loading, as it is never fetched.
    pub(super) fn follow_sent(
        &mut self,
        before: &Outbox,
        previews: Vec<(String, Option<attach::Preview>)>,
        cx: &mut Context<Self>,
    ) {
        let sending = self.talk.sending();
        if sending == before {
            return;
        }
        {
            let mut images = self.images.sent.borrow_mut();
            for (id, preview) in previews {
                images.entry(id.into()).or_insert_with(|| match preview {
                    Some(preview) => {
                        let ratio = ratio(preview.bytes());
                        attach::SentImage::Ready(preview, ratio)
                    }
                    None => attach::SentImage::Loading,
                });
            }
            // Those of a message that did not go are of no more use.
            let here: HashSet<&str> = sending.images().collect();
            for gone in before.images().filter(|id| !here.contains(id)) {
                images.remove(gone);
            }
        }
        // One that was just sent shows at the end.
        self.conversation.stay_here(cx);
        self.set_rows(cx);
    }

    /// Lets the server's copies of sent messages take their place, and their
    /// stored images show the local previews until their own bytes load.
    pub(super) fn settle_sent(&mut self, cx: &mut Context<Self>) {
        let settled = self.talk.settle_sent(&self.conversation.thread);
        if settled.is_empty() {
            return;
        }
        let (messages, handoffs): (Vec<_>, Vec<_>) = settled.into_iter().unzip();
        images::hand_over(&self.images.sent, handoffs.concat());
        self.asks.send(PaneAsk::Echoed(messages), cx);
    }

    /// Whether the server's copy of the open thread has `sought`.
    pub fn has(&self, sought: &Sought) -> bool {
        let Some(projection) = &self.conversation.thread.projection else {
            return false;
        };
        let mut messages = projection.messages.iter();
        messages.any(|message| match sought {
            Sought::Message(id) => message.id == *id,
            Sought::Edit { run, text, .. } => {
                message.run_id.as_ref() == Some(run) && message.text == *text
            }
        })
    }

    /// Has the Retry on a restart's notice offer itself again, where `message`
    /// is what it sent. Tells whether it is.
    pub fn retry_refused(&mut self, message: &MessageId, cx: &mut Context<Self>) -> bool {
        let retrying = self.conversation.retrying();
        let is_its =
            retrying.is_some_and(|run| *message == command::restart_continuation_message(run));
        if is_its {
            self.conversation.end_retry();
            self.set_rows(cx);
            cx.notify();
        }
        is_its
    }
}

/// Why a message cannot go, in the user's language.
pub(crate) fn reason(why: CannotSend, cx: &App) -> String {
    let conversation = t(cx);
    let app = crate::l10n::t(cx);
    match why {
        CannotSend::NotConnected => app.not_connected,
        CannotSend::SideChatNotQueued => conversation.side_chat_not_queued,
        CannotSend::EditTakesNoFiles => tern_composer_view::text::t(cx).edit_takes_no_files,
        CannotSend::SideChatBlocked(why) => conversation.side_chat_blocked(why),
        CannotSend::SideChatNotStarted(NoSideChat::NotConnected) => {
            conversation.side_chat_not_started
        }
        CannotSend::SideChatNotStarted(NoSideChat::AnotherStarts) => {
            conversation.side_chat_already_starting
        }
        CannotSend::SubagentTakesNoFiles => conversation.subagent_without_attachments,
        CannotSend::NoModel => app.no_model_to_start_with,
        CannotSend::ModeNotAllowed => {
            crate::settings_page::new_thread_defaults::text(cx).unsupported_launch_permissions
        }
        CannotSend::NoBaseBranch => tern_git_view::text::t(cx).no_base_branch,
    }
    .to_owned()
}
