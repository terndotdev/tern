//! Browsing the user's sent prompts without replacing their draft.

use gpui_kit::base::input::BufferPoint;
use tern_composer::composer_attachments::chip_links;
use tern_composer::composer_menu::show_mentions;
use tern_conversation::message_context;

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
            let text = self.with_staged_chips(recalled_text(entry), &[]);
            history.index = next;
            history.edited = false;
            self.composer_history = Some(history);
            text
        } else {
            self.with_staged_chips(history.draft, &history.draft_chips)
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
            self.restore = Some(self.with_staged_chips(history.draft, &history.draft_chips));
        }
    }

    /// Draft attachments stay staged. Restore the positions of chips still
    /// in the draft, and append chips for attachments added while browsing.
    fn with_staged_chips(&self, mut text: String, draft_chips: &[String]) -> String {
        let chips = chip_links(&text);
        for chip in chips.iter().rev() {
            if draft_chips.contains(&chip.context_id)
                && self
                    .attachments
                    .by_context_id(&chip.context_id)
                    .is_none_or(|item| !item.chipped)
            {
                text.replace_range(chip.range.clone(), "");
            }
        }
        for attachment in self.attachments.items().iter().filter(|item| item.chipped) {
            let id = attachment.context_id();
            if chips.iter().any(|chip| chip.context_id == id) {
                continue;
            }
            if !text.is_empty() && !text.ends_with(char::is_whitespace) {
                text.push(' ');
            }
            text.push_str(&attachment.chip());
        }
        text
    }
}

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

fn recalled_text(text: &str) -> String {
    let mut recalled = String::with_capacity(text.len());
    let mut last = 0;
    for reference in message_context::references(text) {
        recalled.push_str(&text[last..reference.range.start]);
        recalled.push_str(&reference.label);
        last = reference.range.end;
    }
    recalled.push_str(&text[last..]);
    show_mentions(&recalled).0
}
