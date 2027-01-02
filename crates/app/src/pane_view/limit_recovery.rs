//! The notice over the composer while a usage limit holds the open
//! thread's run, and sending what its buttons make. The notice itself
//! is `tern_conversation_view::limit_banner`, and the state wakes the window
//! as its reset or resume time comes.

use jiff::Timestamp;
use tern_conversation::limit_recovery;
use tern_conversation_view::limit_banner;

use super::*;

impl PaneView {
    /// The notice, as a banner attached above the composer, while a usage
    /// limit holds the open thread's run, drawn by
    /// `tern_conversation_view::limit_banner`.
    pub(super) fn render_limit_banner(&self, cx: &App) -> Option<AnyElement> {
        let recovery = limit_recovery::recovery(self.talk.row()?)?;
        let stream = self.talk.stream()?;
        let sends = (self.asks)
            .with(move |command| PaneAsk::Talk(stream, TalkAsk::Send(Box::new(command))));
        Some(limit_banner::banner(
            &recovery,
            Timestamp::now(),
            self.conversation.read(cx).reading.locale,
            &sends,
            cx,
        ))
    }
}
