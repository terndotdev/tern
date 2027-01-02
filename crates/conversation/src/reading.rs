//! The open thread as its reader has it: the thread as its stream builds it, what of it was
//! fetched besides, what is open in it, and the rows that come of that, in the order a client
//! draws them. What a row looks like is the client's.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use jiff::Timestamp;
use tern_command_output::CommandOutput;
use tern_core::command::restart_continuation_message;
use tern_l10n::Locale;
use tern_protocol::ids::{MessageId, RunId, TurnItemId};
use tern_protocol::thread::{CommandOutputFrame, ThreadHistoryPage, TurnItem};

use crate::mcp::MutedNotices;
use crate::outbox::{Outbox, Sent};
use crate::timeline::{self, Detail, Entry, Need, Work};
use crate::{PendingApproval, Thread, work_log};

mod order;

pub use order::Placed;

#[cfg(test)]
mod tests;

/// The open thread, and what is open in it.
pub struct Reading {
    pub thread: Thread,
    /// The language its rows are in.
    pub locale: Locale,
    /// The thread's folder, which paths in step labels show relative to.
    pub folder: Option<String>,
    /// The MCP startup notices that the user hid, which its rows leave out.
    pub muted: MutedNotices,
    /// The steps and the messages opened, by their ids.
    pub expanded: Rc<HashSet<String>>,
    /// The finished turns opened to show their work, by [`work_log::Turn::key`].
    open_turns: HashSet<String>,
    /// The groups opened to show each of their steps, by [`work_log::Group::id`].
    open_groups: HashSet<String>,
    /// Turn items fetched whole, and those asked for.
    fetched: HashMap<TurnItemId, TurnItem>,
    requested: HashSet<TurnItemId>,
    live: LiveOutputs,
    /// The run that a retry went out for, until its notice offers none any more or the server
    /// refuses it.
    retrying: Option<RunId>,
}

/// What its rows go by besides the thread.
pub struct Beside<'a> {
    /// The messages on their way that show in it.
    pub sending: &'a Outbox,
    /// Whether the thread's provider can rewind it.
    pub can_rewind: bool,
    /// Whether what a turn changed shows after this item, the last of the turn.
    pub changed: &'a dyn Fn(&TurnItemId) -> bool,
}

/// The rows in the order they are drawn, with what some of them show by their ids.
pub struct Rows<'a> {
    pub placed: Vec<Placed<'a>>,
    /// The answers that close their response.
    pub closing: HashSet<&'a TurnItemId>,
    /// The turn count that a rewind to before each of the user's messages goes to.
    pub rewinds: HashMap<&'a TurnItemId, u64>,
}

/// The Retry that the notice of a turn that a server restart cancelled offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retry {
    pub notice: TurnItemId,
    /// The run that it continues.
    pub run: RunId,
    /// Whether it went out.
    pub pending: bool,
}

/// The output of the running commands that are open, as it streams.
#[derive(Default)]
pub struct LiveOutputs(HashMap<TurnItemId, CommandOutput>);

impl LiveOutputs {
    /// What `step` has printed so far. A finished command shows what the server keeps instead,
    /// once that is fetched.
    pub fn of(&self, step: &Work<'_>) -> Option<&CommandOutput> {
        match step.detail {
            Some(Detail::Command { output: None, .. }) => self.0.get(step.id),
            _ => None,
        }
    }
}

impl Reading {
    /// No thread yet.
    pub fn new(locale: Locale, muted: MutedNotices) -> Self {
        Self {
            thread: Thread::default(),
            locale,
            folder: None,
            muted,
            expanded: Rc::default(),
            open_turns: HashSet::new(),
            open_groups: HashSet::new(),
            fetched: HashMap::new(),
            requested: HashSet::new(),
            live: LiveOutputs::default(),
            retrying: None,
        }
    }

    /// Forgets the thread and what was open in it. After a reconnect the server sends a new
    /// snapshot, and until then the old conversation may be out of date.
    pub fn forget(&mut self) {
        let muted = std::mem::take(&mut self.muted);
        *self = Self {
            folder: self.folder.take(),
            ..Self::new(self.locale, muted)
        };
    }

    /// Whether the thread works, or a message just sent is about to make it.
    pub fn is_working(&self, sending: &Outbox) -> bool {
        self.thread.is_working() || sending.shown().next().is_some()
    }

    /// Whether messages wait in the queue.
    pub fn has_queue(&self, sending: &Outbox) -> bool {
        sending.queued().next().is_some() || !self.thread.queued_messages().is_empty()
    }

