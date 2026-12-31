//! What a key that sends does while an input method still marks the text it
//! is composing.
//!
//! An input method that is done with a key commits its text first and only
//! then forwards the key, or keeps the key for itself. That holds for AppKit,
//! IMM32, XIM and Wayland's text input alike. So a key that finds nothing
//! marked is an ordinary one, whatever was committed just before it.

use gpui_kit::component::input::Enter;

use super::*;

/// The text an input method marks in the composer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Marked {
    /// Hangul, which is already the text the user typed. A Korean input
    /// method marks the last syllable until the next key, so there is nothing
    /// to confirm and the key does its work at once.
    Hangul,
    /// Anything else, such as kana, pinyin or a dead key. It may turn into
    /// other text, so the key only confirms it.
    Candidate,
}

impl ThreadView {
    /// What the input method marks in the composer, if anything.
    pub(super) fn marked(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<Marked> {
        self.held.field.update(cx, |field, cx| {
            let range = field.marked_text_range(window, cx)?;
            let text = field.text_for_range(range, &mut None, window, cx)?;
            Some(if text.chars().all(is_hangul) {
                Marked::Hangul
            } else {
                Marked::Candidate
            })
        })
    }

    /// All the text of the composer while an input method composes in it, which the field
    /// tells no one of until that is done.
    pub(in crate::thread_view) fn text_composed(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.marked(window, cx)?;
        Some(self.held.field.read(cx).value().to_string())
    }

    /// Keeps the marked text in the composer as it is.
    pub(super) fn keep_marked(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.held.field.update(cx, |field, cx| {
            field.unmark_text(window, cx);
            cx.notify();
        });
    }

    /// Takes the mark off before the `@` and `/` menu and the text field get
    /// the Enter. A field that still has one would put the new line of
    /// Shift+Enter in place of the marked text.
    pub(super) fn composition_enter(
        &mut self,
        _: &Enter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.held.field.focus_handle(cx).is_focused(window) {
            return;
        }
        let Some(marked) = self.marked(window, cx) else {
            return;
        };
        self.keep_marked(window, cx);
        if marked == Marked::Candidate {
            cx.stop_propagation();
        }
    }
}

/// Whether `c` is a Hangul syllable or one of the letters it is made of.
fn is_hangul(c: char) -> bool {
    matches!(
        c,
        '가'..='힣'
            | '\u{1100}'..='\u{11ff}'
            | '\u{3130}'..='\u{318f}'
            | '\u{a960}'..='\u{a97f}'
            | '\u{d7b0}'..='\u{d7ff}'
    )
}
