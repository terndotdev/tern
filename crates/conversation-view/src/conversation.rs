//! The open thread's conversation on screen: the thread as its stream builds
//! it, the rows read from it, what is open in them, the older rows it loads
//! and find over them ([`finding`]). The view it shows in holds a
//! [`Conversation`], reads its rows again with what other features bring to
//! them ([`Conversation::read`]), and answers through [`Host`] what it asks
//! of the server.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::text::TextViewState;
use gpui_kit::*;
use tern_conversation::context::ContextUsage;
use tern_conversation::mcp::MutedNotices;
use tern_conversation::timeline::{self, Entry};
use tern_conversation::{Message, Thread, work_log};
use tern_l10n::Locale;
use tern_protocol::ids::{RunId, TurnItemId};
use tern_protocol::thread::{CommandOutputFrame, ThreadHistoryPage, ThreadProjection, TurnItem};
use tern_ui::scroller::ScrollerState;

use crate::blank::Blank;
use crate::find::Find;
use crate::rows::{self, Changes, List, LiveOutput, Row, Source, Texts, relayout};
use crate::steps::{Need, StepRetry};
use crate::{Uses, chip_text, mcp_sign_in, older};

pub mod finding;
mod rail;

pub use rail::overlay as message_rail;

#[cfg(test)]
mod tests;

/// What the user chose for how it looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// The widest a row grows, or `None` for the whole width.
    pub width: Option<Pixels>,
    /// How large its text is, in pixels.
    pub text_size: f32,
    /// Whether a Mermaid fence shows as its diagram before its code.
    pub diagrams: bool,
    /// Whether the marks of the questions stand beside the rows.
    pub rail: bool,
}

/// The view the conversation shows in.
pub trait Host: chip_text::Host {
    fn conversation(&self) -> &Conversation;

    fn conversation_mut(&mut self) -> &mut Conversation;

    /// Whether the thread works, or a message just sent is about to make it.
    fn working(&self) -> bool;

    /// The least room at each side of the rows. [`rows::GUTTER`] has room
    /// for the message rail too.
    fn gutter(&self) -> Rems {
        rows::GUTTER
    }

    /// Reads the rows again, with [`Conversation::read`], and loads what
    /// they newly show.
    fn set_rows(&mut self, cx: &mut Context<Self>);

    /// Asks the server for the page of the thread before `cursor`.
    fn fetch_older(&mut self, cursor: String, cx: &mut Context<Self>);

    /// Asks the server for what the stream left out of the step `item`, as
    /// `need` says: the whole item, or the output of a running command.
    fn fetch_step(&mut self, item: TurnItemId, need: Need, cx: &mut Context<Self>);

    /// Closes find ([`Conversation::drop_find`]) and gives its focus back.
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>);
}

/// What the rows show beyond the thread itself.
pub struct Given<'a> {
    /// The messages on their way to the server, which show after the
    /// conversation until its copies take their place.
    pub sent: Vec<Message<'a>>,
    /// Whether the thread works, as [`Host::working`] says.
    pub working: bool,
    /// Whether messages wait in the queue.
    pub queue: bool,
    /// Whether the thread's provider can rewind a conversation.
    pub rewinds: bool,
    /// What each turn changed, by the last item it shows.
    pub changes: fn(&ThreadProjection) -> HashMap<&TurnItemId, Changes>,
}

/// The open thread, its rows and what is open in them.
pub struct Conversation {
    uses: &'static Uses,
    look: Look,
    pub thread: Thread,
    /// Why the thread's stream ended, if it did.
    pub closed: Option<SharedString>,
    /// The language the rows are built in.
    pub locale: Locale,
    /// The thread's folder, which paths in step labels show relative to and
    /// images a step opened are found in.
    folder: Option<SharedString>,
    rows: Rc<[Row]>,
    rail: rail::Rail,
    /// Whether stream items changed the thread since the rows were built.
    /// Items that arrive together build them once.
    pub stale: bool,
    scroller: Entity<ScrollerState>,
    /// How full the model's context is, read from the thread with its rows,
    /// as reading it walks the whole conversation.
    context: Option<ContextUsage>,
    /// The steps and messages opened, by their ids.
    expanded: Rc<HashSet<SharedString>>,
    /// The finished turns opened to show their work, by turn key.
    open_turns: HashSet<String>,
    /// The groups of steps opened to show each step, by their first step.
    open_groups: HashSet<String>,
    /// How tall each user message's text is, unfolded, by row: a long one
    /// folds.
    heights: Rc<RefCell<HashMap<SharedString, f32>>>,
    /// The parsed text of each answer and plan in the rows.
    texts: Texts,
    /// Turn items fetched whole, and those asked for.
    fetched: HashMap<TurnItemId, TurnItem>,
    requested: HashSet<TurnItemId>,
    /// The output of running commands opened to show it, as it streams.
    live_output: LiveOutput,
    /// The run a retry went out for, until its notice no longer offers one
    /// or the server refuses it.
    retrying: Option<RunId>,
    /// The MCP startup notices the user hid, which the rows leave out.
    muted_notices: MutedNotices,
    /// Whether a long queue shows all its messages.
    pub queue_show_all: bool,
    /// The folded queued messages the user opened, by the run they start.
    pub queue_open: HashSet<RunId>,
    /// Find, while it is open over the conversation.
    find: Option<Find>,
}

