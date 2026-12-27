//! What the tab shows until its first page does, or the first since one did
//! not load: a spinner in the middle. A page that is there stays while the
//! next one loads, with the bar under the address.

use std::time::Duration;

use super::*;
use crate::placeholder::Placeholder;

/// How long a page that came has to draw something before it shows anyway.
const DRAWS: Duration = Duration::from_secs(1);

impl PreviewPanel {
    /// Keeps the spinner over the page that came until its web view shows what
    /// it drew.
    pub(super) fn wait_for_first_paint(&mut self, cx: &mut Context<Self>) {
        let presented = self.session.borrow_mut().presented();
        self.first_paint = Some(cx.spawn(async move |this, cx| {
            let late = cx.background_executor().timer(DRAWS);
            tokio::select! {
                _ = presented => {}
                () = late => {}
            }
            // This only fails once the tab closed.
            let _ = this.update(cx, |this, cx| {
                this.first_paint = None;
                cx.notify();
            });
        }));
    }

    pub(super) fn render_first_page(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self.session.borrow();
        let coming = self.first_paint.is_some() || self.idle.renewing.is_some();
        if !(session.awaits_page() || coming && session.failure().is_none()) {
            return None;
        }
        drop(session);
        Some(
            div()
                .absolute()
                .inset_0()
                .bg(cx.theme().background)
                // The page before one that failed may still be under it.
                .occlude()
                .child(Placeholder::new("preview-placeholder"))
                .into_any_element(),
        )
    }
}
