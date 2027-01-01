//! What the composer holds: its text, the files attached to it and the sent
//! prompts the user browses in it. The drafts of the places it is not on are
//! kept elsewhere (`tern_composer::drafts`). What takes the text's place
//! where no window is at hand waits for the next render.

use gpui_kit::component::input::TextareaState;
use gpui_kit::{App, Entity, Window};
use tern_composer::attachments::AttachError;
use tern_composer::composer_attachments::{ComposerAttachments, Staged};
use tern_composer::drafts::Draft;
use tern_composer::returned::Insertion;

use crate::chips::{self, with_mention_chips};
use crate::history::History;
use crate::intake::Preview;

#[cfg(test)]
mod tests;

/// What the composer holds.
pub(crate) struct Held {
    /// The text field, as [`crate::field::new`] makes it.
    pub field: Entity<TextareaState>,
    /// The images and files to send with the next message.
    pub attachments: ComposerAttachments<Preview>,
    /// The sent prompts the user browses.
    pub history: History,
    /// Something came back to its place, which it takes once nothing is being
    /// composed in the field.
    pub draft_waits: bool,
    /// Text the field takes at the next render, which has the window setting
    /// it needs.
    waiting: Option<String>,
}

impl Held {
    /// Nothing yet, in `field`.
    pub fn new(field: Entity<TextareaState>) -> Self {
        Self {
            field,
            attachments: ComposerAttachments::default(),
            history: History::default(),
            draft_waits: false,
            waiting: None,
        }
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

    /// Takes what comes back from a message that did not go, where
    /// `insertion` says. An error says which limit of a message all the files
    /// are over now.
    pub fn take_back(
        &mut self,
        insertion: Insertion<Preview>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), AttachError> {
        self.show_waiting(window, cx);
        let Insertion {
            at,
            text,
            files_at,
            files,
        } = insertion;
        let within = self.attachments.bring_back(files_at, files);
        if !text.is_empty() {
            chips::bring_back(&self.field, at, text, window, cx);
        }
        within
    }

    /// Puts the text that waits in the field, as the view renders.
    pub fn show_waiting(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(text) = self.waiting.take() {
            self.field.update(cx, |field, cx| {
                field.set_value(with_mention_chips(text), window, cx)
            });
        }
    }

    /// Ends the browsing of sent prompts: a user who was only browsing gets
    /// back the draft they started with.
    pub fn end_browsing(&mut self) {
        if let Some(draft) = self.history.finish(&self.attachments) {
            self.waiting = Some(draft);
        }
    }

    /// Gives what it holds, as the composer goes elsewhere. It is to [`hold`](Self::hold) what
    /// is kept there next.
    pub fn leave(&mut self, cx: &App) -> Draft<Staged<Preview>> {
        self.end_browsing();
        // That stays where it came back to.
        self.draft_waits = false;
        let text = self.text(cx);
        self.waiting = None;
        Draft {
            text,
            attachments: self.attachments.take(),
        }
    }
}
