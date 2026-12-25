//! An input method can commit its text and then forward the very Enter
//! that committed it. By the time the textarea asks to send, the mark is gone.

use gpui_kit::component::input::{Enter, InputEditsEvent};

use super::*;

impl ThreadView {
    pub(in crate::thread_view) fn composer_edited(
        &mut self,
        field: &Entity<TextareaState>,
        event: &InputEditsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // XIM can show preedit in its own window. All the field sees is a
        // single Hangul character inserted before the forwarded key. With
        // inline preedit the kit reports the commit as a whole-field edit.
        let [(edit, text)] = event.edits() else {
            self.hangul_commit = false;
            return;
        };
        const HANGUL_BYTES: usize = '가'.len_utf8();
        let cursor = field.read(cx).cursor();
        let single = edit.new_end_byte == cursor && cursor == edit.start_byte + HANGUL_BYTES;
        // A selection can shrink or disappear when the syllable replaces it.
        let inline = self.inline_preedit && edit.start_byte == 0 && edit.new_end_byte == text.len();
        self.hangul_commit = (single || inline)
            && field.focus_handle(cx).is_focused(window)
            && cursor.checked_sub(HANGUL_BYTES).is_some_and(|start| {
                matches!(
                    text.get_char(start),
                    Ok('가'..='힣' | 'ㄱ'..='ㆎ' | '\u{1100}'..='\u{11ff}')
                )
            });
    }

    /// Wait for the edit emitted by unmarking, but keep a held Enter
    /// with its composition until the key comes up.
    pub(super) fn finish_composer_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.defer_in(window, |this, _, _| this.hangul_commit = false);
    }

    pub(super) fn composition_enter(
        &mut self,
        action: &Enter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action.shift || !self.held.field.focus_handle(cx).is_focused(window) {
            return;
        }
        let marked = self.held.field.update(cx, |field, cx| {
            if field.marked_text_range(window, cx).is_none() {
                return false;
            }
            field.unmark_text(window, cx);
            cx.notify();
            true
        });
        if marked || (!action.secondary && self.hangul_commit) {
            cx.stop_propagation();
        }
    }
}
