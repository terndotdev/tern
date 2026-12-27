//! The files a page asks for with an `<input type="file">`. The system's panel
//! picks them, so only the person at the computer does: an agent may press the
//! button, but nothing here takes a path from it.

use std::rc::Rc;

use gpui_kit::*;
use tern_preview::host::FileRequest;

use super::PreviewPanel;
use crate::text::t;

impl PreviewPanel {
    /// Opens the system's panel for what the page asks for, and hands the page
    /// what is picked there. The panel stays open when the page is left or the
    /// tab closes, and what is picked then goes nowhere.
    pub(super) fn pick_files(&mut self, request: &Rc<FileRequest>, cx: &mut Context<Self>) {
        self.address_error = None;
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: !request.folders,
            directories: request.folders,
            multiple: request.multiple,
            prompt: None,
        });
        let request = Rc::downgrade(request);
        cx.spawn(async move |this, cx| {
            let picked = picked.await;
            // Closing the tab told the page that nothing was picked.
            let _ = this.update(cx, |this, cx| {
                let files = match picked {
                    Ok(Ok(files)) => files.unwrap_or_default(),
                    Ok(Err(_)) | Err(_) => {
                        this.address_error = Some(t(cx).files_failed.into());
                        Vec::new()
                    }
                };
                this.session.borrow_mut().answer_files(&request, &files);
                this.start_idle_timer(cx);
                cx.notify();
            });
        })
        .detach();
    }
}
