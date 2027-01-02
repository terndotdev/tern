//! Browsing the user's sent prompts in the composer without losing their
//! draft: the text a sent prompt comes back as, and the draft's attachments
//! kept with it. The composer's view keeps where the browsing is.

use tern_conversation_interface::context_references;

use crate::composer_attachments::{ComposerAttachments, chip_links};
use crate::composer_menu::show_mentions;

/// The sent prompt `text` as the composer recalls it: each context link as
/// its label, and each file mention as its file's name.
pub fn recalled_text(text: &str) -> String {
    let mut recalled = String::with_capacity(text.len());
    let mut last = 0;
    for reference in context_references::references(text) {
        recalled.push_str(&text[last..reference.range.start]);
        recalled.push_str(&reference.label);
        last = reference.range.end;
    }
    recalled.push_str(&text[last..]);
    show_mentions(&recalled).0
}

/// `text` with the chips of `attachments`, which stay staged: the chips of
/// `draft_chips` still in the text keep their places, those no longer
/// chipped leave it, and the chips of attachments added while browsing go
/// at its end.
pub fn with_staged_chips<P>(
    attachments: &ComposerAttachments<P>,
    mut text: String,
    draft_chips: &[String],
) -> String {
    let chips = chip_links(&text);
    for chip in chips.iter().rev() {
        if draft_chips.contains(&chip.context_id)
            && attachments
                .by_context_id(&chip.context_id)
                .is_none_or(|item| !item.chipped)
        {
            text.replace_range(chip.range.clone(), "");
        }
    }
    for attachment in attachments.items().iter().filter(|item| item.chipped) {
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
