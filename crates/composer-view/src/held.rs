//! What the composer holds: its text, the files attached to it and the sent
//! prompts the user browses in it, with the drafts of the places it is not
//! on, which `tern_composer::drafts` keeps. What takes the text's place
//! where no window is at hand waits for the next render.

use std::hash::Hash;

use gpui_kit::component::input::TextareaState;
use gpui_kit::{App, Entity, Window};
use tern_composer::composer_attachments::{ComposerAttachments, Staged};
use tern_composer::drafts::{Draft, Drafts};

use crate::chips::with_mention_chips;
use crate::history::History;
use crate::intake::Preview;

#[cfg(test)]
mod tests;

/// What the composer holds, and the drafts of the places it is not on. `P`
/// names a place, such as a thread.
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
    drafts: Drafts<P, Staged<Preview>>,
}

impl<P: Eq + Hash> Held<P> {
    /// Nothing yet, in `field`, on no place.
    pub fn new(field: Entity<TextareaState>) -> Self {
        Self {
            field,
            attachments: ComposerAttachments::default(),
            history: History::default(),
            waiting: None,
            place: None,
            drafts: Drafts::default(),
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

    /// Takes what it holds, for what is to take its place.
    pub fn take(&mut self, cx: &App) -> Draft<Staged<Preview>> {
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

    /// Keeps what it holds for the place it is on, and brings back the draft
    /// kept for `place`. Returns whether that was another place.
    pub fn move_to(&mut self, place: Option<P>, cx: &App) -> bool {
        if place == self.place {
            return false;
        }
        self.end_browsing();
        let current = self.take(cx);
        let kept = self
            .drafts
            .switch(self.place.take(), current, place.as_ref());
        self.place = place;
        self.hold(kept);
        true
    }

    /// Gives `draft` back to `place`, as when its message did not go: to the
    /// composer while it is there and holds nothing since, or to the drafts.
    pub fn give_back(&mut self, place: P, draft: Draft<Staged<Preview>>, cx: &App) {
        if self.place.as_ref() == Some(&place) {
            let empty = self.waiting.is_none()
                && self.field.read(cx).value().trim().is_empty()
                && self.attachments.is_empty();
            if empty {
                self.hold(draft);
            }
        } else {
            self.drafts.put_back(place, draft);
        }
    }

    /// The attachments of the drafts it is not on, to finish one that was on
    /// its way in when its draft was put away.
    pub fn put_away(&mut self) -> impl Iterator<Item = &mut Staged<Preview>> {
        self.drafts.attachments_mut()
    }
}
