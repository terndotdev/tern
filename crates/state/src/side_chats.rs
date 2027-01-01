//! Side chats beside the threads of the server on screen, and the one on its way with the
//! question that the user asks in it. An agent that asked for one waits in the window by its
//! name, and hears once how it ended ([`Effect::SideChatEnded`]).

use std::time::Duration;

use jiff::Timestamp;
use tern_composer::drafts::Draft;
use tern_conversation::side_chat::{Closed, Fork, SideChats};
use tern_core::Instant;
use tern_core::command::delete_thread_if_unused;
use tern_core::panel::PanelTab;
use tern_core::panel::owners::Owner;
use tern_protocol::ids::ThreadId;

use super::answers::File;
use super::drafts::DraftPlace;
use super::place::OnThread;
use super::{Effect, Out, Pane, Reply, Request, Server, State, TabChange};

/// How long one may take to be listed after its fork before it is given up.
pub(super) const START_TIMEOUT: Duration = Duration::from_secs(20);

/// They stay open while another thread is on screen.
pub(super) struct SideChatsBeside {
    chats: SideChats,
    /// When the one on its way is given up.
    until: Option<Instant>,
    /// What the user asks in it first. An agent asks nothing.
    question: Option<Question>,
}

/// A `/side` question, with what the composer held and where, to give back should its side
/// chat not start.
pub(super) struct Question {
    /// The number that it was sent as, among the messages.
    pub(super) order: u64,
    pub(super) place: DraftPlace,
    pub(super) typed: Draft<File>,
    /// What followed `/side`, as typed.
    pub(super) asked: String,
    pub(super) at: (Instant, Timestamp),
}

impl SideChatsBeside {
    pub(super) fn none() -> Self {
        Self {
            chats: SideChats::default(),
            until: None,
            question: None,
        }
    }

    /// The one on its way takes `question` first.
    pub(super) fn asks(&mut self, question: Question) {
        self.question = Some(question);
    }

    pub(super) fn files(&self) -> impl Iterator<Item = &File> {
        let typed = self.question.iter().map(|question| &question.typed);
        typed.flat_map(|typed| &typed.attachments)
    }

    pub(super) fn until(&self) -> Option<Instant> {
        self.until
    }

    /// Gives up the one on its way.
    fn cancel(&mut self) -> Option<Fork> {
        self.until = None;
        self.chats.cancel_start()
    }

    /// The server deleted `side`, so its tab goes.
    pub(super) fn deleted(&mut self, side: &ThreadId) {
        self.chats.deleted(side);
    }
}

/// What becomes of them.
pub enum SideChatChange {
    /// An agent has a thread forked into one, which opens beside it once it is listed.
    /// [`Reply::SideChat`] says whether that is on its way.
    Start(Fork),
    /// The server did not fork this one.
    Refused { side: ThreadId, reason: String },
    /// The user closes its tab, which throws away one that nothing was said in.
    Close(ThreadId),
}

/// Why none is on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoSideChat {
    NotConnected,
    /// One starts at a time.
    AnotherStarts,
}

/// How the one on its way ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SideChatEnd {
    /// It is listed, so it is open now and takes its first message.
    Listed,
    /// The server refused it, for this reason.
    Refused(String),
    /// It was not listed in time.
    TooLate,
    /// Its thread was gone by the time it was listed.
    ParentGone,
    /// The window left its server.
    Left,
}

impl State {
    pub(super) fn change_side_chats(&mut self, change: SideChatChange, now: Instant) -> Out {
        let mut out = Out::nothing();
        match change {
            SideChatChange::Start(fork) => {
                let started = self.start_side_chat(fork, now, &mut out);
                out.reply = Some(Reply::SideChat(started));
            }
            SideChatChange::Refused { side, reason } => {
                if self.starting_side_chat() == Some(&side) {
                    self.end_side_chat(SideChatEnd::Refused(reason), &mut out);
                }
            }
            SideChatChange::Close(side) => self.close_side_chat(&side, &mut out),
        }
        out
    }

    pub(super) fn start_side_chat(
        &mut self,
        fork: Fork,
        now: Instant,
        out: &mut Out,
    ) -> Result<(), NoSideChat> {
        let server = self.servers.active().ok_or(NoSideChat::NotConnected)?;
        let beside = self.on_screen.side_chats_mut();
        let command = Box::new(fork.command());
        if !beside.chats.begin(fork) {
            return Err(NoSideChat::AnotherStarts);
        }
        beside.until = Some(now + START_TIMEOUT);
        let server = server.id();
        out.requests.push(Request::Dispatch { server, command });
        Ok(())
    }

    /// Ends the one on its way, if there is one, and has whoever asked hear how.
    pub(super) fn end_side_chat(&mut self, end: SideChatEnd, out: &mut Out) {
        let beside = self.on_screen.side_chats_mut();
        let question = beside.question.take();
        if let Some(fork) = beside.cancel() {
            let by_user = question.is_some();
            out.effects
                .push(Effect::SideChatEnded { fork, end, by_user });
        }
        if let Some(question) = question {
            let Question {
                order,
                place,
                typed,
                ..
            } = question;
            self.give_draft_back(Pane::Main, place, (order, typed));
        }
    }

