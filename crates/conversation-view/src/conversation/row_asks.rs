//! What the user does in the rows of a conversation.

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{App, Context, IntoElement as _, Window, div};
use tern_conversation::rewind;
use tern_core::command;
use tern_protocol::ids::RunId;
use tern_ui::Sends;

use super::{Ask, Conversation};
use crate::message_menu;
use crate::queue::{self, QueueAsk};
use crate::rewind_dialog::{self, Chosen, Rewind};
use crate::rows::{DrawQueue, RowAsk};
use crate::text::t;

impl Conversation {
    pub(super) fn take_row_ask(
        &mut self,
        ask: RowAsk,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ask {
            RowAsk::Toggle { id, need, row } => self.toggle_step(id, need, row, cx),
            RowAsk::ReadHere => self.pause_following_tail(cx),
            RowAsk::ToggleGroup(group) => self.toggle_group(&group, cx),
            RowAsk::ToggleTurn(turn) => self.toggle_turn(&turn, cx),
            RowAsk::Retry(run) => self.retry(run, cx),
            RowAsk::Rewind(rewind) => self.ask_rewind(rewind, window, cx),
            RowAsk::Menu {
                target,
                link,
                selected,
                position,
            } => {
                let (rows, uses) = (self.row_asks.clone(), self.uses.clone());
                let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
                    message_menu::menu(menu, &target, link.as_ref(), &selected, &rows, &uses, cx)
                });
                self.asks.send(Ask::Menu(menu, position), cx);
            }
            RowAsk::LoadOlder => self.load_older(cx),
            RowAsk::Measure(row) => {
                self.remeasure_row(row, cx);
                cx.notify();
            }
            RowAsk::Window(ask) => self.asks.send(ask, cx),
        }
    }

    /// Continues `run`, which a server restart cancelled: the Retry on its
    /// notice. The button spins until the continuation starts or the server
    /// refuses it.
    fn retry(&mut self, run: RunId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        if self.reading.begin_retry(run.clone()) {
            let command = command::continue_restarted_run(thread, run);
            self.asks.send(Ask::Send(Box::new(command)), cx);
            self.set_rows(cx);
        }
    }

    /// Asks how to do `rewind`: the conversation alone, or its files too when a
    /// snapshot of them was taken. Another thread can have taken the place of
    /// the one that it is of, as while the menu of a message was open.
    fn ask_rewind(&mut self, rewind: Rewind, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.as_ref() != Some(&rewind.thread) {
            return;
        }
        if self.reading.thread.is_working() {
            let why = t(cx).stop_before_rewinding.to_owned();
            self.asks.send(Ask::Fail(why), cx);
            return;
        }
        let Some(projection) = &self.reading.thread.projection else {
            return;
        };
        let files = rewind::can_restore_files(projection, rewind.turn_count);
        let (this, handle) = (cx.weak_entity(), window.window_handle());
        let chosen = Sends::new(this, handle, |chosen| chosen, Self::rewind);
        rewind_dialog::ask(rewind, files, chosen, window, cx);
    }

    /// Rewinds as the user chose.
    pub fn rewind(&mut self, chosen: Chosen, _: &mut Window, cx: &mut Context<Self>) {
        let Chosen {
            rewind:
                Rewind {
                    thread,
                    turn_count,
                    text,
                },
            restore_files,
        } = chosen;
        // The checkpoints of another thread are not those the user was asked about.
        let is_open = self.open.as_ref() == Some(&thread);
        let projection = self.reading.thread.projection.as_ref();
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

    /// The messages waiting behind the run in the timeline footer.
    pub(super) fn draw_queue(&self, cx: &Context<Self>) -> DrawQueue {
        let this = cx.weak_entity();
        Box::new(move |cx| match this.upgrade() {
            Some(this) => this.read(cx).queue(cx),
            None => div().into_any_element(),
        })
    }

    fn queue(&self, cx: &App) -> gpui_kit::AnyElement {
        let waiting = self.shown.sending.queued();
        let sending = waiting.map(|sent| queue::Sending {
            key: &sent.message.0,
            text: &sent.text,
            attachments: sent.sent_attachments(),
        });
        let queue = queue::Queue {
            queued: self.reading.thread.queued_messages(),
            sending: sending.collect(),
            show_all: self.queue_show_all,
            editing: self.shown.editing.clone(),
            blocked: self.shown.asks,
            open: &self.queue_open,
            titles: &self.titles,
            words: (self.uses.queue)(cx),
        };
        queue::queue(queue, &self.images, &self.queue_asks, &self.uses, cx)
    }

    /// Does what the user did to the queue.
    pub(super) fn take_queue_ask(&mut self, ask: QueueAsk, _: &mut Window, cx: &mut Context<Self>) {
        let ask = match ask {
            QueueAsk::SendNow(run) => Ask::SendQueued(run),
            QueueAsk::Edit(run) => Ask::EditQueued(run),
            QueueAsk::CancelEdit => Ask::CancelEdit,
            QueueAsk::Remove(run) => Ask::CancelQueued(run),
            QueueAsk::OpenThread(thread) => Ask::OpenThread(thread),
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
