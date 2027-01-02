//! The open thread's conversation on screen: the thread as its stream builds
//! it, the rows read from it, what is open in them, the older rows it loads
//! and find over them ([`finding`]). The view it shows in hands on what the
//! server sends of the thread and what the state has of it ([`Shown`]), draws
//! it ([`body`]) and is drawn again with it. What it needs of the server and
//! of the window it asks for ([`Ask`]).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::text::TextViewState;
use gpui_kit::*;
use tern_conversation::context::ContextUsage;
use tern_conversation::mcp::MutedNotices;
use tern_conversation::outbox::Sent;
use tern_conversation::timeline::{self, Entry};
use tern_conversation::{Thread, work_log};
use tern_core::Unique;
use tern_core::command::restart_continuation_message;
use tern_l10n::Locale;
use tern_protocol::ids::{MessageId, RunId, ThreadId, TurnItemId};
use tern_protocol::thread::{CommandOutputFrame, ThreadHistoryPage, ThreadStreamItem, TurnItem};
use tern_ui::scroller::ScrollerState;
use tern_ui::{Sends, text};

use crate::blank::Blank;
use crate::find::Find;
use crate::images::{ImageAsk, Images, SentImages};
use crate::mcp_sign_in::McpSignIns;
use crate::queue::QueueAsk;
use crate::rows::{
    self, DrawPage, List, LiveOutput, Row, RowAsk, RowContext, Source, Texts, relayout,
};
use crate::steps::{Need, StepRetry};
use crate::{Uses, mcp_sign_in, older};

mod asks;
mod finding;
mod rail;
mod row_asks;
mod sending;

pub use asks::{Ask, Fetch};
pub use sending::Shown;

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

/// Hears that the rows were read.
pub type OnRead = Box<dyn Fn(&[Row], &mut App)>;

/// What a conversation is made with, and has until it is gone.
pub struct Setup {
    /// The list that its rows scroll in, which other parts of the view may follow too.
    pub scroller: Entity<ScrollerState>,
    pub look: Look,
    /// The MCP startup notices that the user hid.
    pub muted_notices: MutedNotices,
    pub uses: &'static Uses,
    /// Who hears what the user asks of an image.
    pub images: Sends<ImageAsk>,
    /// Where the keys go as find closes, which is the composer.
    pub home: FocusHandle,
    pub on_read: OnRead,
}

