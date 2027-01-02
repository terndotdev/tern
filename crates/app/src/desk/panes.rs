//! What the conversations ask of the window, and what each has open over it: the image viewer,
//! and the menu of an image or of a message. That is drawn where the conversation is.

use super::*;
use crate::pane_view::PaneAsk;
use crate::state::{AnswerAsk, StreamId, TalkAsk};
use tern_composer::command;
use tern_conversation_view::conversation::{self, Fetch};
use tern_core::command::Attempt;

impl Workspace {
    /// Does what the conversation in `pane` asks.
    pub(super) fn take_ask(
        &mut self,
        (pane, ask): (Pane, PaneAsk),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let over = self.stage.modals.over(pane).clone();
        let composer = self.composer(pane, cx);
        let mut settle = |cx: &mut Context<Self>| {
            composer.update(cx, |composer, cx| composer.settle(window, cx));
        };
        match ask {
            PaneAsk::Image(ask) => {
                let within = self.stage.conversations.of(pane).read(cx).within(cx);
                over.update(cx, |over, cx| over.take(ask, within, window, cx));
            }
            PaneAsk::LoadAttachment(id) => {
                if let Some(backend) = self.backend() {
                    backend.load_attachment(id);
                }
            }
            PaneAsk::Talk(stream, ask) => {
                self.take(Input::Talk(TalkChange::Asked { stream, ask }), cx);
                settle(cx);
            }
            PaneAsk::BeginEdit { stream, run, held } => {
                let held = self.stage.conversations.pictures.give_draft(held);
                let ask = EditAsk::Begin { run, held };
                self.take(Input::Talk(TalkChange::Edit { stream, ask }), cx);
                settle(cx);
                composer.update(cx, |composer, cx| composer.go_to_end(cx));
            }
            PaneAsk::CancelEdit(stream) => {
                let ask = EditAsk::Cancel;
                self.take(Input::Talk(TalkChange::Edit { stream, ask }), cx);
                settle(cx);
            }
            PaneAsk::StartWithoutProject => self.new_thread_without_project(true, cx),
            PaneAsk::ChangeProjectFolder => self.change_shown_project_folder(window, cx),
            PaneAsk::Conversation(stream, ask) => {
                self.take_conversation_ask(pane, stream, ask, window, cx);
            }
        }
    }

    /// Does what the rows of the conversation in `pane` ask, which were drawn for `stream`.
    fn take_conversation_ask(
        &mut self,
        pane: Pane,
        stream: Option<StreamId>,
        ask: conversation::Ask,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use conversation::Ask;
        let view = self.stage.conversations.of(pane).clone();
        let mut talk = |this: &mut Self, ask: TalkAsk, cx: &mut Context<Self>| {
            if let Some(stream) = stream {
                this.take_ask((pane, PaneAsk::Talk(stream, ask)), window, cx);
            }
        };
        match ask {
            Ask::Send(command) => talk(self, TalkAsk::Send(command), cx),
            Ask::Rewind { command, text } => {
                // Once it follows another stream, its composer can be that of another thread.
                if view.read(cx).stream() == stream {
                    let composer = self.composer(pane, cx);
                    composer.update(cx, |composer, cx| composer.put_back(&text, cx));
                    talk(self, TalkAsk::Send(command), cx);
                }
            }
            Ask::Fail(why) => talk(self, TalkAsk::Fail(Attempt::Action, why), cx),
            Ask::Respond { request, decision } => {
                let answer = AnswerAsk::Respond { request, decision };
                talk(self, TalkAsk::Answer(answer), cx);
            }
            Ask::SendQueued(run) => talk(self, TalkAsk::SendQueued(run), cx),
            Ask::CancelQueued(run) => {
                if let Some(thread) = view.read(cx).open_thread().cloned() {
                    let command = command::cancel_queued(thread, run);
                    talk(self, TalkAsk::Send(Box::new(command)), cx);
                }
            }
            Ask::EditQueued(run) => {
                view.update(cx, |view, cx| view.begin_queued_edit(run, window, cx));
            }
            Ask::CancelEdit => view.update(cx, |view, cx| view.cancel_queued_edit(cx)),
            Ask::Menu(menu, position) => {
                let over = self.stage.modals.over(pane).clone();
                over.update(cx, |over, cx| over.open_menu(menu, position, window, cx));
            }
            Ask::Echoed(messages) => {
                self.take(Input::Talk(TalkChange::Echoed(messages)), cx);
            }
            Ask::ChangeProjectFolder => self.change_shown_project_folder(window, cx),
            Ask::OpenAttachment(attachment, name) => {
                let panel = self.state.panel_owner().clone();
                let open = Input::OpenAttachment {
                    attachment,
                    opening: OpeningFile { name, panel },
                };
                self.take(open, cx);
            }
            Ask::Fork(thread, run) => self.fork(thread, run, cx),
            Ask::RunInTerminal(command) => self.run_in_terminal(&command, window, cx),
            Ask::ShowChanges(turn_count) => self.open_changes(Some(Scope::Turn(turn_count)), cx),
            Ask::McpSignIn(target, notice_at) => {
                self.open_mcp_sign_in(target, notice_at, window, cx);
            }
            Ask::Fetch(lacks) => self.fetch(lacks),
            Ask::OpenThread(thread) => self.open_run_thread(thread, window, cx),
            Ask::OpenLink { href, other_way } => self.open_link(&href, other_way, window, cx),
            Ask::ActOnLink(href, item) => self.act_on_link(&href, item, window, cx),
        }
    }

    /// Has the server send what the rows lack.
    fn fetch(&self, lacks: Fetch) {
        let Some(backend) = self.backend() else {
            return;
        };
        match lacks {
            Fetch::Image(id) => backend.load_attachment(id),
            Fetch::Item(thread, item) => backend.get_turn_item(thread, item),
            Fetch::Output(thread, item) => backend.follow_output(thread, item),
            Fetch::Older(thread, cursor) => {
                crate::perf::mark("older page asked for");
                backend.load_older(thread, cursor);
            }
        }
    }

    /// The conversation in the panel, with what it has open over the window.
    pub(super) fn render_beside(&self) -> AnyElement {
        div()
            .size_full()
            .min_h_0()
            .child(self.stage.conversations.beside.clone())
            .child(self.stage.modals.over(Pane::Beside).clone())
            .into_any_element()
    }
}
