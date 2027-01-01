//! The notice over the composer while a usage limit holds the open
//! thread's run, and sending what its buttons make. The notice itself
//! is `tern_conversation_view::limit_banner`, and the state wakes the window
//! as its reset or resume time comes.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use jiff::Timestamp;
use tern_conversation::limit_recovery;
use tern_conversation_view::limit_banner;

use super::*;

impl ThreadView {
    /// The notice, as a banner attached above the composer, while a usage
    /// limit holds the open thread's run, drawn by
    /// `tern_conversation_view::limit_banner`.
    pub(super) fn render_limit_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let recovery = limit_recovery::recovery(self.talk.row()?)?;
        Some(limit_banner::banner(
            &recovery,
            Timestamp::now(),
            self.conversation.locale,
            &cx.weak_entity(),
            cx,
        ))
    }
}

/// What the notice asks of the thread view.
impl limit_banner::Host for ThreadView {
    fn send_limit_recovery(&mut self, command: Option<Command>, cx: &mut Context<Self>) {
        if let Some(command) = command {
            self.dispatch(command, cx);
        }
    }
}