    /// Gives up the one on its way if its time is over by `now`. The server may still have
    /// made it, and nobody would see that one.
    pub(super) fn end_late_side_chat(&mut self, now: Instant, out: &mut Out) {
        if self
            .on_screen
            .side_chats()
            .until
            .is_some_and(|until| until <= now)
        {
            let side = self.starting_side_chat().cloned();
            self.throw_away(side, out);
            self.end_side_chat(SideChatEnd::TooLate, out);
        }
    }

    fn close_side_chat(&mut self, side: &ThreadId, out: &mut Out) {
        let hidden = self.window.panel_prefs().hidden;
        let Some(server) = self.servers.active() else {
            return;
        };
        let chats = &mut self.on_screen.side_chats_mut().chats;
        let Some(parent) = chats.parent_of(side).cloned() else {
            return;
        };
        let closed = chats.close(&parent, &server.shell().threads);
        self.throw_away(unused(closed), out);
        let panels = self.on_screen.panels_mut();
        if let Some(panel) = panels.of_mut(&Owner::Thread(parent)) {
            panel.change(TabChange::Close(PanelTab::SideChat(side.clone())), &hidden);
        }
    }

    /// Has the server delete `side` unless something was said in it.
    fn throw_away(&self, side: Option<ThreadId>, out: &mut Out) {
        let server = self.servers.active().map(Server::id);
        let command = side.map(delete_thread_if_unused).map(Box::new);
        let request = server.zip(command);
        out.requests
            .extend(request.map(|(server, command)| Request::Dispatch { server, command }));
    }

    /// Opens the one on its way once it is listed, forgets those that are gone, and has the
    /// panel on screen show that of its thread and no other. It runs after each input, so
    /// also where nothing is drawn.
    pub(super) fn follow_side_chats(&mut self, now: Instant, out: &mut Out) {
        self.open_listed_side_chat(now, out);
        let hidden = self.window.panel_prefs().hidden;
        let selected = self.on_screen.place().thread().map(OnThread::id).cloned();
        let shell = self.servers.active().map(Server::shell);
        // Until the list is whole, a thread that it lacks may still be there.
        if let Some(shell) = shell.filter(|shell| shell.synchronized) {
            let gone = |side: &&ThreadId| !shell.threads.iter().any(|row| row.id == **side);
            // One that is deleted here closes with its row, which can go before the answer
            // comes, and does not say that it is gone.
            let deleted: Vec<ThreadId> = self.awaited().deleting().filter(gone).cloned().collect();
            let chats = &mut self.on_screen.side_chats_mut().chats;
            chats.prune(&shell.threads);
            for side in &deleted {
                chats.deleted(side);
            }
        }
        let chats = &self.on_screen.side_chats().chats;
        let shown = chats.shown(selected.as_ref()).cloned();
        let panel = self.on_screen.panels_mut().shown_mut();
        panel.show_side_chat(shown, &hidden);
    }

    fn open_listed_side_chat(&mut self, now: Instant, out: &mut Out) {
        let Some(server) = self.servers.active() else {
            return;
        };
        let shell = server.shell();
        let lists = |thread: &ThreadId| shell.threads.iter().any(|row| row.id == *thread);
        let starting = self.on_screen.side_chats().chats.starting();
        // Nobody would see one whose thread is gone. The list lacks a thread in the archive
        // too, whose composer has the question once it is back.
        if let Some(Fork { parent, side }) = starting
            && shell.synchronized
            && lists(side)
            && !lists(parent)
        {
            self.throw_away(Some(side.clone()), out);
            self.end_side_chat(SideChatEnd::ParentGone, out);
            return;
        }
        let beside = self.on_screen.side_chats_mut();
        let Some((fork, replaced)) = beside.chats.take_started(&shell.threads) else {
            return;
        };
        beside.until = None;
        let question = beside.question.take();
        self.throw_away(unused(replaced), out);
        let by_user = question.is_some();
        if let Some(question) = question {
            self.say_aside(fork.side.clone(), question, now, out);
        }
        let end = SideChatEnd::Listed;
        out.effects
            .push(Effect::SideChatEnded { fork, end, by_user });
    }

    /// The side chat on its way.
    pub fn starting_side_chat(&self) -> Option<&ThreadId> {
        let starting = self.on_screen.side_chats().chats.starting();
        starting.map(|fork| &fork.side)
    }

    /// The side chat open beside `thread`.
    pub fn side_chat_of(&self, thread: &ThreadId) -> Option<&ThreadId> {
        self.on_screen.side_chats().chats.shown(Some(thread))
    }
}

/// The side chat that is left to delete.
fn unused(closed: Closed) -> Option<ThreadId> {
    match closed {
        Closed::DeleteIfUnused(side) => Some(side),
        Closed::Nothing | Closed::Gone => None,
    }
}
