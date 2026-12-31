//! How the state is changed and what follows from it: an input goes in, what it
//! leads to is carried out, and as the update ends, the views and the clock hear
//! of what is new (docs/state.md).

use std::time::{Duration, Instant};

use super::*;
use crate::state::{Counts, Effect, Out, Shown};

#[cfg(test)]
mod tests;

impl Workspace {
    /// Takes `input` in and carries out what it leads to. The window draws again
    /// after each, as it reads what it draws itself from the state.
    pub(super) fn take(&mut self, input: Input, cx: &mut Context<Self>) {
        let Out {
            effects,
            refused,
            // For what is left of the old code of an event.
            changed: _,
            moved: _,
        } = self.apply(input, cx);
        // Only a server refuses, and what it says comes in by `take_in`.
        debug_assert!(refused.is_none());
        for effect in effects {
            self.carry_out(effect, cx);
        }
    }

    /// Changes the state by `input` and ends the connections it no longer needs.
    pub(super) fn apply(&mut self, input: Input, cx: &mut Context<Self>) -> Out {
        let out = self.state.apply(input, cx.background_executor().now());
        self.runs.keep(self.state.open());
        cx.notify();
        out
    }

    pub(super) fn carry_out(&mut self, effect: Effect, cx: &mut Context<Self>) {
        match effect {
            Effect::ThreadDeleted(thread) => {
                if self.side_chats.parent_of(&thread).is_some() {
                    self.side_chats.deleted(&thread);
                    self.sync_side_chats(cx);
                    cx.notify();
                }
            }
            Effect::OpenAfter(settled) => self.open_after(&settled, cx),
        }
    }

    /// Hands on what is new once the inputs are in, and waits for the next time
    /// the state names. It draws nothing when nothing is.
    ///
    /// It runs where an update of the window ends: whenever the window is to be
    /// drawn again, which each input leads to, and after a batch of events, which
    /// may have changed a conversation alone. So no change has to remember it.
    pub(super) fn show(&mut self, cx: &mut Context<Self>) {
        let counts = self.counts(cx);
        if counts != self.state.counts() {
            self.take(Input::Counts(counts), cx);
        }
        let shown = self.state.shown();
        if shown != self.shown {
            let Shown { half_minutes } = &shown;
            if *half_minutes != self.shown.half_minutes {
                self.draw_workflows(cx);
            }
            self.shown = shown;
        }
        self.wake_at(self.state.wakes().earliest(), cx);
    }

    /// What on screen counts the seconds, from the parts that have not moved to
    /// the state.
    fn counts(&self, cx: &App) -> Counts {
        Counts {
            threads: self.servers().iter().any(|(_, server)| {
                let mut threads = server.shell().threads.iter();
                threads.any(|thread| thread.status.is_live())
            }),
            limits: self.thread_panel_shows() && self.limits_checked_lately(),
            agents: self.thread_panel_agent_clock(cx),
        }
    }

    /// Wakes the state at `due`, and no longer at the time before.
    fn wake_at(&mut self, due: Instant, cx: &mut Context<Self>) {
        if self.wake.as_ref().is_some_and(|(at, _)| *at == due) {
            return;
        }
        // Never at once, so that a time that does not pass makes no loop.
        let wait = due
            .saturating_duration_since(cx.background_executor().now())
            .max(Duration::from_millis(1));
        let door = self.door.clone();
        let wake = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            door.enter(&this, cx, |this, cx| {
                this.wake = None;
                this.take(Input::Woke, cx);
            })
            .await;
        });
        self.wake = Some((due, wake));
    }
}
