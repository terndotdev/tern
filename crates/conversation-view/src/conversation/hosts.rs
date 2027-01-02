//! What the rows ask of the conversation that they are in.

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::text::TextViewState;
use gpui_kit::*;
use tern_conversation::facts::Silence;
use tern_conversation::rewind;
use tern_core::command;
use tern_protocol::ids::{RunId, RuntimeRequestId, ThreadId, TurnItemId};
use tern_protocol::mcp::McpSignInStartInput;
use tern_protocol::thread::ApprovalDecision;
use tern_ui::Sends;

use super::{Ask, Conversation, Fetch, Host, load_older, toggle_group, toggle_step, toggle_turn};
use crate::images::{ImageHost, Images};
use crate::message_menu::MessageTarget;
use crate::queue::{self, QueueAsk};
use crate::rewind_dialog::{self, Rewind};
use crate::steps::Need;
use crate::text::t;
use crate::{
    answers, approvals, changes, chip_text, message_menu, older, rows, steps, turns, user_messages,
};

impl Host for Conversation {
    fn conversation(&self) -> &Conversation {
        self
    }

    fn conversation_mut(&mut self) -> &mut Conversation {
        self
    }

    fn working(&self) -> bool {
        self.is_working()
    }

    fn gutter(&self) -> Rems {
        Conversation::gutter(self)
    }

    fn set_rows(&mut self, cx: &mut Context<Self>) {
        Conversation::set_rows(self, cx);
    }

    fn fetch_older(&mut self, cursor: String, cx: &mut Context<Self>) {
        if let Some(thread) = self.open.clone() {
            let page = Fetch::Older(thread, cursor);
            self.asks.send(Ask::Fetch(page), cx);
        }
    }

    fn fetch_step(&mut self, item: TurnItemId, need: Need, cx: &mut Context<Self>) {
        if let Some(thread) = self.open.clone() {
            let lacks = match need {
                Need::Fetch => Fetch::Item(thread, item),
                _ => Fetch::Output(thread, item),
            };
            self.asks.send(Ask::Fetch(lacks), cx);
        }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Conversation::close_find(self, window, cx);
    }
}

impl older::Host for Conversation {
    fn load_older(&mut self, cx: &mut Context<Self>) {
        load_older(self, cx);
    }
}

impl rows::Host for Conversation {
    /// The messages waiting behind the run in the timeline footer.
    fn render_queue(&self, view: &Entity<Self>, window: &Window, cx: &App) -> AnyElement {
        let waiting = self.shown.sending.queued();
        let sending = waiting.map(|sent| queue::Sending {
            key: &sent.message.0,
            text: &sent.text,
            attachments: sent.sent_attachments(),
        });
        let words = (self.uses.queue)(cx);
        let queue = queue::Queue {
            queued: self.thread.queued_messages(),
            sending: sending.collect(),
            show_all: self.queue_show_all,
            editing: self.shown.editing.clone(),
            blocked: self.shown.asks,
            open: &self.queue_open,
            words,
        };
        let (view, window) = (view.downgrade(), window.window_handle());
        let asks = Sends::new(view, window, |ask| ask, Self::take_queue_ask);
        queue::queue(queue, &self.images, &asks, self.uses, cx)
    }
}

impl Conversation {
    /// Does what the user did to the queue.
    fn take_queue_ask(&mut self, ask: QueueAsk, _: &mut Window, cx: &mut Context<Self>) {
        let ask = match ask {
            QueueAsk::SendNow(run) => Ask::SendQueued(run),
            QueueAsk::Edit(run) => Ask::EditQueued(run),
            QueueAsk::CancelEdit => Ask::CancelEdit,
            QueueAsk::Remove(run) => Ask::CancelQueued(run),
            QueueAsk::Fold(run) => {
                self.toggle_queued(&run, cx);
                cx.notify();
                return;
            }
            QueueAsk::ShowAll => {
                self.queue_show_all = !self.queue_show_all;
                self.remeasure_queue(cx);
                cx.notify();
                return;
            }
        };
        self.asks.send(ask, cx);
    }
}

impl steps::Host for Conversation {
    fn toggle_step(&mut self, step: SharedString, need: Need, row: usize, cx: &mut Context<Self>) {
        toggle_step(self, step, need, row, cx);
    }

    fn toggle_group(&mut self, group: SharedString, cx: &mut Context<Self>) {
        toggle_group(self, &group, cx);
    }

    /// Continues `run`, which a server restart cancelled: the Retry on its
    /// notice. The button spins until the continuation starts or the server
    /// refuses it.
    fn retry_restarted_run(&mut self, run: RunId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        if !self.begin_retry(run.clone()) {
            return;
        }
        let command = command::continue_restarted_run(thread, run);
        self.asks.send(Ask::Send(Box::new(command)), cx);
        self.set_rows(cx);
    }

