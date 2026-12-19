//! A message shows the moment it is sent, as upstream's optimistic user
//! messages do: in the conversation, or in the queue, with the thread
//! working, until the server's copy takes its place. One the server refuses
//! goes back to the composer it came from, with why.

use tern_composer::composer_attachments::{Kind, State};
use tern_conversation::outbox::{Intent, LocalAttachment, Sent};
use tern_core::outgoing::ChipRecord;
use tern_protocol::ids::MessageId;

use super::*;

/// What a message held in the composer, to give back if it is not sent.
#[derive(Debug, Clone)]
pub(super) struct Restore {
    place: Place,
    draft: drafts::Draft<Staged<attach::Preview>>,
}

impl ThreadView {
    /// The thread the conversation shows: the open one, or the new thread
    /// the draft on screen is starting.
    pub(super) fn shown_thread(&self) -> Option<&ThreadId> {
        self.open
            .as_ref()
            .or_else(|| self.launching.as_ref().filter(|_| self.draft.is_some()))
    }

    /// Whether the thread works, or a message just sent is about to make it.
    pub(super) fn working(&self) -> bool {
        self.thread.is_working() || self.outbox.busy(self.shown_thread())
    }

    /// Whether a message sent here waits for the server's copy.
    pub(super) fn sending_here(&self) -> bool {
        let thread = self.shown_thread();
        self.outbox.shown(thread).next().is_some() || self.outbox.queued(thread).next().is_some()
    }

    /// Shows the message going to `thread` at once. `typed` and `items` are
    /// what the composer held, `text` the text that goes.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_sent(
        &mut self,
        thread: ThreadId,
        message: MessageId,
        text: String,
        typed: String,
        items: Vec<Staged<attach::Preview>>,
        chips: Vec<Option<ChipRecord>>,
        intent: Intent,
        cx: &mut Context<Self>,
    ) {
        let Some(place) = self.place.clone() else {
            return;
        };
        self.show_sent_at(
            place, thread, message, text, typed, items, chips, intent, cx,
        );
    }

    /// Shows the message going to `thread` at once, as [`Self::show_sent`]
    /// does, giving what it held back to `place` should it not go.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_sent_at(
        &mut self,
        place: Place,
        thread: ThreadId,
        message: MessageId,
        text: String,
        typed: String,
        items: Vec<Staged<attach::Preview>>,
        chips: Vec<Option<ChipRecord>>,
        intent: Intent,
        cx: &mut Context<Self>,
    ) {
        let mut attachments = Vec::new();
        let mut context = Vec::new();
        {
            let mut images = self.sent_images.borrow_mut();
            // The chips go in the order of the ready attachments.
            let ready = items
                .iter()
                .filter(|item| matches!(item.state, State::Ready(_)));
            for (item, chip) in ready.zip(chips.into_iter().chain(std::iter::repeat(None))) {
                context.extend(chip.map(|chip| chip.record(item.id.clone())));
                let image = item.kind == Kind::Image;
                // Its preview stands for the stored image until that loads.
                // Without one it shows as loading, as it is never fetched.
                if image {
                    let shown = match &item.preview {
                        Some(preview) => attach::SentImage::Ready(
                            preview.clone(),
                            tern_conversation_view::sent_images::ratio(preview.bytes()),
                        ),
                        None => attach::SentImage::Loading,
                    };
                    images.insert(item.id.clone().into(), shown);
                }
                attachments.push(LocalAttachment {
                    id: item.id.clone(),
                    name: item.name.clone(),
                    image,
                });
            }
        }
        let restore = Restore {
            place,
            draft: drafts::Draft {
                text: typed,
                attachments: items,
            },
        };
        self.outbox.push(
            Sent::new(
                thread,
                message,
                text,
                attachments,
                intent,
                jiff::Timestamp::now().to_string(),
                restore,
            )
            .with_context(context),
        );
        self.set_rows(cx);
    }

    /// Lets the server's copies of sent messages take their place, and their
    /// stored images show the local previews until their own bytes load.
    pub(super) fn settle_outbox(&mut self) {
        let handoffs = self.outbox.settle(&self.thread);
        if handoffs.is_empty() {
            return;
        }
        let mut images = self.sent_images.borrow_mut();
        for handoff in handoffs {
            // One with no preview leaves the stored image to be fetched.
            let Some(local @ attach::SentImage::Ready(..)) = images.remove(handoff.local.as_str())
            else {
                continue;
            };
            let stored = SharedString::from(handoff.stored);
            if !matches!(images.get(&stored), Some(attach::SentImage::Ready(..))) {
                images.insert(stored, local);
            }
        }
    }

    /// Takes back a message the server did not take, says why, and gives
    /// what it held back to its composer, unless something was typed there
    /// since. Returns whether the message was one sent here.
    pub fn send_failed(
        &mut self,
        message: &MessageId,
        reason: String,
        cx: &mut Context<Self>,
    ) -> bool {
        // A retry the server refused offers itself again.
        if self
            .retrying
            .as_ref()
            .is_some_and(|run| *message == command::restart_continuation_message(run))
        {
            self.retrying = None;
            self.command_error = Some((Attempt::Action, reason.into()));
            self.set_rows(cx);
            cx.notify();
            return true;
        }
        let Some(sent) = self.outbox.fail(message) else {
            return false;
        };
        {
            let mut images = self.sent_images.borrow_mut();
            for attachment in &sent.attachments {
                images.remove(attachment.id.as_str());
            }
        }
        if self.launching.as_ref() == Some(&sent.thread) {
            self.launching = None;
        }
        self.command_error = Some((Attempt::Message, reason.into()));
        let Restore { place, draft } = sent.restore;
        self.give_back(place, draft, cx);
        self.set_rows(cx);
        cx.notify();
        true
    }

    /// Gives `draft` back to the composer of `place`: to the composer on
    /// screen unless something was typed there since, or to the drafts the
    /// place keeps while another shows.
    pub(super) fn give_back(
        &mut self,
        place: Place,
        draft: drafts::Draft<Staged<attach::Preview>>,
        cx: &App,
    ) {
        if self.place.as_ref() == Some(&place) {
            let empty = self.restore.is_none()
                && self.composer.read(cx).value().trim().is_empty()
                && self.attachments.is_empty();
            if empty {
                self.restore = Some(draft.text);
                self.attachments = attach::Attachments::from_items(draft.attachments);
            }
        } else {
            self.drafts.put_back(place, draft);
        }
    }
}

/// How a message sent in `mode` shows until the server has it.
pub(super) fn intent(mode: tern_composer::dispatch::DispatchMode) -> Intent {
    match mode {
        tern_composer::dispatch::DispatchMode::Auto => Intent::Turn,
        tern_composer::dispatch::DispatchMode::Steer => Intent::Steer,
        tern_composer::dispatch::DispatchMode::Queue => Intent::Queue,
    }
}
