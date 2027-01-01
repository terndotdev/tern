//! What the state has of the conversation beside the items of its thread. A message shows the
//! moment it is sent, as upstream's optimistic user messages do: in the conversation, or in
//! the queue, with the thread working, until the server's copy takes its place.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{Context, Image};
use tern_conversation::facts::Silence;
use tern_conversation::outbox::Outbox;
use tern_protocol::ids::{RunId, RuntimeRequestId};

use super::{Ask, Conversation, Fetch};
use crate::images::{self, SentImage};
use crate::rows::{preload_opened, unfetched};
use crate::sent_images::ratio;

/// What the state says of a conversation.
pub struct Shown {
    /// The messages on their way that show here.
    pub sending: Outbox,
    /// Whether the run under way is being stopped.
    pub stopping: bool,
    /// The agent of the run under way by its name, while it does not answer.
    pub silence: Option<Silence>,
    /// The requests whose answers are on their way.
    pub responding: Rc<HashSet<RuntimeRequestId>>,
    /// The run whose queued message the composer holds to edit.
    pub editing: Option<RunId>,
    /// Whether a question holds the composer, so that no message is edited there.
    pub asks: bool,
    /// Whether the thread's provider can rewind it.
    pub can_rewind: bool,
}

impl Shown {
    /// That of a conversation that the state has nothing of.
    pub fn nothing() -> Self {
        Self {
            sending: Outbox::default(),
            stopping: false,
            silence: None,
            responding: Rc::default(),
            editing: None,
            asks: false,
            can_rewind: true,
        }
    }
}

impl Conversation {
    /// Goes on with what the state has of it now. `previews` are those of the images on their
    /// way.
    pub fn show(
        &mut self,
        shown: Shown,
        previews: Vec<(String, Option<Arc<Image>>)>,
        cx: &mut Context<Self>,
    ) {
        let edits = self.shown.editing != shown.editing;
        let rewinds = self.shown.can_rewind != shown.can_rewind;
        let before = std::mem::replace(&mut self.shown, shown);
        self.follow_sent(&before.sending, previews, cx);
        if rewinds {
            self.set_rows(cx);
        }
        if edits {
            self.remeasure_queue(cx);
        }
        cx.notify();
    }

    /// Whether the thread works, or a message just sent is about to make it.
    pub fn is_working(&self) -> bool {
        self.thread.is_working() || self.shown.sending.shown().next().is_some()
    }

    /// Whether a message is on its way. It shows at once, before the thread has loaded or, for
    /// a new one, before it exists.
    pub fn is_sending(&self) -> bool {
        !self.shown.sending.is_empty()
    }

    /// Goes on with the messages on their way, as they were `before`. The
    /// previews stand for the images they carry until the stored ones load.
    /// One without shows as loading, as it is never fetched.
    fn follow_sent(
        &mut self,
        before: &Outbox,
        previews: Vec<(String, Option<Arc<Image>>)>,
        cx: &mut Context<Self>,
    ) {
        let sending = &self.shown.sending;
        if sending == before {
            return;
        }
        {
            let mut images = self.images.sent.borrow_mut();
            for (id, preview) in previews {
                images.entry(id.into()).or_insert_with(|| match preview {
                    Some(preview) => {
                        let ratio = ratio(preview.bytes());
                        SentImage::Ready(preview, ratio)
                    }
                    None => SentImage::Loading,
                });
            }
            // Those of a message that did not go are of no more use.
            let here: HashSet<&str> = sending.images().collect();
            for gone in before.images().filter(|id| !here.contains(id)) {
                images.remove(gone);
            }
        }
        // One that was just sent shows at the end.
        self.stay_here(cx);
        self.set_rows(cx);
    }

    /// Lets the server's copies of sent messages take their place, and their
    /// stored images show the local previews until their own bytes load.
    pub(super) fn settle_sent(&mut self, cx: &mut Context<Self>) {
        let settled = self.shown.sending.settle(&self.thread);
        if settled.is_empty() {
            return;
        }
        let (messages, handoffs): (Vec<_>, Vec<_>) = settled.into_iter().unzip();
        images::hand_over(&self.images.sent, handoffs.concat());
        self.asks.send(Ask::Echoed(messages), cx);
    }

    /// Asks for the images of the rows and the queue that are not fetched
    /// yet, and reads the images steps opened.
    pub(super) fn load_images(&mut self, cx: &mut Context<Self>) {
        let queued = self.thread.queued_messages();
        for id in unfetched(&self.rows, &queued, &self.images.sent) {
            self.asks.send(Ask::Fetch(Fetch::Image(id)), cx);
        }
        let folder = self.folder.as_ref().map(|folder| folder.as_ref());
        preload_opened(&self.rows, folder, cx);
    }

    /// Takes a sent image that it asked for, or that it did not load.
    pub fn image_came(&mut self, id: &str, image: Option<Arc<Image>>, cx: &mut Context<Self>) {
        // That of one asked for in a thread left since is of no use.
        if let Some(asked) = self.images.sent.borrow_mut().get_mut(id) {
            *asked = image.map_or(SentImage::Failed, |image| {
                let ratio = ratio(image.bytes());
                SentImage::Ready(image, ratio)
            });
            cx.notify();
        }
    }

    /// Lets go of the images of the thread the reader leaves. Those of
    /// messages on their way stay, since the server cannot send them yet, and
    /// so do those that the viewer steps through while it is open.
    pub(super) fn leave_images(&self) {
        let sent: HashSet<&str> = self.shown.sending.images().collect();
        (self.images.sent).retain(|id, _| sent.contains(id.as_ref()));
    }

    /// Asks for the images that did not come again with the next rows: the
    /// connection they were asked for on is gone.
    pub(super) fn retry_images(&self) {
        let sent: HashSet<&str> = self.shown.sending.images().collect();
        (self.images.sent).retain(|id, image| {
            matches!(image, SentImage::Ready(..)) || sent.contains(id.as_ref())
        });
    }
}
