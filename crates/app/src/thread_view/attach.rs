//! The images and files of the thread view. What the composer attaches is
//! taken in by `tern_composer_view::intake` and drawn by
//! `tern_composer_view::attachments`; a sent message's images are fetched
//! here and drawn by `tern_conversation_view::sent_images`.

use tern_composer_view::attachments::Gallery;
pub(super) use tern_composer_view::intake::Preview;
use tern_composer_view::intake::preview;
pub(super) use tern_conversation_view::images::{SentImage, SentImages};
use tern_conversation_view::over::Within;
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
        for id in unfetched(self.conversation.rows(), &queued, &self.images.sent) {
            self.asks.send(PaneAsk::LoadAttachment(id), cx);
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
        let taken = (self.pages).update(cx, |pages, cx| pages.take_bytes(&id, result, cx));
        let Some(result) = taken else {
            return;
        };
        let image = result
            .ok()
            .and_then(|bytes| Some(SentImage::Ready(preview(&bytes)?, ratio(&bytes))))
            .unwrap_or(SentImage::Failed);
        // The bytes of one asked for in a thread left since are of no use.
        if let Some(asked) = self.images.sent.borrow_mut().get_mut(id.as_str()) {
            *asked = image;
            cx.notify();
        }
    }

    /// Lets go of the images of the thread the reader leaves. Those of
    /// messages on their way stay, since the server cannot send them yet, and
    /// so do those that the viewer steps through while it is open.
    pub(super) fn leave_sent_images(&self) {
        let sent: HashSet<&str> = self.talk.sending().images().collect();
        (self.images.sent).retain(|id, _| sent.contains(id.as_ref()));
    }

    /// Asks for the images that did not come again with the next rows: the
    /// connection they were asked for on is gone.
    pub(super) fn retry_sent_images(&self) {
        let sent: HashSet<&str> = self.talk.sending().images().collect();
        (self.images.sent).retain(|id, image| {
            matches!(image, SentImage::Ready(..)) || sent.contains(id.as_ref())
        });
    }

    /// What one of its images goes by in the viewer and in its menu.
    pub fn within(&self, cx: &App) -> Within {
        Within {
            images: self.images.clone(),
            folder: self.conversation.folder().cloned(),
            home: self.composer.read(cx).field().focus_handle(cx),
        }
    }
}

impl ImageHost for ThreadView {
    fn images(&self) -> &Images {
        &self.images
    }
}

/// Has the thumbnails of the composer ask for the image viewer by `asks`.
pub(super) fn gallery(asks: Sends<ImageAsk>) -> Gallery {
    Box::new(move |pictures| {
        let pictures = pictures.into_iter();
        let items: images::Items = pictures
            .map(|(name, picture)| images::ViewerItem {
                name,
                source: images::Source::Image(picture),
                location: None,
            })
            .collect();
        Box::new(move |tile, index| images::viewable(tile, &items, index, &asks))
    })
}