    /// The conversation that the server holds, without the notices the user hid.
    pub fn entries(&self) -> Vec<Entry<'_>> {
        timeline::without_muted(
            self.thread
                .timeline_with(&self.fetched, self.folder.as_deref(), self.locale),
            &self.muted,
        )
    }

    /// The rows that `entries`, which are [`Self::entries`], come to.
    pub fn rows<'a>(&'a self, mut entries: Vec<Entry<'a>>, beside: Beside<'a>) -> Rows<'a> {
        let sending = beside.sending;
        let sent = sending.shown().map(Sent::as_message);
        entries.extend(sent.map(Entry::Message));
        #[cfg(debug_assertions)]
        entries.extend(timeline::without_muted(
            crate::debug_mcp::entries(self.locale),
            &self.muted,
        ));
        let closing = work_log::closing_answers(&entries);
        let shown = work_log::rows(entries, self.context(self.is_working(sending)));
        Rows {
            placed: order::placed(
                shown,
                beside.changed,
                self.approvals(),
                self.has_queue(sending),
            ),
            closing,
            rewinds: self.thread.rewind_targets(beside.can_rewind),
        }
    }

    fn approvals(&self) -> Vec<PendingApproval<'_>> {
        self.thread.pending_approvals(self.locale)
    }

    /// What the rows depend on beyond the conversation itself.
    fn context(&self, working: bool) -> work_log::Context<'_> {
        work_log::Context {
            runs: self
                .thread
                .projection
                .as_ref()
                .map_or(&[], |projection| &projection.runs),
            working,
            open_turns: &self.open_turns,
            open_groups: &self.open_groups,
            locale: self.locale,
        }
    }

    /// The output of the running commands that are open.
    pub fn live(&self) -> &LiveOutputs {
        &self.live
    }

    /// Adds a frame of a running command's output, and gives all of it so far.
    pub fn command_output(
        &mut self,
        item: TurnItemId,
        frame: &CommandOutputFrame,
    ) -> &CommandOutput {
        let output = self.live.0.entry(item).or_default();
        output.apply(frame);
        output
    }

    /// Keeps an item that was fetched whole, whose details show now.
    pub fn fetched(&mut self, item: TurnItem) {
        self.fetched.insert(item.id.clone(), item);
    }

    /// Opens or closes a step's detail, or a message. Says whether the server is to be asked for
    /// what the stream left out of it, as `need` says, which it is the first time.
    pub fn toggle(&mut self, id: &str, need: Need) -> bool {
        let expanded = Rc::make_mut(&mut self.expanded);
        if expanded.remove(id) {
            return false;
        }
        expanded.insert(id.to_owned());
        need != Need::Nothing && self.requested.insert(TurnItemId(id.to_owned()))
    }

    /// Opens what may be open already. Says whether it was closed.
    pub fn expand(&mut self, id: String) -> bool {
        Rc::make_mut(&mut self.expanded).insert(id)
    }

    /// Opens or closes a finished turn's work.
    pub fn toggle_turn(&mut self, key: &str) {
        toggle(&mut self.open_turns, key);
    }

    /// Opens a finished turn's work. Says whether it was closed.
    pub fn open_turn(&mut self, key: String) -> bool {
        self.open_turns.insert(key)
    }

    /// Opens or closes a group to show each of its steps.
    pub fn toggle_group(&mut self, group: &str) {
        toggle(&mut self.open_groups, group);
    }

    /// Whether older rows are still to come by themselves: a page that failed waits for the user
    /// to ask again, so a scroll does not retry forever.
    pub fn older_to_come(&self) -> bool {
        self.thread.has_older() && self.thread.older_error().is_none()
    }

    /// Puts the page fetched from `cursor` before the loaded rows, and says whether it did. What
    /// showed at the top still shows then, though the page brings the prompt that folds its turn
    /// or steps that join its group.
    pub fn older_page(&mut self, cursor: &str, page: ThreadHistoryPage, sending: &Outbox) -> bool {
        let top = work_log::top(&self.entries(), self.context(self.is_working(sending)));
        if !self.thread.apply_older(cursor, page) {
            return false;
        }
        if !top.is_empty() {
            let context = self.context(self.is_working(sending));
            let reopen = work_log::keep_showing(&top, &self.entries(), context);
            self.open_turns.extend(reopen.turns);
            self.open_groups.extend(reopen.group);
        }
        true
    }

    /// The Retry that a restart's notice offers as of `now`. One that went out is over once its
    /// notice no longer offers it.
    pub fn retry(&mut self, now: Timestamp) -> Option<Retry> {
        let offered = self.thread.restart_retry(now);
        let offered = offered.map(|retry| (retry.notice.clone(), retry.run.clone()));
        if self.retrying.as_ref() != offered.as_ref().map(|(_, run)| run) {
            self.retrying = None;
        }
        offered.map(|(notice, run)| Retry {
            notice,
            pending: self.retrying.is_some(),
            run,
        })
    }

    /// Notes that a retry goes out for `run`, which a server restart cancelled. Returns false
    /// while another is on its way.
    pub fn begin_retry(&mut self, run: RunId) -> bool {
        if self.retrying.is_some() {
            return false;
        }
        self.retrying = Some(run);
        true
    }

    /// Has the Retry on a restart's notice offer itself again, where `message` is what it sent.
    /// Tells whether it is.
    pub fn retry_refused(&mut self, message: &MessageId) -> bool {
        let its = self.retrying.as_ref().map(restart_continuation_message);
        let is_its = its.as_ref() == Some(message);
        if is_its {
            self.retrying = None;
        }
        is_its
    }
}

fn toggle(open: &mut HashSet<String>, key: &str) {
    if !open.remove(key) {
        open.insert(key.to_owned());
    }
}