/// The open thread, its rows and what is open in them.
pub struct Conversation {
    uses: &'static Uses,
    look: Look,
    asks: Sends<Ask>,
    /// What the user does in its rows comes back to it.
    row_asks: Sends<RowAsk>,
    queue_asks: Sends<QueueAsk>,
    images: Images,
    home: FocusHandle,
    on_read: OnRead,
    /// The thread it is of. What the server sends of any other is not for it.
    open: Option<ThreadId>,
    /// Whether it is in the panel beside the thread on screen.
    side: bool,
    /// Whether the thread's provider can rewind a conversation.
    can_rewind: bool,
    /// What the state has of it.
    shown: Shown,
    pub thread: Thread,
    /// Why the thread's stream ended, if it did.
    pub closed: Option<SharedString>,
    /// The language the rows are built in.
    pub locale: Locale,
    /// The thread's folder, which paths in step labels show relative to and
    /// images a step opened are found in.
    folder: Option<SharedString>,
    rows: Rc<[Row]>,
    /// The threads that the rows and the queue name by their titles, and the titles they had.
    named: Vec<(ThreadId, Option<String>)>,
    /// The rows of the server that these titles are of, unless another thread is named since.
    titled: Option<Unique>,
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
    /// No thread yet. Nobody hears what it asks until [`Self::ask_by`].
    pub fn new(setup: Setup, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Setup {
            scroller,
            look,
            muted_notices,
            uses,
            images,
            home,
            on_read,
        } = setup;
        // The scroller tells its observers of every scroll and of rows that
        // no longer fill it, which is the moment to see whether the top is
        // near or older rows are wanted to fill the view.
        cx.observe(&scroller, |this, _, cx| {
            this.load_older_near_top(cx);
            // The jump button shows once the reader scrolls away from the
            // newest row.
            cx.notify();
        })
        .detach();
        // Each notice says where its sign-in is, wherever it was started.
        cx.observe_global::<McpSignIns>(Self::set_rows).detach();
        Self {
            uses,
            look,
            asks: Sends::unheard(),
            row_asks: Sends::new(
                cx.weak_entity(),
                window.window_handle(),
                |ask| ask,
                Self::take_row_ask,
            ),
            queue_asks: Sends::new(
                cx.weak_entity(),
                window.window_handle(),
                |ask| ask,
                Self::take_queue_ask,
            ),
            images: Images {
                asks: images,
                sent: SentImages::default(),
            },
            home,
            on_read,
            open: None,
            side: false,
            can_rewind: true,
            shown: Shown::default(),
            thread: Thread::default(),
            closed: None,
            locale: text::locale(cx),
            folder: None,
            rows: Rc::from([]),
            named: Vec::new(),
            titled: None,
            rail: rail::Rail::default(),
            stale: false,
            scroller,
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

    /// Has `asks` hear what it asks from now on, as another stream brings its thread.
    pub fn ask_by(&mut self, asks: Sends<Ask>) {
        self.asks = asks;
    }

    /// Says whether it is in the panel beside the thread on screen, which is narrow. The
    /// Changes tab shows the turns of the thread on screen, so there it offers no card that
    /// opens them.
    pub fn set_side(&mut self, side: bool) {
        self.side = side;
    }

    pub fn is_side(&self) -> bool {
        self.side
    }

    /// Goes to `thread`, empty until its first snapshot lands.
    pub fn go(&mut self, thread: Option<ThreadId>, cx: &mut Context<Self>) {
        self.queue_show_all = false;
        self.queue_open.clear();
        // Find belongs to the thread it was opened in.
        self.drop_find();
        self.open = thread;
        self.leave_images();
        self.reset(cx);
        // Another thread opens at its newest row, wherever the reader was in
        // the one before.
        self.scroller
            .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
    }

    /// Forgets what the thread held and what was open in it. After a reconnect
    /// the server sends a new snapshot, and until then the old conversation may
    /// be out of date.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.scroller.read(cx).cancel_drag();
        self.forget();
        self.retry_images();
        self.set_rows(cx);
    }

    /// Takes in what the server sent of the thread. A snapshot shows at once, and the rows of
    /// anything else are read with [`Self::flush_rows`], once for all that came together.
    pub fn apply(&mut self, item: ThreadStreamItem, cx: &mut Context<Self>) {
        let snapshot = matches!(item, ThreadStreamItem::Snapshot { .. });
        self.thread.apply(item);
        if snapshot {
            // It drops a page still on its way, so none would go on to a
            // question picked on the rail.
            self.stay_here(cx);
            self.set_rows(cx);
        } else {
            self.stale = true;
            cx.notify();
        }
    }

    /// Reads the rows where the thread has changed since.
    pub fn flush_rows(&mut self, cx: &mut Context<Self>) {
        if self.stale {
            self.set_rows(cx);
        }
    }

    /// Ends with why, as the server ended the stream of the thread.
    pub fn close(&mut self, reason: String, cx: &mut Context<Self>) {
        self.closed = Some(reason.into());
        cx.notify();
    }

    /// Reads the rows from the thread and what is there beside it, and asks for
    /// the images they newly show.
    pub fn set_rows(&mut self, cx: &mut Context<Self>) {
        self.settle_sent(cx);
        self.context = self.thread.context_usage();
        self.read(cx);
        self.read_named();
        self.load_images(cx);
        (self.on_read)(&self.rows, cx);
        self.refresh_find(cx);
        cx.notify();
    }

    /// The threads that it names by their titles, which are not in its own thread's items. None
    /// while it has the titles that they had in `rows`, the server's rows as they are now.
    pub fn named_threads(&self, rows: Unique) -> impl Iterator<Item = &ThreadId> {
        let named = self.named.iter().filter(move |_| self.titled != Some(rows));
        named.map(|(thread, _)| thread)
    }

    /// Takes the titles that the threads of [`Self::named_threads`] have in `rows`, in their
    /// order, and is drawn again where one is another.
    pub fn titles_are(
        &mut self,
        titles: Vec<Option<String>>,
        rows: Unique,
        cx: &mut Context<Self>,
    ) {
        self.titled = Some(rows);
        for ((_, before), title) in self.named.iter_mut().zip(titles) {
            if *before != title {
                *before = title;
                cx.notify();
            }
        }
    }

    /// Takes note of the threads that are named now.
    fn read_named(&mut self) {
        let mut named = rows::named_threads(&self.rows, &self.thread.queued_messages());
        self.named.retain(|(thread, _)| named.remove(thread));
        if !named.is_empty() {
            self.titled = None;
            let named = named.into_iter().map(|thread| (thread, None));
            self.named.extend(named);
        }
    }

    /// Shows its text in `locale`, rebuilding what was built in another.
    pub fn relocalize(&mut self, locale: Locale, window: &mut Window, cx: &mut Context<Self>) {
        self.locale = locale;
        self.relocalize_find(locale, window, cx);
        self.set_rows(cx);
    }

    /// Goes on with whether the thread's provider can rewind, as the server says.
    pub fn set_can_rewind(&mut self, can_rewind: bool, cx: &mut Context<Self>) {
        if self.can_rewind != can_rewind {
            self.can_rewind = can_rewind;
            self.set_rows(cx);
        }
    }

    /// The least room at each side of the rows. A side chat and a subagent's tab are narrow,
    /// and have less.
    pub fn gutter(&self) -> Rems {
        if self.side { rems(0.75) } else { rows::GUTTER }
    }

    /// Closes find and gives the keys back.
    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drop_find() {
            self.home.focus(window, cx);
            cx.notify();
        }
    }

