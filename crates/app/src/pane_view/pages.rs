//! The pages agents show in the conversation: which rows show one, for
//! `tern_preview_view::pages`, which shows them.

use tern_conversation_view::conversation::OnRead;
use tern_conversation_view::rows::DrawPage;
use tern_preview_view::pages::PageRow;

use super::*;

/// Tells `pages` which rows show one, each time that the rows were read.
pub(super) fn follow(pages: &Entity<Pages>) -> OnRead {
    let pages = pages.clone();
    Box::new(move |rows, cx| {
        let rows = rows.iter().enumerate().filter_map(|(at, row)| match row {
            Row::Page {
                attachment,
                title,
                height,
                ..
            } => Some(PageRow {
                at,
                attachment: attachment.clone(),
                title: title.clone(),
                height: *height,
            }),
            _ => None,
        });
        let rows = rows.collect();
        pages.update(cx, |pages, cx| pages.set_rows(rows, cx));
    })
}

/// Has a row show its page as `pages` has it.
pub(super) fn drawn_by(pages: &Entity<Pages>) -> DrawPage {
    let pages = pages.clone();
    Box::new(move |attachment, height, cx| Pages::render_page(&pages, attachment, height, cx))
}
