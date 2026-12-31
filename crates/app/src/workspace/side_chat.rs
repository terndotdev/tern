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

use super::stage::Asker;
use super::*;
use crate::state::{NoSideChat, Reply, SideChatChange, SideChatEnd};

impl Workspace {
    /// Forks `parent` into a new side chat, which opens beside it once the
    /// shell lists it and then takes `draft`'s question. A side chat that
    /// does not start gives `draft` back to the composer it came from.
    pub(super) fn start_side_chat(
        &mut self,
        parent: ThreadId,
        draft: SideChatDraft,
        cx: &mut Context<Self>,
    ) {
        let asker = Asker::User(Box::new(draft));
        if let Err((Asker::User(draft), why)) = self.ask_for_side_chat(Fork::of(parent), asker, cx)
        {
            let t = conversation_t(cx);
            let reason = match why {
                NoSideChat::NotConnected => t.side_chat_not_started,
                NoSideChat::AnotherStarts => t.side_chat_already_starting,
            };
            let main = &self.stage.conversations.main;
            main.update(cx, |view, cx| view.take_side_chat_back(*draft, cx));
            self.fail_in(
                Pane::Main,
                TalkFailure::Of(Attempt::Message, reason.into()),
                cx,
            );
        }
    }

    /// Forks `parent` into a side chat for an agent, with no question to send
    /// it. Answers once it opened, or why it did not.
    pub(super) fn start_agents_side_chat(
        &mut self,
        parent: ThreadId,
        cx: &mut Context<Self>,
    ) -> Result<oneshot::Receiver<Result<(), String>>, NoSideChat> {
        let (opened, opening) = oneshot::channel();
        let asked = self.ask_for_side_chat(Fork::of(parent), Asker::Agent(opened), cx);
        asked.map(|()| opening).map_err(|(_, why)| why)
    }

    /// Has `asker` wait for the side chat that `fork` starts, or gives it back with why
    /// none does.
    pub(super) fn ask_for_side_chat(
        &mut self,
        fork: Fork,
        asker: Asker,
        cx: &mut Context<Self>,
    ) -> Result<(), (Asker, NoSideChat)> {
        let side = fork.side.clone();
        // It waits by the time the state can say how that ended.
        self.stage.conversations.askers.insert(side.clone(), asker);
        let start = Input::SideChats(SideChatChange::Start(fork));
        let Some(Reply::SideChat(Err(why))) = self.take_for_reply(start, cx) else {
            return Ok(());
        };
        let asker = self.stage.conversations.askers.remove(&side);
        asker.map_or(Ok(()), |asker| Err((asker, why)))
    }

    /// Tells whoever asked for the side chat of `fork` how that ended.
    pub(super) fn side_chat_ended(&mut self, fork: Fork, end: SideChatEnd, cx: &mut Context<Self>) {
        let Fork { parent, side } = fork;
        let Some(asker) = self.stage.conversations.askers.remove(&side) else {
            return;
        };
        let reason = match end {
            SideChatEnd::Listed => return self.side_chat_listed(side, asker, cx),
            SideChatEnd::Left => {
                // An agent hears that as nobody can answer it any more. No conversation is on
                // screen to say it to the user, who finds the question where they typed it.
                if let Asker::User(draft) = asker {
                    let main = &self.stage.conversations.main;
                    main.update(cx, |view, cx| view.take_side_chat_back(*draft, cx));
                }
                return;
            }
            // Said to the user with all else that the server refuses.
            SideChatEnd::Refused(reason) => {
                self.side_chat_not_started(asker, reason, cx);
                return;
            }
            SideChatEnd::TooLate | SideChatEnd::ParentGone => {
                conversation_t(cx).side_chat_not_started
            }
        };
        let is_users = matches!(asker, Asker::User(_));
        self.side_chat_not_started(asker, reason.to_owned(), cx);
        if is_users && let Some(server) = self.servers().active_key().cloned() {
            let attempt = Attempt::Message;
            self.say_failure(&server, Some(&parent), attempt, reason.into(), cx);
        }
    }

    /// Sends the question of the side chat `side`, which is open, or tells its agent.
    fn side_chat_listed(&mut self, side: ThreadId, asker: Asker, cx: &mut Context<Self>) {
        match asker {
            // The question goes as the side chat's own message, so one the
            // server refuses comes back to the side chat's composer.
            Asker::User(draft) => {
                let beside = &self.stage.conversations.beside;
                beside.update(cx, |view, cx| {
                    view.send_side_chat_question(side, *draft, cx)
                });
            }
            Asker::Agent(opened) => {
                // An agent that gave up waiting needs no answer.
                let _ = opened.send(Ok(()));
            }
        }
    }

    /// Gives a question back to the composer it came from, or tells its agent why.
    fn side_chat_not_started(&mut self, asker: Asker, reason: String, cx: &mut Context<Self>) {
        match asker {
            Asker::User(draft) => {
                let main = &self.stage.conversations.main;
                main.update(cx, |view, cx| view.take_side_chat_back(*draft, cx));
            }
            Asker::Agent(opened) => {
                // As above.
                let _ = opened.send(Err(reason));
            }
        }
    }

    /// Whether someone waits for each side chat on its way, and for no other.
    pub(super) fn askers_match(&self) -> bool {
        let askers = self.stage.conversations.askers.keys();
        askers.eq(self.state.starting_side_chat())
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
