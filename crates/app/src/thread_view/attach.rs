//! What the image viewer and the menu of an image go by, in the conversation and in the
//! composer.

use tern_composer_view::attachments::Gallery;
pub(super) use tern_composer_view::intake::Preview;
use tern_conversation_view::over::Within;

use super::*;

#[cfg(test)]
mod tests;

impl ThreadView {
    /// What one of its images goes by in the viewer and in its menu.
    pub fn within(&self, cx: &App) -> Within {
        let conversation = self.conversation.read(cx);
        Within {
            images: conversation.images().clone(),
            folder: conversation.folder().cloned(),
            home: self.composer.read(cx).field().focus_handle(cx),
        }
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
