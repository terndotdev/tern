//! The images and files of the thread view. What the composer attaches is
//! taken in by `tern_composer_view::intake` and drawn by
//! `tern_composer_view::attachments`; a sent message's images are fetched
//! here and drawn by `tern_conversation_view::sent_images`.

use tern_composer_view::attachments::Gallery;
pub(super) use tern_composer_view::intake::Preview;
use tern_composer_view::intake::preview;
pub(super) use tern_conversation_view::images::{SentImage, SentImages};
use tern_conversation_view::rows::{preload_opened, unfetched};
use tern_conversation_view::sent_images::ratio;

use super::*;

#[cfg(test)]
mod tests;

impl ThreadView {
    /// Asks for the images of the rows and the queue that are not fetched
    /// yet, and reads the images steps opened.
    pub(super) fn load_sent_images(&mut self, cx: &mut Context<Self>) {
        let queued = self.conversation.thread.queued_messages();
        for id in unfetched(self.conversation.rows(), &queued, &self.sent_images) {
            cx.emit(ThreadViewEvent::LoadAttachment(id));
        }
        preload_opened(
            self.conversation.rows(),
            self.conversation.folder().map(|folder| folder.as_ref()),
            cx,
        );
    }

    /// Takes the bytes of a sent image or a page, or why they did not load.
    pub fn attachment_bytes(
        &mut self,
        id: String,
        result: Result<Vec<u8>, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(result) = self.pages.take_bytes(&id, result, cx) else {
            return;
        };
        let image = result
            .ok()
            .and_then(|bytes| Some(SentImage::Ready(preview(&bytes)?, ratio(&bytes))))
            .unwrap_or(SentImage::Failed);
        // The bytes of one asked for in a thread left since are of no use.
        if let Some(asked) = self.sent_images.borrow_mut().get_mut(id.as_str()) {
            *asked = image;
            cx.notify();
        }
    }

    /// Lets go of the images of the thread the reader leaves. Those of
    /// messages on their way stay, since the server cannot send them yet, and
    /// so do those the viewer steps through while it is open.
    pub(super) fn leave_sent_images(&mut self, cx: &App) {
        let kept = self.kept_images(cx);
        (self.sent_images.borrow_mut()).retain(|id, _| kept.contains(id));
    }

    /// Asks for the images that did not come again with the next rows: the
    /// connection they were asked for on is gone.
    pub(super) fn retry_sent_images(&mut self, cx: &App) {
        let kept = self.kept_images(cx);
        (self.sent_images.borrow_mut())
            .retain(|id, image| matches!(image, SentImage::Ready(..)) || kept.contains(id));
    }

    fn kept_images(&self, cx: &App) -> HashSet<SharedString> {
        let sent = (self.talk.sending().images()).map(|id| SharedString::from(id.to_owned()));
        let viewer = self.viewer.as_ref().map(|(viewer, ..)| viewer.read(cx));
        let viewed = viewer.into_iter().flat_map(|viewer| viewer.sent_ids());
        sent.chain(viewed.cloned()).collect()
    }
}

/// Has the thumbnails of the composer open the image viewer over the view of `cx`.
pub(super) fn gallery(cx: &Context<ThreadView>) -> Gallery {
    #[expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]
    let view = cx.weak_entity();
    Box::new(move |pictures| {
        let pictures = pictures.into_iter();
        let items: images::Items = pictures
            .map(|(name, picture)| images::ViewerItem {
                name,
                source: images::Source::Image(picture),
                location: None,
            })
            .collect();
        Box::new(move |tile, index| images::viewable(tile, &items, index, &view))
    })
}
