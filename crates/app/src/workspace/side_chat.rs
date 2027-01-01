//! Side chats: `/side` and `/btw` fork the thread on screen into a side
//! chat that opens as a tab of the panel beside it, as upstream's
//! `SideThreadPane`. The thread's own conversation stays as it was. The tab
//! is `tern_conversation_view::side_chat`'s.

use tern_conversation::side_chat::Fork;
use tern_conversation_view::side_chat::{
    self as side_chat_view, Asks, Body, CloseSideChat, DeleteSideChat, SideChatTab,
};
use tern_conversation_view::text::t as conversation_t;
use tokio::sync::oneshot;

use super::*;
use crate::state::{NoSideChat, Reply, SideChatChange, SideChatEnd};

impl Workspace {
    /// Forks `parent` into a side chat for an agent, with no question to send
    /// it. Answers once it opened, or why it did not.
    pub(super) fn start_agents_side_chat(
        &mut self,
        parent: ThreadId,
        cx: &mut Context<Self>,
    ) -> Result<oneshot::Receiver<Result<(), String>>, NoSideChat> {
        let (opened, opening) = oneshot::channel();
        let asked = self.ask_for_side_chat(Fork::of(parent), opened, cx);
        asked.map(|()| opening)
    }

    /// Has `opened` wait for the side chat that `fork` starts, or says why none does.
    pub(super) fn ask_for_side_chat(
        &mut self,
        fork: Fork,
        opened: oneshot::Sender<Result<(), String>>,
        cx: &mut Context<Self>,
    ) -> Result<(), NoSideChat> {
        let side = fork.side.clone();
        // It waits by the time the state can say how that ended.
        self.stage.conversations.askers.insert(side.clone(), opened);
        let start = Input::SideChats(SideChatChange::Start(fork));
        if let Some(Reply::SideChat(Err(why))) = self.take_for_reply(start, cx) {
            self.stage.conversations.askers.remove(&side);
            return Err(why);
        }
        Ok(())
    }

    /// Tells whoever asked for the side chat of `fork` how that ended.
    pub(super) fn side_chat_ended(
        &mut self,
        fork: Fork,
        end: SideChatEnd,
        by_user: bool,
        cx: &mut Context<Self>,
    ) {
        let Fork { parent, side } = fork;
        let agent = self.stage.conversations.askers.remove(&side);
        let opened = match end {
            SideChatEnd::Listed => Ok(()),
            // An agent hears that as nobody can answer it any more. No conversation is on
            // screen to say it to the user, who finds the question where they typed it.
            SideChatEnd::Left => return,
            // Said to the user with all else that the server refuses.
            SideChatEnd::Refused(reason) => Err(reason),
            SideChatEnd::TooLate | SideChatEnd::ParentGone => {
                let reason = conversation_t(cx).side_chat_not_started;
                if by_user && let Some(server) = self.servers().active_key().cloned() {
                    let attempt = Attempt::Message;
                    self.say_failure(&server, Some(&parent), attempt, reason.into(), cx);
                }
                Err(reason.to_owned())
            }
        };
        if let Some(agent) = agent {
            // One that gave up waiting needs no answer.
            let _ = agent.send(opened);
        }
    }

    /// Whether no agent waits for a side chat that is not on its way.
    pub(super) fn askers_match(&self) -> bool {
        let mut askers = self.stage.conversations.askers.keys();
        askers.all(|side| Some(side) == self.state.starting_side_chat())
    }

    /// The conversation that shows `thread`: the side chat pane's when it
    /// shows it, else the thread's, which drops what is not its own.
    pub(super) fn view_of(&self, thread: &ThreadId, cx: &App) -> Entity<ThreadView> {
        self.stage
            .conversations
            .of(self.pane_of(thread, cx))
            .clone()
    }

    pub(super) fn pane_of(&self, thread: &ThreadId, cx: &App) -> Pane {
        if self.stage.conversations.beside.read(cx).open_thread() == Some(thread) {
            Pane::Beside
        } else {
            Pane::Main
        }
    }

    /// Whether the side chat `side` was deleted while its tab is open, which
    /// then says so in place of its conversation.
    pub(super) fn side_chat_gone(&self, side: &ThreadId) -> bool {
        let shell = self.shell();
        shell.synchronized && !shell.threads.iter().any(|row| &row.id == side)
    }

    /// The side chat's tab.
    pub(super) fn render_side_chat(&self, side: &ThreadId, cx: &Context<Self>) -> AnyElement {
        let listed = self.shell().threads.iter().any(|row| &row.id == side);
        let body = if self.side_chat_gone(side) {
            Body::Deleted
        } else {
            Body::Conversation {
                view: self.stage.conversations.beside.clone().into_any_element(),
                listed,
            }
        };
        let tab = SideChatTab {
            side: side.clone(),
            title: self.side_chat_title(side, cx),
            body,
            asks: Asks::new(
                self.on_click(
                    |this, CloseSideChat(side), _, cx| this.close_side_chat(&side, cx),
                    cx,
                ),
                // What the user confirmed is done wherever the window is by then.
                self.sending(
                    |DeleteSideChat(side)| side,
                    |this, side, _, cx| this.delete_side_chat(&side, cx),
                    cx,
                ),
            ),
        };
        side_chat_view::render(tab, cx)
    }

    /// The side chat's title, for its tab and its header.
    pub(super) fn side_chat_title(&self, side: &ThreadId, cx: &App) -> SharedString {
        self.shell()
            .threads
            .iter()
            .find(|row| &row.id == side)
            .map_or_else(
                || conversation_t(cx).side_chat.into(),
                |row| row.title.clone().into(),
            )
    }

    /// Closes the side chat `side`'s tab, and throws it away if it never
    /// ran, as upstream's.
    pub(super) fn close_side_chat(&mut self, side: &ThreadId, cx: &mut Context<Self>) {
        let close = SideChatChange::Close(side.clone());
        self.take(Input::SideChats(close), cx);
    }

    /// Deletes the side chat `side`. Its tab closes once the server deleted it, and
    /// stays when it did not.
    pub(super) fn delete_side_chat(&mut self, side: &ThreadId, cx: &mut Context<Self>) {
        self.send(
            command::delete_thread(side.clone()),
            Origin::Conversation,
            cx,
        );
    }
}

#[cfg(test)]
mod tests;
