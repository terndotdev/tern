//! Browsing the user's sent prompts from the composer without losing their
//! draft: the arrows browse only from the text's first line up, or its last
//! line down, as lines show wrapped. `tern_composer::history` says what the
//! text becomes.

use gpui_kit::base::input::BufferPoint;
use gpui_kit::component::RopeExt as _;
use gpui_kit::component::input::TextareaState;
use gpui_kit::{App, Entity, EntityInputHandler as _, Focusable as _, SharedString, Window};
use tern_composer::composer_attachments::{ComposerAttachments, Staged};
use tern_composer::history::{recalled_text, with_staged_chips};

use crate::chips::with_mention_chips;
use crate::intake::Preview;

/// The sent prompts the user browses, while they do, which the composer's
/// view holds.
#[derive(Default)]
pub struct History(Option<Browsing>);

/// Where the user is among their sent prompts.
struct Browsing {
    /// What the composer held before, with the attachments chipped in it.
    draft: String,
    draft_chips: Vec<String>,
    /// The sent prompts, the oldest first.
    sent: Vec<SharedString>,
    /// The one the composer holds. Past the last is the draft.
    index: usize,
    /// Whether the user edited it.
    edited: bool,
}

impl History {
    /// Whether the user browses their sent prompts, edited or not.
    pub fn is_open(&self) -> bool {
        self.0.is_some()
    }

    /// Whether the composer holds a sent prompt as it was sent.
    pub fn shows_sent(&self) -> bool {
        self.0.as_ref().is_some_and(|browsing| !browsing.edited)
    }

    /// Notes that the user changed the text.
    pub fn text_changed(&mut self) {
        if let Some(browsing) = &mut self.0 {
            browsing.edited = true;
        }
    }

    /// Forgets the draft, as once the composer's text was sent.
    pub fn clear(&mut self) {
        self.0 = None;
    }

    /// Ends the browsing, as when the composer turns to another thread.
    /// Edits to a sent prompt stay like any other draft. A user who was only
    /// browsing gets the draft they started with back, which it returns to
    /// put in the composer.
    pub fn finish(&mut self, attachments: &ComposerAttachments<Preview>) -> Option<String> {
        let browsing = self.0.take().filter(|browsing| !browsing.edited)?;
        Some(with_staged_chips(
            attachments,
            browsing.draft,
            &browsing.draft_chips,
        ))
    }

    /// Takes Up, or Down when `down`, in `field`: puts the prompt sent
    /// before or after the one there in its place, or the draft after the
    /// last. `sent` reads the user's sent prompts, the oldest first, as the
    /// browsing starts. The key keeps moving the caret inside the text, and
    /// `field` keeps a syllable being composed. Returns whether the text
    /// changed.
    pub fn browse(
        &mut self,
        down: bool,
        field: &Entity<TextareaState>,
        attachments: &ComposerAttachments<Preview>,
        sent: impl FnOnce(&App) -> Vec<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if down && self.0.is_none() {
            return false;
        }
        let can_browse = field.update(cx, |field, cx| {
            field.focus_handle(cx).is_focused(window)
                && field.selected_range().is_empty()
                && field.marked_text_range(window, cx).is_none()
                && at_boundary(field, down)
        });
        if !can_browse {
            return false;
        }

        if self.0.is_none() {
            let sent = sent(cx);
            if sent.is_empty() {
                return false;
            }
            self.0 = Some(Browsing {
                draft: field.read(cx).value().to_string(),
                draft_chips: attachments.items().iter().map(Staged::context_id).collect(),
                index: sent.len(),
                sent,
                edited: false,
            });
        }
        let Some(mut browsing) = self.0.take() else {
            return false;
        };
        cx.stop_propagation();
        let next = if down {
            browsing.index + 1
        } else {
            browsing.index.saturating_sub(1)
        };
        if next == browsing.index {
            self.0 = Some(browsing);
            return false;
        }
        let text = if let Some(prompt) = browsing.sent.get(next) {
            let text = with_staged_chips(attachments, recalled_text(prompt), &[]);
            browsing.index = next;
            browsing.edited = false;
            self.0 = Some(browsing);
            text
        } else {
            with_staged_chips(attachments, browsing.draft, &browsing.draft_chips)
        };
        let caret = text.len();
        field.update(cx, |field, cx| {
            field.set_value(with_mention_chips(text), window, cx);
            field.set_selected_range(caret..caret, cx);
        });
        true
    }
}

/// Whether the caret of `composer` is on its first line shown, or its last
/// when `down`, so an arrow that way browses the sent prompts.
fn at_boundary(composer: &TextareaState, down: bool) -> bool {
    let map = composer.display_map();
    if map.display_row_count() <= 1 {
        return true;
    }
    let point = map
        .text()
        .offset_to_point(composer.cursor().min(map.text().len()));
    let row = map
        .buffer_pos_to_display_pos(BufferPoint::new(point.row, point.column))
        .row;
    if down {
        row + 1 == map.display_row_count()
    } else {
        row == 0
    }
}
