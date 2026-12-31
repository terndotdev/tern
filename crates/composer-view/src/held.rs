//! What the composer holds: its text, the files attached to it and the sent
//! prompts the user browses in it. The drafts of the places it is not on are
//! kept elsewhere (`tern_composer::drafts`). What takes the text's place
//! where no window is at hand waits for the next render.

use gpui_kit::component::input::TextareaState;
use gpui_kit::{App, Entity, Window};
use tern_composer::composer_attachments::{ComposerAttachments, Staged};
use tern_composer::drafts::Draft;

use crate::chips::with_mention_chips;
use crate::history::History;
use crate::intake::Preview;

#[cfg(test)]
mod tests;

/// What the composer holds. `P` names a place, such as a thread.
pub struct Held<P> {
    /// The text field, as [`crate::field::new`] makes it.
    pub field: Entity<TextareaState>,
    /// The images and files to send with the next message.
    pub attachments: ComposerAttachments<Preview>,
    /// The sent prompts the user browses.
    pub history: History,
    /// Text the field takes at the next render, which has the window setting
    /// it needs.
    waiting: Option<String>,
    /// Where the text and files belong.
    place: Option<P>,
}

impl<P: PartialEq> Held<P> {
    /// Nothing yet, in `field`, on no place.
    pub fn new(field: Entity<TextareaState>) -> Self {
        Self {
            field,
            attachments: ComposerAttachments::default(),
            history: History::default(),
            waiting: None,
            place: None,
        }
    }

    /// Where what it holds belongs.
    pub fn place(&self) -> Option<&P> {
        self.place.as_ref()
    }

    /// The text it holds: what waits for a render is it already.
    pub fn text(&self, cx: &App) -> String {
        self.waiting
            .clone()
            .unwrap_or_else(|| self.field.read(cx).value().to_string())
    }

    /// Whether text waits for a render, which the field does not show yet.
    pub fn text_waits(&self) -> bool {
        self.waiting.is_some()
    }

    /// Puts `text` in the place of the text at the next render.
    pub fn put_text(&mut self, text: String) {
        self.waiting = Some(text);
    }

    /// Puts `draft` in the place of what it holds.
    pub fn hold(&mut self, draft: Draft<Staged<Preview>>) {
        self.attachments = ComposerAttachments::from_items(draft.attachments);
        self.waiting = Some(draft.text);
    }

    /// A copy of what it holds.
    pub fn draft(&self, cx: &App) -> Draft<Staged<Preview>> {
        Draft {
            text: self.text(cx),
            attachments: self.attachments.items().to_vec(),
        }
    }

    /// Whether it holds nothing, so that a draft can come back to it.
    pub fn is_empty(&self, cx: &App) -> bool {
        self.waiting.is_none()
            && self.field.read(cx).value().trim().is_empty()
            && self.attachments.is_empty()
    }

    /// Takes what it holds, for what is to take its place.
    fn take(&mut self, cx: &App) -> Draft<Staged<Preview>> {
        let text = self.text(cx);
        self.waiting = None;
        Draft {
            text,
            attachments: self.attachments.take(),
        }
    }

    /// Puts the text that waits in the field, as the view renders.
    pub fn show_waiting(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(text) = self.waiting.take() {
            self.field.update(cx, |field, cx| {
                field.set_value(with_mention_chips(text), window, cx)
            });
        }
    }

    /// Empties the text once it was sent, and ends the browsing with it.
    pub fn sent(&mut self, window: &mut Window, cx: &mut App) {
        self.history.clear();
        self.field
            .update(cx, |field, cx| field.set_value("", window, cx));
    }

    /// Ends the browsing of sent prompts: a user who was only browsing gets
    /// back the draft they started with.
    pub fn end_browsing(&mut self) {
        if let Some(draft) = self.history.finish(&self.attachments) {
            self.waiting = Some(draft);
        }
    }

    /// Goes to `place`, and gives where it was with what it held there. It is to
    /// [`hold`](Self::hold) what is kept for `place` next. `None` where it is
    /// there already.
    pub fn leave(
        &mut self,
        place: Option<P>,
        cx: &App,
    ) -> Option<(Option<P>, Draft<Staged<Preview>>)> {
        if place == self.place {
            return None;
        }
        self.end_browsing();
        let held = self.take(cx);
        Some((std::mem::replace(&mut self.place, place), held))
    }
}
