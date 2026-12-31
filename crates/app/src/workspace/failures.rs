//! What a server refused, said in one place: the conversation of the thread
//! it was for while that is on screen, in the main view or in a tab beside
//! it, and the sidebar's footer while it is not. What belongs to no
//! conversation, such as a Git step, is the footer's from the start.
//!
//! An action on a thread, such as settling it, goes by where the user acted.
//! One done from the sidebar is the footer's, on screen or not, since that also
//! says what was done. One done at the conversation goes by the rule above.

use tern_core::command::NotSent;
use tern_core::panel::PanelTab;

use super::*;
use crate::state::{Notice, SideChatChange};
use crate::thread_view::{Restore, TakenBack};

#[cfg(test)]
mod tests;

impl Workspace {
    /// Takes in that the server at `from` refused a request. `origin` is where
    /// the user made it, when that is an action on a thread that waited for the
    /// answer.
    pub(super) fn command_refused(
        &mut self,
        from: &ServerKey,
        refused: Refused,
        reason: String,
        origin: Option<Origin>,
        cx: &mut Context<Self>,
    ) {
        let Refused {
            attempt,
            thread,
            fork,
            // What waited for its answer ended in the state.
            command: _,
        } = refused;
        // Leaving a server ended what its refusals would end, and what is
        // under way here is another server's.
        if self.servers().is_active(from) {
            // The question of a side chat whose fork failed goes back to its
            // composer.
            if let Some(side) = fork {
                let reason = reason.clone();
                let refused = SideChatChange::Refused { side, reason };
                self.take(Input::SideChats(refused), cx);
            }
        }
        let reason = reason.into();
        if origin.is_some() && self.sidebar_hidden {
            // Nobody can read the footer then, so the conversation on screen
            // says it of a thread that is not.
            let own = thread.and_then(|thread| self.showing(&thread, cx));
            let pane = own.unwrap_or(Pane::Main);
            self.say_in(Some(pane), from, attempt, reason, cx);
        } else if origin == Some(Origin::Sidebar) {
            self.say_in(None, from, attempt, reason, cx);
        } else {
            self.say_failure(from, thread.as_ref(), attempt, reason, cx);
        }
    }

    /// Takes in that `message` did not go to `thread` on the server at
    /// `from`. The conversation that sent it takes it back, whichever thread
    /// or server is on screen by now.
    pub(super) fn send_refused(
        &mut self,
        from: &ServerKey,
        message: &MessageId,
        thread: &ThreadId,
        NotSent {
            reason,
            folder_missing,
        }: NotSent,
        cx: &mut Context<Self>,
    ) {
        self.take(Input::MessageRefused(message.clone()), cx);
        let reason = SharedString::from(reason);
        let sender = [Pane::Main, Pane::Beside].into_iter().find_map(|pane| {
            let view = self.stage.conversations.of(pane);
            let taken = view.update(cx, |view, cx| view.take_back(message, cx))?;
            Some((pane, taken))
        });
        let sender = sender.map(|(pane, taken)| {
            let TakenBack {
                attempt,
                shows,
                restore,
            } = taken;
            if let Some(restore) = restore {
                self.take_draft_back(pane, restore, cx);
            }
            (shows.then_some(pane), attempt)
        });
        if let Some(project) = folder_missing {
            let pane = sender.and_then(|(pane, _)| pane);
            if self.say_missing_folder(pane, ServerProject::new(from.clone(), project), cx) {
                return;
            }
        }
        match sender {
            Some((pane, attempt)) => self.say_in(pane, from, attempt, reason, cx),
            // One that no composer sent, such as a Resume or a move's.
            None => self.say_failure(from, Some(thread), Attempt::Action, reason, cx),
        }
    }

    /// Has the conversation that sent `message`, in `pane`, take it back and say why it did
    /// not go.
    pub(super) fn send_failed(
        &mut self,
        pane: Pane,
        message: &MessageId,
        reason: String,
        cx: &mut Context<Self>,
    ) {
        let view = self.stage.conversations.of(pane);
        let taken = view.update(cx, |view, cx| view.take_back(message, cx));
        if let Some(TakenBack {
            attempt, restore, ..
        }) = taken
        {
            if let Some(restore) = restore {
                self.take_draft_back(pane, restore, cx);
            }
            self.fail_in(pane, TalkFailure::Of(attempt, reason), cx);
        }
    }