impl Conversation {
    /// No thread yet, to be shown in `locale` without the notices
    /// `muted_notices` says the user hid.
    pub fn new(
        locale: Locale,
        muted_notices: MutedNotices,
        look: Look,
        uses: &'static Uses,
        cx: &mut App,
    ) -> Self {
        Self {
            uses,
            look,
            thread: Thread::default(),
            closed: None,
            locale,
            folder: None,
            rows: Rc::from([]),
            rail: rail::Rail::default(),
            stale: false,
            scroller: cx.new(|cx| ScrollerState::new(0, cx)),
            context: None,
            expanded: Rc::default(),
            open_turns: HashSet::new(),
            open_groups: HashSet::new(),
            heights: Rc::default(),
            texts: Texts::default(),
            fetched: HashMap::new(),
            requested: HashSet::new(),
            live_output: LiveOutput::default(),
            retrying: None,
            muted_notices,
            queue_show_all: false,
            queue_open: HashSet::new(),
            find: None,
        }
    }

    /// Forgets the thread and what was open in it. The rows stay until they
    /// are read again.
    pub fn reset(&mut self) {
        self.thread = Thread::default();
        self.rail.dismiss();
        self.rail.stay();
        self.closed = None;
        self.retrying = None;
        self.expanded = Rc::default();
        self.open_turns.clear();
        self.open_groups.clear();
        self.fetched.clear();
        self.requested.clear();
        self.live_output.clear();
    }

    pub fn rows(&self) -> &Rc<[Row]> {
        &self.rows
    }

    /// The list's state, which knows how many rows there are.
    pub fn scroller(&self) -> &Entity<ScrollerState> {
        &self.scroller
    }

    pub fn folder(&self) -> Option<&SharedString> {
        self.folder.as_ref()
    }

    /// Sets the thread's folder. Returns whether it was another, so the rows
    /// are to be read again.
    pub fn set_folder(&mut self, folder: Option<SharedString>) -> bool {
        let changed = self.folder != folder;
        self.folder = folder;
        changed
    }

    /// Sets the notices the user hid. Returns whether they changed, so the
    /// rows are to be read again.
    pub fn set_muted_notices(&mut self, muted: &MutedNotices) -> bool {
        let changed = self.muted_notices != *muted;
        if changed {
            self.muted_notices = muted.clone();
        }
        changed
    }

    pub fn look(&self) -> Look {
        self.look
    }

    /// Goes on with what the user chose. Returns whether that is something else, so it is
    /// to be drawn again.
    pub fn set_look(&mut self, look: Look, cx: &mut App) -> bool {
        let before = std::mem::replace(&mut self.look, look);
        if (before.width, before.text_size) != (look.width, look.text_size) {
            // The rows wrap anew at another width or text size.
            self.scroller
                .update(cx, |scroller, cx| scroller.remeasure(cx));
        }
        before != look
    }

