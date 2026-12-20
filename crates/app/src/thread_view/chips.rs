//! Which links in a sent message's text become chips, as upstream's
//! `UserMessageContextChips`: `tern_conversation::message_context` decides,
//! and a link that does not shows as its label. The text with its chips is
//! drawn by `tern_conversation_view::chip_text`.

use tern_composer::attachments::format_size;
use tern_composer::composer_menu;
use tern_conversation::SentAttachment;
use tern_conversation::message_context::{self, Chip, Part};
pub(super) use tern_conversation_view::chip_text::ChipText;
use tern_conversation_view::chip_text::{self, MessageChip};
use tern_conversation_view::message_chips::chip_link;
use tern_protocol::command::ContextRecord;

use super::*;

/// `text` with its chips and thread links, or `None` when it shows as plain text.
pub(super) fn chip_text(
    text: &str,
    context: &[ContextRecord],
    attachments: &[SentAttachment<'_>],
    locale: Locale,
) -> Option<ChipText> {
    let parts = message_context::parts(text, context, attachments);
    if !message_context::has_inline_elements(&parts) {
        return None;
    }
    let mut source = String::with_capacity(text.len());
    let mut chips = Vec::new();
    let last = parts.len() - 1;
    for (index, part) in parts.into_iter().enumerate() {
        match part {
            Part::ThreadLink { href, label } => {
                source.push_str(&message_context::thread_markdown(&href, &label))
            }
            Part::Text(words) => {
                // Markdown has no break to give a line break at either end.
                let mut words = words.as_str();
                if index == 0 {
                    words = words.trim_start_matches(['\n', '\r']);
                }
                if index == last {
                    words = words.trim_end();
                }
                let (shown, mentions) = composer_menu::show_mentions(words);
                let mut at = 0;
                for mention in mentions {
                    let line_start = index == 0 && at == 0;
                    source.push_str(&message_context::escape(
                        &shown[at..mention.start],
                        line_start,
                    ));
                    let name = &shown[mention.clone()];
                    source.push_str(&chip_link(chips.len(), name));
                    chips.push(MessageChip::Mention {
                        name: name.to_owned().into(),
                    });
                    at = mention.end;
                }
                let line_start = index == 0 && at == 0;
                source.push_str(&message_context::escape(&shown[at..], line_start));
            }
            Part::Chip(chip) => {
                let chip = match chip {
                    Chip::Image {
                        attachment,
                        name,
                        size_bytes,
                    } => MessageChip::Image {
                        attachment: attachment.to_owned().into(),
                        name: name.into(),
                        size: format_size(size_bytes, locale).into(),
                    },
                    Chip::File {
                        attachment,
                        file_name,
                        name,
                        size_bytes,
                    } => MessageChip::File {
                        attachment: attachment.to_owned().into(),
                        file_name: file_name.to_owned().into(),
                        name: name.into(),
                        size: format_size(size_bytes, locale).into(),
                    },
                    Chip::Thread { thread, title } => MessageChip::Thread {
                        thread: thread.clone(),
                        title: title.to_owned().into(),
                    },
                };
                let label = match &chip {
                    MessageChip::Image { name, .. }
                    | MessageChip::File { name, .. }
                    | MessageChip::Mention { name } => name,
                    MessageChip::Thread { title, .. } => title,
                };
                source.push_str(&chip_link(chips.len(), label));
                chips.push(chip);
            }
        }
    }
    Some(ChipText::new(source.into(), chips.into()))
}

/// What a sent message's chips ask of the thread view.
impl chip_text::Host for ThreadView {
    fn open_attachment(&mut self, attachment: String, file_name: String, cx: &mut Context<Self>) {
        cx.emit(ThreadViewEvent::OpenAttachment(attachment, file_name));
    }

    fn open_link(href: &str, other_way: bool, window: &mut Window, cx: &mut App) {
        crate::workspace::open_link(href, other_way, window, cx)
    }
}
