//! What the conversations ask of the window, and what each has open over it: the image viewer,
//! and the menu of an image or of a message. That is drawn where the conversation is.

use super::*;
use crate::thread_view::PaneAsk;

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
            PaneAsk::Menu(menu, position) => {
                over.update(cx, |over, cx| over.open_menu(menu, position, window, cx));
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
            PaneAsk::Echoed(messages) => {
                self.take(Input::Talk(TalkChange::Echoed(messages)), cx);
            }
            PaneAsk::StartWithoutProject => self.new_thread_without_project(true, cx),
            PaneAsk::OpenAttachment(attachment, name) => {
                let panel = self.state.panel_owner().clone();
                let open = Input::OpenAttachment {
                    attachment,
                    opening: OpeningFile { name, panel },
                };
                self.take(open, cx);
            }
            PaneAsk::FollowOutput(thread, item) => {
                if let Some(backend) = self.backend() {
                    backend.follow_output(thread, item);
                }
            }
            PaneAsk::Fork(thread, run) => self.fork(thread, run, cx),
            PaneAsk::ChangeProjectFolder => self.change_shown_project_folder(window, cx),
            PaneAsk::RunInTerminal(command) => self.run_in_terminal(&command, window, cx),
            PaneAsk::LoadOlder(thread, cursor) => {
                if let Some(backend) = self.backend() {
                    backend.load_older(thread, cursor);
                }
            }
            PaneAsk::FetchItem(thread, item) => {
                if let Some(backend) = self.backend() {
                    backend.get_turn_item(thread, item);
                }
            }
            PaneAsk::ShowChanges(turn_count) => match pane {
                Pane::Main => self.open_changes(Some(Scope::Turn(turn_count)), cx),
                // It offers none: the Changes tab shows the turns of the thread on screen,
                // which are not those of the conversation beside it.
                Pane::Beside => {}
            },
            PaneAsk::McpSignIn(target, notice_at) => {
                self.open_mcp_sign_in(target, notice_at, window, cx);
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