    /// What shows in the conversation's place while it has no rows.
    pub fn blank(&self) -> Option<Blank<'static>> {
        if self.thread.projection.is_none() {
            // The stream's first item is the snapshot, so this lasts a
            // moment.
            Some(match &self.closed {
                Some(_) => Blank::NotLoaded,
                None => Blank::Loading,
            })
        } else {
            self.rows.is_empty().then_some(Blank::NoMessages)
        }
    }

    /// How full the model's context is, if the provider reported it.
    pub fn context_usage(&self) -> Option<&ContextUsage> {
        self.context.as_ref()
    }

    /// Reads how full the model's context is again.
    pub fn read_context_usage(&mut self) {
        self.context = self.thread.context_usage();
    }

    /// Whether the step or message `id` is open.
    pub fn is_expanded(&self, id: &SharedString) -> bool {
        self.expanded.contains(id)
    }

    /// The parsed text of the answer or plan in the row `id`.
    pub fn kept_text(&self, id: &SharedString) -> Option<Entity<TextViewState>> {
        self.texts.get(id)
    }

    /// Notes that a retry goes out for `run`, which a server restart
    /// cancelled: its notice spins until the run goes on or the server
    /// refuses it. Returns false while another is on its way.
    pub fn begin_retry(&mut self, run: RunId) -> bool {
        if self.retrying.is_some() {
            return false;
        }
        self.retrying = Some(run);
        true
    }

    /// The run a retry went out for.
    pub fn retrying(&self) -> Option<&RunId> {
        self.retrying.as_ref()
    }

    /// Lets the notice offer its retry again. Returns whether one was on its
    /// way, so the rows are to be read again.
    pub fn end_retry(&mut self) -> bool {
        self.retrying.take().is_some()
    }

    /// Adds a frame of a running command's output, for the rows read next.
    pub fn command_output(&mut self, item: TurnItemId, frame: &CommandOutputFrame) {
        self.live_output.apply(item, frame);
    }

    /// Keeps an item fetched whole, whose details the rows read next show.
    pub fn fetched(&mut self, item: TurnItem) {
        self.fetched.insert(item.id.clone(), item);
    }

    /// Reads the rows from the thread and tells the list which of them
    /// changed.
    pub fn read(&mut self, given: Given<'_>, cx: &mut App) {
        self.stale = false;
        let projection = self.thread.projection.as_ref();
        let items = projection.map_or(&[][..], |projection| &projection.visible_turn_items);
        let notices = mcp_sign_in::note_requests(items, cx);
        let rewinds = self.thread.rewind_targets(given.rewinds);
        let changes = projection.map(given.changes).unwrap_or_default();
        let retry = self
            .thread
            .restart_retry(jiff::Timestamp::now())
            .map(|retry| (retry.notice.clone(), retry.run.clone()));
        // A retry that went out ends once its notice no longer offers one.
        if self.retrying.as_ref() != retry.as_ref().map(|(_, run)| run) {
            self.retrying = None;
        }
        let retry = retry.map(|(notice, run)| {
            let pending = self.retrying.as_ref() == Some(&run);
            (notice, StepRetry { run, pending })
        });
        let mut entries = timeline::without_muted(
            self.thread
                .timeline_with(&self.fetched, self.folder.as_deref(), self.locale),
            &self.muted_notices,
        );
        // Find searches what the server holds, not what was just sent.
        let searched = self.find.is_some().then_some(entries.len());
        entries.extend(given.sent.into_iter().map(Entry::Message));
        #[cfg(debug_assertions)]
        entries.extend(timeline::without_muted(
            tern_conversation::debug_mcp::entries(self.locale),
            &self.muted_notices,
        ));
        let closing = work_log::closing_answers(&entries);
        if let (Some(find), Some(searched)) = (&mut self.find, searched) {
            let searched = &entries[..searched.min(entries.len())];
            find.read_rows(searched, self.uses, self.locale);
        }
        let shown = work_log::rows(
            entries,
            work_log::Context {
                runs: projection.map_or(&[], |projection| &projection.runs),
                working: given.working,
                open_turns: &self.open_turns,
                open_groups: &self.open_groups,
                locale: self.locale,
            },
        );
        if let Some(find) = &mut self.find {
            // The finished turn each row is folded in, for find to open.
            find.set_folds(shown.iter().filter_map(|row| match row {
                work_log::Row::Turn(turn) => Some(turn),
                _ => None,
            }));
        }
        let rows: Rc<[Row]> = rows::build(
            shown,
            Source {
                old: &self.rows,
                uses: self.uses,
                thread: projection.map(|projection| &projection.thread.id),
                rewinds: &rewinds,
                closing: &closing,
                notices: &notices,
                retry: retry.as_ref(),
                live: &self.live_output,
                changes: &changes,
                approvals: self.thread.pending_approvals(self.locale),
                queue: given.queue,
                locale: self.locale,
            },
        )
        .into();
        let relayout = relayout(&self.rows, &rows);
        let older = self.thread.older_questions();
        if relayout.spliced.is_some() || !self.rail.follows(older) {
            self.rail.read(older, &rows);
        }
        self.rows = rows;
        self.texts.keep(&self.rows, cx);
        self.scroller.update(cx, |scroller, cx| {
            if let Some((gone, count)) = relayout.spliced {
                scroller.splice(gone, count, cx);
            }
            scroller.set_parts(self.rail.not_loaded(), self.rail.loaded());
            // Rows that only changed keep their place and get a new height.
            if let Some(resized) = relayout.resized {
                scroller.remeasure_items(resized, cx);
            }
        });
        // The footer's contents come from the current queue and what is on
        // its way to it.
        self.remeasure_queue(cx);
    }

    /// Measures the row `row` again, after its height changed.
    pub fn remeasure_row(&self, row: usize, cx: &mut App) {
        self.scroller.update(cx, |scroller, cx| {
            scroller.remeasure_items(row..row + 1, cx);
        });
    }

    /// Measures the queue again. What the user does with it can change its
    /// height before the next server update.
    pub fn remeasure_queue(&self, cx: &mut App) {
        if matches!(self.rows.last(), Some(Row::Queue)) {
            self.remeasure_row(self.rows.len() - 1, cx);
        }
    }

    /// Stops the list from following its newest rows, so it stays where the
    /// user is reading.
    pub fn pause_following_tail(&self, cx: &App) {
        self.scroller.read(cx).pause_following_tail();
    }

    /// Opens or closes the folded queued message that starts `run`.
    pub fn toggle_queued(&mut self, run: &RunId, cx: &mut App) {
        if !self.queue_open.remove(run) {
            self.queue_open.insert(run.clone());
            self.pause_following_tail(cx);
        }
        self.remeasure_queue(cx);
    }

    /// Stops loading the pages up to a question the reader picked on the
    /// message rail, or to where they moved the scrollbar, as for one who sent
    /// a message meanwhile.
    pub fn stay_here(&mut self, cx: &App) {
        self.rail.stay();
        self.scroller.read(cx).cancel_drag();
    }

    /// The status of older rows, while a page is on its way or after one
    /// failed.
    pub fn older_status<V: older::Host>(&self, cx: &Context<V>) -> Option<AnyElement> {
        older::status(
            self.thread.loading_older(),
            self.thread.older_error(),
            &cx.weak_entity(),
            cx,
        )
    }

    /// The conversation the server holds, without the notices muted.
    fn entries(&self) -> Vec<Entry<'_>> {
        timeline::without_muted(
            self.thread
                .timeline_with(&self.fetched, self.folder.as_deref(), self.locale),
            &self.muted_notices,
        )
    }

    /// What the rows depend on beyond the conversation itself.
    fn work_context(&self, working: bool) -> work_log::Context<'_> {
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

    /// Whether older rows are still to come by themselves: a page that
    /// failed waits for the user to ask again, so a scroll does not retry
    /// forever.
    fn older_to_come(&self) -> bool {
        self.thread.has_older() && self.thread.older_error().is_none()
    }
}