    /// Has what a composer of `pane` held go back to where it was typed, unless something was
    /// typed there since.
    pub(super) fn take_draft_back(&mut self, pane: Pane, restore: Restore, cx: &mut Context<Self>) {
        let Restore { place, draft } = restore;
        let draft = self.stage.conversations.pictures.give_draft(draft);
        let back = TalkChange::GiveBack { pane, place, draft };
        self.take(Input::Talk(back), cx);
    }

    /// Has the conversation in `pane` say that this failed.
    pub(super) fn fail_in(&mut self, pane: Pane, failure: TalkFailure, cx: &mut Context<Self>) {
        self.take(Input::Talk(TalkChange::Failed { pane, failure }), cx);
    }

    /// Says that `attempt` failed on the server at `from`, and why: in the
    /// conversation of `thread`, or for what is no thread's, in the main
    /// view's.
    pub(super) fn say_failure(
        &mut self,
        from: &ServerKey,
        thread: Option<&ThreadId>,
        attempt: Attempt,
        reason: SharedString,
        cx: &mut Context<Self>,
    ) {
        let pane = match thread {
            Some(thread) => self.showing(thread, cx),
            None => Some(Pane::Main),
        };
        self.say_in(pane, from, attempt, reason, cx);
    }

    /// The conversation that has `thread` open, if one does.
    fn showing(&self, thread: &ThreadId, cx: &App) -> Option<Pane> {
        let view = self.view_of(thread, cx);
        (view.read(cx).open_thread() == Some(thread)).then(|| self.pane_of(thread, cx))
    }

    /// Has the conversation in `pane` say what failed, or the footer when there is none or the
    /// user does not read it there.
    fn say_in(
        &mut self,
        pane: Option<Pane>,
        from: &ServerKey,
        attempt: Attempt,
        reason: SharedString,
        cx: &mut Context<Self>,
    ) {
        let active = self.servers().is_active(from);
        if let Some(pane) = pane.filter(|pane| active && self.says_failures(*pane, cx)) {
            self.fail_in(pane, TalkFailure::Of(attempt, reason.into()), cx);
            return;
        }
        let server = (!active).then(|| self.server_name(from)).flatten();
        let failure = Failure {
            attempt,
            reason: reason.into(),
            server,
            without_folder: None,
        };
        self.fail(failure, cx);
    }

    /// Has the footer say what failed.
    pub(super) fn fail(&mut self, failure: impl Into<Failure>, cx: &mut Context<Self>) {
        self.take(Input::Failed(failure.into()), cx);
    }

    /// Has the footer say `notice` in place of what it said.
    pub(super) fn say(&mut self, notice: impl Into<Notice>, cx: &mut Context<Self>) {
        self.take(Input::Notice(Some(notice.into())), cx);
    }

    /// Has the footer no longer say `said`, if it still does.
    pub(super) fn unsay(&mut self, said: &str, cx: &mut Context<Self>) {
        if self
            .state
            .notice()
            .is_some_and(|notice| notice.says == said)
        {
            self.take(Input::Notice(None), cx);
        }
    }

    /// Puts away what failed, as the user goes on.
    pub(super) fn forget_failure(&mut self, cx: &mut Context<Self>) {
        if self.state.failure().is_some() {
            self.take(Input::FailureGone, cx);
        }
    }

    /// Whether the conversation in `pane` is where the user reads what failed. It is while it is
    /// on screen. With the sidebar put away it also is while something hides
    /// it, since the footer would not be there to read when the user comes
    /// back.
    pub(super) fn says_failures(&self, pane: Pane, cx: &App) -> bool {
        let (open, on_screen) = if pane == Pane::Beside {
            let tab = self.state.beside_tab().filter(
                |tab| !matches!(tab, PanelTab::SideChat(side) if self.side_chat_gone(side)),
            );
            let on_screen = tab.as_ref().is_some_and(|tab| {
                self.tool_panel_has_room() && self.panel().tabs().is_active(tab)
            });
            (tab.is_some(), on_screen)
        } else {
            // What `render_main` draws the conversation for.
            let new_thread = self.state.draft().is_some_and(|draft| {
                let mut projects = self.shell().projects.iter();
                projects.any(|project| &project.id == draft)
            });
            let open = new_thread
                || self.selected_thread().is_some()
                || self.state.unlisted_title().is_some();
            let hidden =
                self.settings.is_some() || self.page_shows() || self.dock_hides_conversation(cx);
            (open, !hidden)
        };
        open && (on_screen || self.sidebar_hidden)
    }
}
