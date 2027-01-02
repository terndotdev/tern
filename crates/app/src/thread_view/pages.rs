//! The pages agents show in the conversation: which rows show one, for
//! `tern_preview_view::pages`, which shows them.

use tern_preview_view::pages::PageRow;

use super::*;

impl ThreadView {
    /// Tells the pages which rows show one, as the rows change.
    pub(super) fn load_pages(&mut self, cx: &mut Context<Self>) {
        let rows = self
            .conversation
            .rows()
            .iter()
            .enumerate()
            .filter_map(|(at, row)| match row {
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
            })
            .collect();
        self.pages.update(cx, |pages, cx| pages.set_rows(rows, cx));
    }
}
