//! Side chats: `/side` and `/btw` fork the thread on screen into a side
//! chat that opens as a tab of the panel beside it, as upstream's
//! `SideThreadPane`. The thread's own conversation stays as it was. The tab
//! is `tern_conversation_view::side_chat`'s.

use tern_conversation::side_chat::{self, Closed};
use tern_conversation_view::side_chat::{
    self as side_chat_view, Asks, Body, CloseSideChat, DeleteSideChat, SideChatTab,
};
use tern_conversation_view::text::t as conversation_t;
use tern_core::panel::PanelTab;
use tokio::sync::oneshot;

use super::*;
use crate::state::TabChange;

/// How long a side chat may take to reach the shell after its fork before
/// tern gives up on it.
const START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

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
        let t = conversation_t(cx);
        let refused = match self.backend() {
            None => Some(t.side_chat_not_started),
            Some(_) if self.side_chats.is_starting() => Some(t.side_chat_already_starting),
            Some(_) => None,
        };
        if let Some(reason) = refused {
            self.stage.conversations.main.update(cx, |view, cx| {
                view.side_chat_failed(draft, reason.to_owned(), cx)
            });
            return;
        }
        self.fork_side_chat(parent, Some(draft), cx);
    }

    /// Forks `parent` into a side chat for an agent, with no question to send
    /// it. Answers once it opened, or why it did not. The caller checked that
    /// none is on its way.
    pub(super) fn start_agents_side_chat(
        &mut self,
        parent: ThreadId,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<Result<(), String>> {
        let (opened, opening) = oneshot::channel();
        self.side_chat_asked = Some(opened);
        self.fork_side_chat(parent, None, cx);
        opening
    }

    fn fork_side_chat(
        &mut self,
        parent: ThreadId,
        draft: Option<SideChatDraft>,
        cx: &mut Context<Self>,
    ) {
        let (side, fork) = side_chat::fork(parent.clone());
        self.side_chats.begin(parent.clone(), side.clone(), draft);
        let server = self.servers().active_key().cloned();
        if let Some(backend) = self.backend() {
            backend.dispatch(fork);
        }
        self._side_chat_wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(START_TIMEOUT).await;
            let _ = this.update(cx, |this, cx| {
                if !this.side_chats.is_starting() {
                    return;
                }
                // An empty one the server made late is of no use.
                if let Some(backend) = this.backend() {
                    backend.dispatch(command::delete_thread_if_unused(side));
                }
                let reason = conversation_t(cx).side_chat_not_started;
                if this.side_chat_refused(reason, cx)
                    && let Some(server) = server
                {
                    let attempt = Attempt::Message;
                    this.say_failure(&server, Some(&parent), attempt, reason.into(), cx);
                }
            });
        }));
    }

    /// The conversation that shows `thread`: the side chat pane's when it
    /// shows it, else the thread's, which drops what is not its own.
    pub(super) fn view_of(&self, thread: &ThreadId, cx: &App) -> Entity<ThreadView> {
        if self.stage.conversations.beside.read(cx).open_thread() == Some(thread) {
            self.stage.conversations.beside.clone()
        } else {
            self.stage.conversations.main.clone()
        }
    }

    /// Gives up on the side chat on its way, whose fork the server refused
    /// for `reason`, and gives its question back to the composer it came
    /// from. Returns whether it had one.
    pub(super) fn side_chat_refused(&mut self, reason: &str, cx: &mut Context<Self>) -> bool {
        if !self.side_chats.is_starting() {
            return false;
        }
        self._side_chat_wait = None;
        if let Some(asked) = self.side_chat_asked.take() {
            // An agent that gave up waiting needs no answer.
            let _ = asked.send(Err(reason.to_owned()));
        }
        let Some(draft) = self.side_chats.cancel_start() else {
            return false;
        };
        self.stage
            .conversations
            .main
            .update(cx, |view, cx| view.take_side_chat_back(draft, cx));
        true
    }

    /// Whether the side chat `side` was deleted while its tab is open, which
    /// then says so in place of its conversation.
    pub(super) fn side_chat_gone(&self, side: &ThreadId) -> bool {
        let shell = self.shell();
        shell.synchronized && !shell.threads.iter().any(|row| &row.id == side)
    }

    /// Follows the shell and the thread on screen: a side chat on its way
    /// opens once listed, the tab shows the side chat of the thread on
    /// screen and no other, and the conversation beside the thread follows
    /// the tabs.
    pub(super) fn sync_side_chats(&mut self, cx: &mut Context<Self>) {
        let shell = active_shell(&self.state);
        if let Some((started, replaced)) = self.side_chats.take_started(&shell.threads) {
            self._side_chat_wait = None;
            if let (Closed::DeleteIfUnused(old), Some(backend)) =
                (replaced, active_backend(&self.runs, &self.state))
            {
                backend.dispatch(command::delete_thread_if_unused(old));
            }
            // The question goes as the side chat's own message, so one the
            // server refuses comes back to the side chat's composer.
            if let Some(draft) = started.message {
                let side = started.side.clone();
                self.stage
                    .conversations
                    .beside
                    .update(cx, |view, cx| view.send_side_chat_question(side, draft, cx));
            }
            if let Some(asked) = self.side_chat_asked.take() {
                // An agent that gave up waiting needs no answer.
                let _ = asked.send(Ok(()));
            }
            // The side chat shows at once, as upstream's tab does.
            if self.state.selected() == Some(&started.parent) {
                self.open_tab(self.panel().slot(), PanelTab::SideChat(started.side), cx);
            }
        }
        let shell = active_shell(&self.state);
        // Until the shell is whole, a thread it does not list yet may still
        // be there.
        if shell.synchronized {
            self.side_chats.prune(&shell.threads);
            // One deleted here closes, and does not say that it is gone, when
            // its row goes before the server's answer comes.
            for deleting in self.state.awaited().deleting() {
                if !shell.threads.iter().any(|row| &row.id == deleting) {
                    self.side_chats.deleted(deleting);
                }
            }
        }
        let shown = self.side_chats.shown(self.state.selected()).cloned();
        self.change_tabs(self.panel().slot(), TabChange::SideChat(shown), cx);
        self.sync_beside_view(cx);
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
        let Some(parent) = self.side_chats.parent_of(side).cloned() else {
            return;
        };
        let closed = self
            .side_chats
            .close(&parent, &active_shell(&self.state).threads);
        if let (Closed::DeleteIfUnused(side), Some(backend)) = (closed, self.backend()) {
            backend.dispatch(command::delete_thread_if_unused(side));
        }
        let closed = TabChange::Close(PanelTab::SideChat(side.clone()));
        self.change_tabs(self.panel().slot(), closed, cx);
        self.sync_side_chats(cx);
        cx.notify();
    }

    /// Deletes the side chat `side`. Its tab closes once the server deleted it
    /// ([`Effect::ThreadDeleted`](crate::state::Effect)), and stays when it did not.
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
