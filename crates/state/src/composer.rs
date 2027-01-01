//! What a composer is given to go by besides what it holds.

use tern_composer::shown::Shown;
use tern_conversation::side_chat::{Blocked, blocked_on_screen};
use tern_protocol::ids::ThreadId;

use super::{Pane, Server, State};

impl State {
    /// That of the composer in `pane`, whose conversation works in `folder`.
    pub(super) fn shown_composer(&self, pane: Pane, folder: Option<&str>) -> Shown {
        let talk = self.on_screen.talks().of(pane);
        let facts = talk.facts();
        let editing = self.editing(pane).cloned();
        Shown {
            question: talk.answers().asked(facts),
            working: facts.working,
            stopping: talk.is_stopping(),
            under_way: facts.under_way,
            resumes: facts.queue_held && editing.is_none() && !self.is_working(pane),
            editing,
            suggestion: talk.offered().cloned(),
            declines: facts.approvals.iter().any(|approval| approval.can_respond),
            side_chats: self.side_chat_blocked(pane, talk.thread()).is_none(),
            folder: folder.map(str::to_owned),
        }
    }

    /// Whether the conversation in `pane` says that its thread is at work, which it does from
    /// the moment that it is given a message.
    pub(super) fn is_working(&self, pane: Pane) -> bool {
        let talk = self.on_screen.talks().of(pane);
        let sending = self.window.sending();
        talk.facts().working || sending.is_about_to_run(pane, talk.shows())
    }

    /// Why `thread`, which the conversation in `pane` is of, cannot start a side chat.
    pub(super) fn side_chat_blocked(
        &self,
        pane: Pane,
        thread: Option<&ThreadId>,
    ) -> Option<Blocked> {
        let row = thread.and_then(|thread| self.row(thread));
        let supported = self.servers.active().and_then(Server::forks_side_chats);
        blocked_on_screen(thread, row, pane == Pane::Beside, supported)
    }
}