/// What gets long answers ready to be read, to go before [`body`], and while
/// there is none, so the thread that opens next shows without a wait. It draws
/// nothing.
pub fn prepare_texts<V: Host + rows::Host>(view: &V, cx: &Context<V>) -> AnyElement {
    view.conversation().texts.prepare(cx.weak_entity())
}

/// The conversation, in a list that scrolls, each row centered in its lane,
/// with `over` drawn over it, as is the status of older rows.
/// The list alone reaches out `beside` further right, under what shows there,
/// so its scrollbar is at the edge of that.
pub fn body<V: Host + rows::Host + older::Host>(
    view: &V,
    beside: Pixels,
    over: Option<AnyElement>,
    cx: &mut Context<V>,
) -> AnyElement {
    // The list asks only for rows it was told about, and `read` tells it in
    // the same update that replaces them. The list spans the main area and
    // each row is centered in it.
    let conversation = view.conversation();
    let Look {
        width,
        text_size,
        diagrams,
        rail: _,
    } = conversation.look;
    let list = rows::list(
        List {
            rows: conversation.rows.clone(),
            scroller: conversation.scroller.clone(),
            expanded: conversation.expanded.clone(),
            heights: conversation.heights.clone(),
            images: view.images().clone(),
            text_size,
            diagrams,
            uses: conversation.uses,
            find: conversation.find.as_ref().and_then(|find| find.paint(cx)),
            width,
        },
        cx.weak_entity(),
    )
    .gutter(view.gutter())
    .room_beside(beside)
    .size_full();
    div()
        .relative()
        .size_full()
        .child(div().absolute().inset_0().right(-beside).child(list))
        .children(over)
        .children(conversation.older_status(cx))
        .into_any_element()
}

