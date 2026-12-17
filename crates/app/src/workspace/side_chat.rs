//! Side chats: `/side` and `/btw` fork the thread on screen into a side
//! chat that opens as a tab of the panel beside it, as upstream's
//! `SideThreadPane`. The thread's own conversation stays as it was.

use gpui_kit::component::button::{Button, ButtonVariant};
use tern_conversation::side_chat::{self, Closed};
use tern_conversation_view::text::t as conversation_t;
use tern_core::panel::PanelTab;
use tern_ui::look::Lucide;
use tokio::sync::oneshot;

use super::*;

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
            self.thread_view.update(cx, |view, cx| {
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
        self.side_chats.begin(parent, side.clone(), draft);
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
                let reason = conversation_t(cx).side_chat_not_started.to_owned();
                this.side_chat_refused(reason, cx);
            });
        }));
    }

    /// The conversation that shows `thread`: the side chat pane's when it
    /// shows it, else the thread's, which drops what is not its own.
    pub(super) fn view_of(&self, thread: &ThreadId, cx: &App) -> Entity<ThreadView> {
        if self.side_view.read(cx).open_thread() == Some(thread) {
            self.side_view.clone()
        } else {
            self.thread_view.clone()
        }
    }

    /// Gives up on the side chat on its way, whose fork the server refused
    /// for `reason`, and gives its question back to the composer it came
    /// from.
    pub(super) fn side_chat_refused(&mut self, reason: String, cx: &mut Context<Self>) {
        if !self.side_chats.is_starting() {
            return;
        }
        self._side_chat_wait = None;
        if let Some(asked) = self.side_chat_asked.take() {
            // An agent that gave up waiting needs no answer.
            let _ = asked.send(Err(reason.clone()));
        }
        if let Some(draft) = self.side_chats.cancel_start() {
            self.thread_view
                .update(cx, |view, cx| view.side_chat_failed(draft, reason, cx));
        }
    }

    /// Follows the shell and the thread on screen: a side chat on its way
    /// opens once listed, the tab shows the side chat of the thread on
    /// screen and no other, and the side chat's conversation follows it.
    pub(super) fn sync_side_chats(&mut self, cx: &mut Context<Self>) {
        let shell = active_shell(&self.servers);
        if let Some((started, replaced)) = self.side_chats.take_started(&shell.threads) {
            self._side_chat_wait = None;
            if let (Closed::DeleteIfUnused(old), Some(backend)) =
                (replaced, active_backend(&self.servers))
            {
                backend.dispatch(command::delete_thread_if_unused(old));
            }
            // The question goes as the side chat's own message, so one the
            // server refuses comes back to the side chat's composer.
            if let Some(draft) = started.message {
                let side = started.side.clone();
                self.side_view
                    .update(cx, |view, cx| view.send_side_chat_question(side, draft, cx));
            }
            if let Some(asked) = self.side_chat_asked.take() {
                // An agent that gave up waiting needs no answer.
                let _ = asked.send(Ok(()));
            }
            // The side chat shows at once, as upstream's tab does.
            if self.selected.as_ref() == Some(&started.parent) {
                self.panel.tabs.open(
                    PanelTab::SideChat(started.side),
                    &prefs::get(cx).panel_tools,
                );
            }
        }
        let shell = active_shell(&self.servers);
        // Until the shell is whole, a thread it does not list yet may still
        // be there.
        if shell.synchronized {
            self.side_chats.prune(&shell.threads);
        }
        let shown = self.side_chats.shown(self.selected.as_ref()).cloned();
        self.panel.tabs.close_where(
            |tab| matches!(tab, PanelTab::SideChat(side) if Some(side) != shown.as_ref()),
        );
        if let Some(side) = &shown {
            let tab = PanelTab::SideChat(side.clone());
            if !self.panel.tabs.contains(&tab) {
                self.panel.tabs.open(tab, &prefs::get(cx).panel_tools);
            }
        }
        let row = shown
            .as_ref()
            .and_then(|side| shell.threads.iter().find(|row| &row.id == side))
            .cloned();
        let folder = self.thread_folder();
        let opened = self.side_view.update(cx, |view, cx| {
            let opened = view.open_thread() != shown.as_ref();
            if opened {
                view.open(shown.clone(), cx);
            }
            view.set_folder(folder, cx);
            view.set_shell_thread(row, cx);
            opened
        });
        if opened && let Some(backend) = self.backend() {
            backend.open_side_thread(shown);
        }
    }

    /// Closes the side chat `side`'s tab, and throws it away if it never
    /// ran, as upstream's.
    pub(super) fn close_side_chat(&mut self, side: &ThreadId, cx: &mut Context<Self>) {
        let Some(parent) = self.side_chats.parent_of(side).cloned() else {
            return;
        };
        let closed = self
            .side_chats
            .close(&parent, &active_shell(&self.servers).threads);
        if let (Closed::DeleteIfUnused(side), Some(backend)) = (closed, self.backend()) {
            backend.dispatch(command::delete_thread_if_unused(side));
        }
        self.panel.tabs.close(&PanelTab::SideChat(side.clone()));
        self.sync_side_chats(cx);
        cx.notify();
    }

    /// Asks before deleting the side chat `side` for good.
    fn confirm_delete_side_chat(
        &self,
        side: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = self.side_chat_title(&side, cx);
        let workspace = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (side, workspace) = (side.clone(), workspace.clone());
            let (t, strings) = (conversation_t(cx), l10n::t(cx));
            tern_ui::surfaces::alert(alert, cx)
                .title(t.delete_side_chat_title)
                .description((t.delete_side_chat_body)(&title))
                .ok_text(strings.delete)
                .cancel_text(strings.cancel)
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    // The workspace outlives its dialogs.
                    let _ = workspace.update(cx, |this, cx| this.delete_side_chat(&side, cx));
                    true
                })
        });
    }

    /// Deletes the side chat `side` and closes its tab.
    fn delete_side_chat(&mut self, side: &ThreadId, cx: &mut Context<Self>) {
        if let Some(backend) = self.backend() {
            backend.dispatch(command::delete_thread(side.clone()));
        }
        self.side_chats.deleted(side);
        self.panel.tabs.close(&PanelTab::SideChat(side.clone()));
        self.sync_side_chats(cx);
        cx.notify();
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

    /// The side chat's tab: a header with its title and actions, over its
    /// conversation, or a note that it is gone.
    pub(super) fn render_side_chat(&self, side: &ThreadId, cx: &mut Context<Self>) -> AnyElement {
        let t = conversation_t(cx);
        let theme = cx.theme();
        let listed = self.shell().threads.iter().any(|row| &row.id == side);
        let deleted = !listed && self.shell().synchronized;
        let delete = {
            let side = side.clone();
            Button::new("delete-side-chat")
                .ghost()
                .xsmall()
                .icon(Icon::new(Lucide::Trash).size_3p5())
                .tooltip(t.delete_side_chat)
                .disabled(!listed)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.confirm_delete_side_chat(side.clone(), window, cx)
                }))
        };
        let close = {
            let side = side.clone();
            Button::new("close-side-chat")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Close).size_3p5())
                .tooltip(t.close_side_chat)
                .on_click(cx.listener(move |this, _, _, cx| this.close_side_chat(&side, cx)))
        };
        let header = h_flex()
            .h(px(36.))
            .flex_none()
            .items_center()
            .gap_1()
            .pl_3()
            .pr_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .font_medium()
                    .child(self.side_chat_title(side, cx)),
            )
            .child(delete)
            .child(close);
        let body = if deleted {
            div()
                .p_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t.side_chat_deleted)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .child(self.side_view.clone())
                .into_any_element()
        };
        v_flex()
            .size_full()
            .child(header)
            .child(body)
            .into_any_element()
    }
}