    fn sign_in(
        &mut self,
        target: McpSignInStartInput,
        notice_at: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.asks.send(Ask::McpSignIn(target, notice_at), cx);
    }

    fn folder(&self) -> Option<SharedString> {
        self.folder.clone()
    }

    fn change_project_folder(&mut self, cx: &mut Context<Self>) {
        self.asks.send(Ask::ChangeProjectFolder, cx);
    }
}

impl answers::Host for Conversation {
    fn folder(&self) -> Option<SharedString> {
        self.folder.clone()
    }

    fn kept_text(&self, id: &SharedString) -> Option<Entity<TextViewState>> {
        Conversation::kept_text(self, id)
    }

    fn run_in_terminal(&mut self, command: String, cx: &mut Context<Self>) {
        self.asks.send(Ask::RunInTerminal(command), cx);
    }

    fn fork(&mut self, thread: ThreadId, run: RunId, cx: &mut Context<Self>) {
        self.asks.send(Ask::Fork(thread, run), cx);
    }
}

impl changes::Host for Conversation {
    fn show_changes(&mut self, turn_count: u64, cx: &mut Context<Self>) {
        self.asks.send(Ask::ShowChanges(turn_count), cx);
    }
}

impl approvals::Host for Conversation {
    fn responding(&self, request: &RuntimeRequestId) -> bool {
        self.shown.responding.contains(request)
    }

    fn respond(
        &mut self,
        request: RuntimeRequestId,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        self.asks.send(Ask::Respond { request, decision }, cx);
    }
}

impl turns::Host for Conversation {
    fn toggle_turn(&mut self, key: SharedString, cx: &mut Context<Self>) {
        toggle_turn(self, &key, cx);
    }

    fn stopping(&self) -> bool {
        self.shown.stopping
    }

    fn silence(&self) -> Option<&Silence> {
        self.shown.silence.as_ref()
    }
}

impl user_messages::Host for Conversation {
    fn toggle(&mut self, key: SharedString, row: usize, cx: &mut Context<Self>) {
        toggle_step(self, key, Need::Nothing, row, cx);
    }

    fn pause_following_tail(&self, cx: &App) {
        Conversation::pause_following_tail(self, cx);
    }

    fn remeasure_row(&mut self, row: usize, cx: &mut Context<Self>) {
        Conversation::remeasure_row(self, row, cx);
    }

    /// Asks how to do `rewind`: the conversation alone, or its files too when a
    /// snapshot of them was taken. Another thread can have taken the place of
    /// the one that it is of, as while the menu of a message was open.
    fn ask_rewind(&mut self, rewind: Rewind, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.as_ref() != Some(&rewind.thread) {
            return;
        }
        if self.thread.is_working() {
            let why = t(cx).stop_before_rewinding.to_owned();
            self.asks.send(Ask::Fail(why), cx);
            return;
        }
        let Some(projection) = &self.thread.projection else {
            return;
        };
        let files = rewind::can_restore_files(projection, rewind.turn_count);
        rewind_dialog::ask(rewind, files, cx.weak_entity(), window, cx);
    }
}

impl rewind_dialog::Host for Conversation {
    fn rewind(&mut self, rewind: Rewind, restore_files: bool, cx: &mut Context<Self>) {
        let Rewind {
            thread,
            turn_count,
            text,
        } = rewind;
        // The checkpoints of another thread are not those the user was asked about.
        let is_open = self.open.as_ref() == Some(&thread);
        let projection = self.thread.projection.as_ref();
        let Some(projection) = projection.filter(|_| is_open) else {
            return;
        };
        let command = rewind::rewind(thread, projection, turn_count, restore_files);
        let ask = match command.map(Box::new) {
            Some(command) => Ask::Rewind { command, text },
            None => Ask::Fail(t(cx).nothing_to_rewind.to_owned()),
        };
        self.asks.send(ask, cx);
    }
}

impl chip_text::Host for Conversation {
    fn open_attachment(&mut self, attachment: String, file_name: String, cx: &mut Context<Self>) {
        self.asks
            .send(Ask::OpenAttachment(attachment, file_name), cx);
    }
}

impl message_menu::Host for Conversation {
    fn open_message_menu(
        &mut self,
        target: MessageTarget,
        link: Option<SharedString>,
        selected: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (view, uses) = (cx.weak_entity(), self.uses);
        let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
            message_menu::menu(menu, &target, link.as_ref(), &selected, &view, uses, cx)
        });
        self.asks.send(Ask::Menu(menu, position), cx);
    }
}

impl ImageHost for Conversation {
    fn images(&self) -> &Images {
        &self.images
    }
}