/// Opens or closes a finished turn's work.
pub fn toggle_turn<V: Host>(view: &mut V, key: &str, cx: &mut Context<V>) {
    toggle(&mut view.conversation_mut().open_turns, key);
    view.set_rows(cx);
    cx.notify();
}

/// Opens or closes a group to show each of its steps. Its row changes height
/// in place.
pub fn toggle_group<V: Host>(view: &mut V, group: &str, cx: &mut Context<V>) {
    toggle(&mut view.conversation_mut().open_groups, group);
    view.set_rows(cx);
    cx.notify();
}

fn toggle(open: &mut HashSet<String>, key: &str) {
    if !open.remove(key) {
        open.insert(key.to_owned());
    }
}

/// Opens or closes a step's detail, or a message, in the row `row`, whose
/// height changes. What the stream left out of a step is fetched the first
/// time.
pub fn toggle_step<V: Host>(
    view: &mut V,
    step: SharedString,
    need: Need,
    row: usize,
    cx: &mut Context<V>,
) {
    let conversation = view.conversation_mut();
    let expanded = Rc::make_mut(&mut conversation.expanded);
    if !expanded.remove(&step) {
        expanded.insert(step.clone());
        let item = TurnItemId(step.to_string());
        if need != Need::Nothing && conversation.requested.insert(item.clone()) {
            view.fetch_step(item, need, cx);
        }
    }
    view.conversation().remeasure_row(row, cx);
    cx.notify();
}

/// Keep a short view filled and load earlier rows as the reader
/// approaches them. Only one request can be outstanding.
pub fn load_older_near_top<V: Host>(view: &mut V, cx: &mut Context<V>) {
    let conversation = view.conversation();
    if conversation.older_to_come()
        && !conversation.thread.loading_older()
        && conversation.scroller.read(cx).take_older_request()
    {
        load_older(view, cx);
    }
}

/// Asks for the page before the loaded rows, unless one is on its way or
/// there is none.
pub fn load_older<V: Host>(view: &mut V, cx: &mut Context<V>) {
    if let Some(cursor) = view.conversation_mut().thread.request_older() {
        view.fetch_older(cursor, cx);
        cx.notify();
    }
}

/// Puts a fetched page before the loaded rows, or shows why it did not load.
pub fn older_page<V: Host>(
    view: &mut V,
    cursor: &str,
    result: Result<ThreadHistoryPage, String>,
    cx: &mut Context<V>,
) {
    match result {
        Ok(page) => {
            // What showed at the top still shows once older rows land before
            // it, though they bring the prompt that folds its turn or steps
            // that join its group.
            let working = view.working();
            let conversation = view.conversation();
            let top = work_log::top(&conversation.entries(), conversation.work_context(working));
            if view.conversation_mut().thread.apply_older(cursor, page) {
                if !top.is_empty() {
                    let working = view.working();
                    let conversation = view.conversation_mut();
                    let reopen = work_log::keep_showing(
                        &top,
                        &conversation.entries(),
                        conversation.work_context(working),
                    );
                    conversation.open_turns.extend(reopen.turns);
                    conversation.open_groups.extend(reopen.group);
                }
                view.set_rows(cx);
            }
            rail::go_on(view, cx);
            // A page that left the rows as they were tells the list nothing,
            // so the next is asked for here while they still fall short.
            // Rows that changed wait for their layout.
            load_older_near_top(view, cx);
        }
        Err(error) => {
            view.conversation_mut().thread.older_failed(cursor, error);
            let conversation = view.conversation();
            if conversation.thread.older_error().is_some() {
                conversation.scroller.update(cx, |scroller, cx| {
                    let seeking = scroller.is_seeking();
                    scroller.cancel_drag();
                    // The pages up to where the scrollbar was moved end here,
                    // where why shows, with the retry.
                    if seeking {
                        scroller.scroll_to_item(0, cx);
                    }
                });
            }
            rail::go_on(view, cx);
            finding::refresh(view, cx);
        }
    }
    cx.notify();
}
