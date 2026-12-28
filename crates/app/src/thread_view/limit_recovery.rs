//! The notice over the composer while a usage limit holds the open
//! thread's run: when it shows, the timer that redraws it when its reset or
//! resume time comes, and sending what its buttons make. The notice itself
//! is `tern_conversation_view::limit_banner`.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use jiff::Timestamp;
use tern_conversation::limit_recovery;
use tern_conversation_view::limit_banner;
use tern_protocol::shell::ThreadShell;

use super::*;

impl ThreadView {
    /// Takes in the open thread as the shell has it, and redraws the notice
    /// when its reset or resume time comes.
    pub fn set_shell_thread(&mut self, thread: Option<ThreadShell>, cx: &mut Context<Self>) {
        if self.shell_thread == thread {
            return;
        }
        self.shell_thread = thread;
        self.schedule_limit_tick(cx);
        cx.notify();
    }

    fn schedule_limit_tick(&mut self, cx: &mut Context<Self>) {
        let next = self
            .shell_thread
            .as_ref()
            .and_then(limit_recovery::recovery)
            .and_then(|recovery| recovery.next_change(Timestamp::now()));
        self._limit_tick = next.map(|at| {
            let wait = at.duration_since(Timestamp::now()).unsigned_abs();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    this.schedule_limit_tick(cx);
                    cx.notify();
                });
            })
        });
    }

    /// The notice, as a banner attached above the composer, while a usage
    /// limit holds the open thread's run, drawn by
    /// `tern_conversation_view::limit_banner`.
    pub(super) fn render_limit_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let thread = self.shell_thread.as_ref()?;
        if self.open.as_ref() != Some(&thread.id) {
            return None;
        }
        let recovery = limit_recovery::recovery(thread)?;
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
            self.command_error = None;
            cx.emit(ThreadViewEvent::Dispatch(command));
            cx.notify();
        }
    }
}
