//! The pages agents show in the conversation: which rows show one, and what
//! `tern_preview_view::pages`, which shows them, asks of the thread view.

use tern_preview_view::pages::{Host, PageRow, Pages};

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
        self.pages.set_rows(rows, cx);
    }
}

impl Host for ThreadView {
    fn pages(&mut self) -> &mut Pages {
        &mut self.pages
    }

    fn fetch_page(attachment: String, cx: &mut Context<Self>) {
        cx.emit(ThreadViewEvent::LoadAttachment(attachment));
    }

    fn take_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_composer(window, cx);
    }
}
