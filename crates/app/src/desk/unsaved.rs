//! Asking before edits not saved go out of sight, with auto save off:
//! closing the last tab of a file, switching servers and quitting ask
//! whether to save the edits, discard them or stay. T3 Code saves every
//! edit on its own and has no such question (`docs/ui.md`). The question is
//! `tern_conversation_view::unsaved`'s; which files it is about and what goes
//! on after it are here.

use std::time::{Duration, Instant};

use tern_conversation::file_save::SaveTarget;
use tern_conversation_view::unsaved::{self, Answer};

use super::*;
use crate::state::SaveChange;

/// What goes on once the user answered to save or discard.
type Then = Box<dyn FnOnce(&mut Workspace, &mut Context<Workspace>)>;

impl Workspace {
    /// Runs `then` now when `targets` is empty. Otherwise asks whether to
    /// save or discard their edits, and runs it after either. Cancel, or
    /// closing the question, does nothing.
    pub(super) fn ask_unsaved(
        &mut self,
        targets: Vec<SaveTarget>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            then(self, cx);
            return;
        }
        // The window can be borrowed while it handles the click or key that
        // asked.
        let asks = self.sending(
            |asked| asked,
            |this, (targets, then): (Vec<SaveTarget>, Then), window, cx| {
                let answers = this.door.telling(
                    |answered| answered,
                    |this, (targets, answer, then), cx| this.answered(targets, answer, then, cx),
                    cx,
                );
                unsaved::ask(targets, window, cx, move |targets, answer, cx| {
                    answers.send((targets, answer, then), cx);
                });
            },
            cx,
        );
        asks.send((targets, Box::new(then)), cx);
    }

    /// The user answered about `targets`: their edits are saved or
    /// discarded, then what waited goes on.
    fn answered(
        &mut self,
        targets: Vec<SaveTarget>,
        answer: Answer,
        then: Then,
        cx: &mut Context<Self>,
    ) {
        for target in &targets {
            let change = match answer {
                Answer::Save => SaveChange::Save(target.clone()),
                Answer::Discard => SaveChange::Discard(target.clone()),
            };
            self.change_saves(change, cx);
        }
        match answer {
            Answer::Save => self.when_saved(targets, then, cx),
            Answer::Discard => then(self, cx),
        }
    }

    /// Goes on with `then` once the saves of `targets` the user asked for
    /// are written, since what follows can close the connection they go
    /// through. One that fails, finds its file changed on disk, or gets no
    /// answer in time is asked about again instead, where Don't Save still
    /// lets it go.
    fn when_saved(&mut self, targets: Vec<SaveTarget>, then: Then, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let deadline = Instant::now() + crate::state::QUIT_WAIT;
            loop {
                let settled = this.read_with(cx, |this, _| {
                    let saves = this.state.file_saves();
                    targets.iter().all(|target| saves.settled(target))
                });
                if settled.unwrap_or(true) || Instant::now() >= deadline {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
            let _ = this.update(cx, |this, cx| {
                let left: Vec<SaveTarget> = targets
                    .into_iter()
                    .filter(|target| this.state.file_saves().pending(target))
                    .collect();
                this.ask_unsaved(left, then, cx);
            });
        })
        .detach();
    }

    /// Makes `key` the active server, then runs `then`, asking first about
    /// the edits not saved of the files the panels show, which close.
    pub(super) fn switch_server(
        &mut self,
        key: ServerKey,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.servers().is_active(&key) {
            then(self, cx);
            return;
        }
        let unsaved = self.state.unsaved_shown();
        self.ask_unsaved(
            unsaved,
            move |this, cx| {
                // The server may have gone while the question was open.
                if !this.servers().contains(&key) {
                    return this.say_server_gone(cx);
                }
                if !this.servers().is_active(&key) {
                    this.switch_to(&key, cx);
                }
                then(this, cx);
            },
            cx,
        );
    }
}

#[cfg(test)]
mod tests;