    pub fn images(&self) -> &Images {
        &self.images
    }

    /// Forgets the thread and what was open in it. The rows stay until they
    /// are read again.
    fn forget(&mut self) {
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

    /// Sets the thread's folder.
    pub fn set_folder(&mut self, folder: Option<SharedString>, cx: &mut Context<Self>) {
        if self.folder != folder {
            self.folder = folder;
            self.set_rows(cx);
        }
    }

    /// Sets the notices the user hid.
    pub fn set_muted_notices(&mut self, muted: &MutedNotices, cx: &mut Context<Self>) {
        if self.muted_notices != *muted {
            self.muted_notices = muted.clone();
            self.set_rows(cx);
        }
    }

    pub fn look(&self) -> Look {
        self.look
    }

    /// Goes on with what the user chose.
    pub fn set_look(&mut self, look: Look, cx: &mut Context<Self>) {
        let before = std::mem::replace(&mut self.look, look);
        if (before.width, before.text_size) != (look.width, look.text_size) {
            // The rows wrap anew at another width or text size.
            self.scroller
                .update(cx, |scroller, cx| scroller.remeasure(cx));
        }
        if before != look {
            cx.notify();
        }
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
    fn begin_retry(&mut self, run: RunId) -> bool {
        if self.retrying.is_some() {
            return false;
        }
        self.retrying = Some(run);
        true
    }

    /// Has the Retry on a restart's notice offer itself again, where `message`
    /// is what it sent. Tells whether it is.
    pub fn retry_refused(&mut self, message: &MessageId, cx: &mut Context<Self>) -> bool {
        let its = self.retrying.as_ref().map(restart_continuation_message);
        let is_its = its.as_ref() == Some(message);
        if is_its {
            self.retrying = None;
            self.set_rows(cx);
        }
        is_its
    }

    /// Adds a frame of a running command's output.
    pub fn command_output(
        &mut self,
        item: TurnItemId,
        frame: &CommandOutputFrame,
        cx: &mut Context<Self>,
    ) {
        self.live_output.apply(item, frame);
        self.set_rows(cx);
    }

    /// Keeps an item fetched whole, and shows its details.
    pub fn fetched(&mut self, item: TurnItem, cx: &mut Context<Self>) {
        self.fetched.insert(item.id.clone(), item);
        self.set_rows(cx);
    }

    /// Whether messages wait in the queue.
    fn has_queued_rows(&self) -> bool {
        self.shown.sending.queued().next().is_some() || !self.thread.queued_messages().is_empty()
    }

    /// Reads the rows from the thread and tells the list which of them
    /// changed.
    fn read(&mut self, cx: &mut App) {
        let (working, queue) = (self.is_working(), self.has_queued_rows());
        self.stale = false;
        let projection = self.thread.projection.as_ref();
        let items = projection.map_or(&[][..], |projection| &projection.visible_turn_items);
        let notices = mcp_sign_in::note_requests(items, cx);
        let rewinds = self.thread.rewind_targets(self.can_rewind);
        let changes =
            (projection.filter(|_| !self.side).map(self.uses.changes)).unwrap_or_default();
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
        let sent = self.shown.sending.shown().map(Sent::as_message);
        entries.extend(sent.map(Entry::Message));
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
                working,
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
                queue,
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
    pub fn older_status(&self, cx: &Context<Self>) -> Option<AnyElement> {
        older::status(
            self.thread.loading_older(),
            self.thread.older_error(),
            &self.row_asks,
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

/// What the view that it shows in draws of it.
pub struct Parts {
    /// How much further right the list alone reaches, under what shows there, so its
    /// scrollbar is at the edge of that.
    pub beside: Pixels,
    /// What is drawn over the rows.
    pub over: Option<AnyElement>,
    /// Draws the page that an attachment holds, this tall until it is measured.
    pub page: DrawPage,
}

impl Conversation {
    /// What gets long answers ready to be read, to go before [`Self::body`], and while there is
    /// none, so the thread that opens next shows without a wait. It draws nothing.
    pub fn prepare_texts(&self) -> AnyElement {
        self.texts.prepare(self.row_context())
    }

    /// What its rows are drawn with now.
    pub fn row_context(&self) -> RowContext {
        RowContext {
            uses: self.uses,
            asks: self.row_asks.clone(),
            images: self.images.clone(),
            folder: self.folder.clone(),
            texts: self.texts.kept(),
            expanded: self.expanded.clone(),
            text_size: self.look.text_size,
            diagrams: self.look.diagrams,
            stopping: self.shown.stopping,
            silence: self.shown.silence.clone(),
            responding: self.shown.responding.clone(),
        }
    }

    /// The conversation, in a list that scrolls, each row centered in its lane,
    /// with the status of older rows over it.
    pub fn body(&self, parts: Parts, cx: &mut Context<Self>) -> AnyElement {
        let Parts { beside, over, page } = parts;
        // The list asks only for rows it was told about, and `read` tells it in
        // the same update that replaces them. The list spans the main area and
        // each row is centered in it.
        let list = rows::list(List {
            rows: self.rows.clone(),
            scroller: self.scroller.clone(),
            heights: self.heights.clone(),
            context: self.row_context(),
            page,
            queue: self.draw_queue(cx),
            find: self.find.as_ref().and_then(|find| find.paint(cx)),
            width: self.look.width,
        })
        .gutter(self.gutter())
        .room_beside(beside)
        .size_full();
        div()
            .relative()
            .size_full()
            .child(div().absolute().inset_0().right(-beside).child(list))
            .children(over)
            .children(self.older_status(cx))
            .into_any_element()
    }

    /// Asks for what the stream left out of the step `item`, as `need` says: the whole item, or
    /// the output of a running command.
    fn fetch_step(&self, item: TurnItemId, need: Need, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        let lacks = match need {
            Need::Nothing => return,
            Need::Fetch => Fetch::Item(thread, item),
            Need::Follow => Fetch::Output(thread, item),
        };
        self.asks.send(Ask::Fetch(lacks), cx);
    }

    /// Opens or closes a finished turn's work.
    pub fn toggle_turn(&mut self, key: &str, cx: &mut Context<Self>) {
        toggle(&mut self.open_turns, key);
        self.set_rows(cx);
        cx.notify();
    }

    /// Opens or closes a group to show each of its steps. Its row changes height
    /// in place.
    pub fn toggle_group(&mut self, group: &str, cx: &mut Context<Self>) {
        toggle(&mut self.open_groups, group);
        self.set_rows(cx);
        cx.notify();
    }
}

fn toggle(open: &mut HashSet<String>, key: &str) {
    if !open.remove(key) {
        open.insert(key.to_owned());
    }
}

impl Conversation {
    /// Opens or closes a step's detail, or a message, in the row `row`, whose
    /// height changes. What the stream left out of a step is fetched the first
    /// time.
    pub fn toggle_step(
        &mut self,
        step: SharedString,
        need: Need,
        row: usize,
        cx: &mut Context<Self>,
    ) {
        let expanded = Rc::make_mut(&mut self.expanded);
        if !expanded.remove(&step) {
            expanded.insert(step.clone());
            let item = TurnItemId(step.to_string());
            if need != Need::Nothing && self.requested.insert(item.clone()) {
                self.fetch_step(item, need, cx);
            }
        }
        self.remeasure_row(row, cx);
        cx.notify();
    }

    /// Keep a short view filled and load earlier rows as the reader
    /// approaches them. Only one request can be outstanding.
    pub fn load_older_near_top(&mut self, cx: &mut Context<Self>) {
        if self.older_to_come()
            && !self.thread.loading_older()
            && self.scroller.read(cx).take_older_request()
        {
            self.load_older(cx);
        }
    }

    /// Asks for the page before the loaded rows, unless one is on its way or
    /// there is none.
    pub fn load_older(&mut self, cx: &mut Context<Self>) {
        if let Some(cursor) = self.thread.request_older() {
            if let Some(thread) = self.open.clone() {
                let page = Fetch::Older(thread, cursor);
                self.asks.send(Ask::Fetch(page), cx);
            }
            cx.notify();
        }
    }

    /// Puts a fetched page before the loaded rows, or shows why it did not load.
    pub fn older_page(
        &mut self,
        cursor: &str,
        result: Result<ThreadHistoryPage, String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(page) => {
                // What showed at the top still shows once older rows land before
                // it, though they bring the prompt that folds its turn or steps
                // that join its group.
                let working = self.is_working();
                let top = work_log::top(&self.entries(), self.work_context(working));
                if self.thread.apply_older(cursor, page) {
                    if !top.is_empty() {
                        let working = self.is_working();
                        let reopen = work_log::keep_showing(
                            &top,
                            &self.entries(),
                            self.work_context(working),
                        );
                        self.open_turns.extend(reopen.turns);
                        self.open_groups.extend(reopen.group);
                    }
                    self.set_rows(cx);
                }
                self.go_on_to_wanted(cx);
                // A page that left the rows as they were tells the list nothing,
                // so the next is asked for here while they still fall short.
                // Rows that changed wait for their layout.
                self.load_older_near_top(cx);
            }
            Err(error) => {
                self.thread.older_failed(cursor, error);
                if self.thread.older_error().is_some() {
                    self.scroller.update(cx, |scroller, cx| {
                        let seeking = scroller.is_seeking();
                        scroller.cancel_drag();
                        // The pages up to where the scrollbar was moved end here,
                        // where why shows, with the retry.
                        if seeking {
                            scroller.scroll_to_item(0, cx);
                        }
                    });
                }
                self.go_on_to_wanted(cx);
                self.refresh_find(cx);
            }
        }
        cx.notify();
    }
}
