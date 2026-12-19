//! Browsing the user's sent prompts without replacing their draft.

use tern_composer::history::{recalled_text, with_staged_chips};
use tern_composer_view::history::at_boundary;

use super::*;

#[cfg(test)]
mod tests;

pub(super) struct History {
    draft: String,
    draft_chips: Vec<String>,
    entries: Vec<SharedString>,
    index: usize,
    pub(super) edited: bool,
}

impl ThreadView {
    /// Whether the composer holds a recalled message as it was sent.
    pub(super) fn browsing_history(&self) -> bool {
        self.composer_history
            .as_ref()
            .is_some_and(|history| !history.edited)
    }

    pub(super) fn recall_message(
        &mut self,
        down: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open.is_none()
            || self.restore.is_some()
            || self.queued_edit.is_some()
            || (down && self.composer_history.is_none())
            || self.active_question().is_some()
        {
            return;
        }
        let can_recall = self.composer.update(cx, |composer, cx| {
            composer.focus_handle(cx).is_focused(window)
                && composer.selected_range().is_empty()
                && composer.marked_text_range(window, cx).is_none()
                && at_boundary(composer, down)
        });
        if !can_recall {
            return;
        }

        if self.composer_history.is_none() {
            let entries: Vec<_> = self
                .rows
                .iter()
                .filter_map(|row| match row {
                    Row::Message {
                        author: Author::User,
                        attribution: None,
                        scheduled_task: None,
                        sender: None,
                        text,
                        ..
                    } if !text.trim().is_empty() => Some(text.clone()),
                    _ => None,
                })
                .collect();
            if entries.is_empty() {
                return;
            }
            self.composer_history = Some(History {
                draft: self.composer.read(cx).value().to_string(),
                draft_chips: self
                    .attachments
                    .items()
                    .iter()
                    .map(Staged::context_id)
                    .collect(),
                index: entries.len(),
                entries,
                edited: false,
            });
        }
        let Some(mut history) = self.composer_history.take() else {
            return;
        };
        let next = if down {
            history.index + 1
        } else {
            history.index.saturating_sub(1)
        };
        if next == history.index {
            self.composer_history = Some(history);
            cx.stop_propagation();
            return;
        }
        let text = if let Some(entry) = history.entries.get(next) {
            let text = with_staged_chips(&self.attachments, recalled_text(entry), &[]);
            history.index = next;
            history.edited = false;
            self.composer_history = Some(history);
            text
        } else {
            with_staged_chips(&self.attachments, history.draft, &history.draft_chips)
        };
        let caret = text.len();
        self.composer.update(cx, |composer, cx| {
            composer.set_value(
                tern_composer_view::chips::with_mention_chips(text),
                window,
                cx,
            );
            composer.set_selected_range(caret..caret, cx);
        });
        cx.stop_propagation();
        cx.notify();
    }

    /// Keep edits to a recalled message like any other draft. If the user
    /// was only browsing when they left, keep the draft they started with.
    pub(super) fn finish_composer_history(&mut self) {
        if let Some(history) = self.composer_history.take()
            && !history.edited
        {
            self.restore = Some(with_staged_chips(
                &self.attachments,
                history.draft,
                &history.draft_chips,
            ));
        }
    }
}
