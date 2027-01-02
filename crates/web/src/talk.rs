//! The conversation on screen, as the page draws it.

use jiff::Timestamp;
use jiff::tz::Offset;
use tern_conversation::facts::Facts;
use tern_conversation::mcp::MutedNotices;
use tern_conversation::reading::{Beside, Reading};
use tern_conversation::timeline::{Entry, Need};
use tern_core::Unique;
use tern_l10n::Locale;
use tern_protocol::ids::{ThreadId, TurnItemId};
use tern_protocol::thread::{CommandOutputFrame, ThreadHistoryPage, ThreadStreamItem, TurnItem};
use tern_state::{OpenTalk, ShownTalk, StreamId, TalkChange};

use crate::wire;

mod rows;
mod steps;

/// How far the clocks of where the page is are from UTC at a time.
pub type OffsetAt = fn(Timestamp) -> Offset;

/// The thread on screen and what of it the page has.
pub struct Talk {
    reading: Reading,
    thread: Option<ThreadId>,
    offset: OffsetAt,
    /// The stream that the state knows its items by.
    stream: Option<StreamId>,
    /// What the state heard of that stream last, and as of which of `reads`.
    told: Facts,
    heard: Option<Unique>,
    /// Whether the server ended the stream of the thread.
    closed: bool,
    shown: ShownTalk,
    /// What the page has.
    head: wire::Talk,
    rows: Vec<wire::TalkRow>,
    /// Another number each time that the rows can be others.
    reads: Unique,
    /// Whether the rows stay as they are until the thread is there again, as after a
    /// connection that came back.
    stays: bool,
    read: Option<Unique>,
}

/// What a step that opened asks of the server.
pub enum Lacks {
    Item(ThreadId, TurnItemId),
    Output(ThreadId, TurnItemId),
}

impl Talk {
    pub fn nothing(locale: Locale, offset: OffsetAt) -> Self {
        Self {
            reading: Reading::new(locale, MutedNotices::default()),
            thread: None,
            offset,
            stream: None,
            told: Facts::none(),
            heard: None,
            closed: false,
            shown: ShownTalk::nothing(),
            head: wire::Talk {
                thread: None,
                blank: Some(wire::Blank::Loading),
                closed: None,
                older: wire::Older::Nothing,
            },
            rows: Vec::new(),
            stays: false,
            reads: Unique::fresh(),
            read: None,
        }
    }

    pub fn thread(&self) -> Option<&ThreadId> {
        self.thread.as_ref()
    }

    pub fn locale(&self) -> Locale {
        self.reading.locale
    }

    /// What the state has of it.
    pub fn shown(&self) -> &ShownTalk {
        &self.shown
    }

    /// Whether the thread is as it is at the server now.
    pub fn is_there(&self) -> bool {
        self.reading.thread.synchronized && !self.closed
    }

    /// Whether the thread is archived or deleted.
    pub fn is_put_away(&self) -> bool {
        let projection = self.reading.thread.projection.as_ref();
        projection.is_some_and(|projection| {
            let thread = &projection.thread;
            thread.archived_at.is_some() || thread.deleted_at.is_some()
        })
    }

    /// Whether the agent waits for the answer to a question.
    pub fn asks(&self) -> bool {
        self.shown.question.is_some()
    }

    /// Goes where the state is, and starts over where the thread is sent anew. Tells whether
    /// that is another thread.
    pub fn follow(&mut self, open: OpenTalk) -> bool {
        let goes = self.thread != open.thread;
        if goes || self.stream != Some(open.stream) {
            self.thread = open.thread;
            self.stream = Some(open.stream);
            self.told = Facts::none();
            self.start_over();
            self.stays = !goes;
        }
        goes
    }

    /// Forgets what the server sent of the thread, which comes again.
    pub fn start_over(&mut self) {
        self.closed = false;
        self.stays = true;
        self.reading.forget();
        self.changed();
    }

    /// Goes on with what the state has of it, and with the `folder` that it works in.
    pub fn show(&mut self, shown: ShownTalk, folder: Option<&str>) {
        if self.shown != shown {
            self.shown = shown;
            self.changed();
        }
        if self.reading.folder.as_deref() != folder {
            self.reading.folder = folder.map(str::to_owned);
            self.changed();
        }
    }

    fn changed(&mut self) {
        self.reads = Unique::fresh();
    }

    fn is_of(&self, thread: &ThreadId) -> bool {
        self.thread.as_ref() == Some(thread)
    }

    /// Takes in what the server streams of `thread`.
    pub fn take(&mut self, thread: &ThreadId, item: ThreadStreamItem) {
        if self.is_of(thread) {
            self.reading.thread.apply(item);
            self.changed();
        }
    }

    /// The server ended the stream of `thread`.
    pub fn close(&mut self, thread: &ThreadId) {
        if self.is_of(thread) {
            self.closed = true;
        }
    }

    pub fn item_came(&mut self, thread: &ThreadId, item: TurnItem) {
        if self.is_of(thread) {
            self.reading.fetched(item);
            self.changed();
        }
    }

    pub fn output_came(&mut self, thread: &ThreadId, item: TurnItemId, frame: &CommandOutputFrame) {
        if self.is_of(thread) {
            self.reading.command_output(item, frame);
            self.changed();
        }
    }

    /// The thread and the cursor of the page before the rows, to fetch now. One that failed is
    /// fetched again, as only the user asks for that.
    pub fn older(&mut self) -> Option<(ThreadId, String)> {
        let thread = self.thread.clone()?;
        let cursor = self.reading.thread.request_older()?;
        Some((thread, cursor))
    }

    pub fn page_came(&mut self, thread: &ThreadId, cursor: &str, page: Option<ThreadHistoryPage>) {
        if !self.is_of(thread) {
            return;
        }
        match page {
            Some(page) => {
                if self.reading.older_page(cursor, page, &self.shown.sending) {
                    self.changed();
                }
            }
            // The page shows words of its own for it.
            None => self.reading.thread.older_failed(cursor, String::new()),
        }
    }

    pub fn fold_turn(&mut self, turn: &str) {
        self.reading.toggle_turn(turn);
        self.changed();
    }

    pub fn fold_steps(&mut self, group: &str) {
        self.reading.toggle_group(group);
        self.changed();
    }

    /// Opens or folds a step, and gives what it lacks to be shown.
    pub fn fold_step(&mut self, step: &str) -> Option<Lacks> {
        let item = TurnItemId(step.to_owned());
        let entries = self.reading.entries();
        let mut steps = entries.iter().flat_map(|entry| match entry {
            Entry::Work(steps) => steps.as_slice(),
            _ => &[],
        });
        let need = steps.find(|work| *work.id == item)?.need();
        let asks = self.reading.toggle(step, need);
        self.changed();
        let thread = self.thread.clone().filter(|_| asks)?;
        match need {
            Need::Nothing => None,
            Need::Fetch => Some(Lacks::Item(thread, item)),
            Need::Follow => Some(Lacks::Output(thread, item)),
        }
    }

    /// What the state has to hear of it, where that is something else than it heard last.
    pub fn tell(&mut self) -> Vec<TalkChange> {
        let Some(stream) = self.stream.filter(|_| self.heard != Some(self.reads)) else {
            return Vec::new();
        };
        self.heard = Some(self.reads);
        let settled = self.shown.sending.settle(&self.reading.thread);
        let echoed: Vec<_> = settled.into_iter().map(|(message, _)| message).collect();
        let context = self.reading.thread.context_usage();
        let facts = Facts::of(&self.reading.thread, context);
        let told = (facts != self.told).then(|| {
            self.told = facts.clone();
            TalkChange::Told { stream, facts }
        });
        let echoed = (!echoed.is_empty()).then_some(TalkChange::Echoed(echoed));
        told.into_iter().chain(echoed).collect()
    }

    /// What the page shows otherwise now.
    pub fn turn(&mut self, time: Timestamp) -> (Option<wire::Talk>, Option<wire::TalkSplice>) {
        let mut splice = None;
        let is_there = self.reading.thread.projection.is_some() || self.closed;
        self.stays &= !is_there;
        if self.read != Some(self.reads) && !self.stays {
            self.read = Some(self.reads);
            let rows = self.read_rows(time);
            splice = tern_sidebar::rows::change(&self.rows, &rows).map(|change| {
                let start = change.old.start;
                wire::TalkSplice {
                    start,
                    removed: change.old.len(),
                    rows: rows[start..start + change.new].to_vec(),
                }
            });
            self.rows = rows;
        }
        let head = self.head_now();
        let another = (self.head != head).then(|| {
            self.head = head.clone();
            head
        });
        (another, splice)
    }

    fn read_rows(&self, time: Timestamp) -> Vec<wire::TalkRow> {
        let nothing_changed = |_: &TurnItemId| false;
        let rows = self.reading.rows(
            self.reading.entries(),
            Beside {
                sending: &self.shown.sending,
                can_rewind: self.shown.can_rewind,
                // The card of what a turn changed comes with the Changes tab.
                changed: &nothing_changed,
            },
        );
        let source = rows::Source {
            reading: &self.reading,
            shown: &self.shown,
            closing: &rows.closing,
            time,
            offset: self.offset,
        };
        let rows = rows.placed.into_iter();
        rows.filter_map(|row| source.row(row)).collect()
    }

    fn head_now(&self) -> wire::Talk {
        let t = tern_conversation::text::text(self.reading.locale);
        let thread = &self.reading.thread;
        let blank = if thread.projection.is_none() && self.rows.is_empty() {
            Some(match self.closed {
                true => wire::Blank::NotLoaded {
                    words: t.thread_not_loaded.to_owned(),
                },
                false => wire::Blank::Loading,
            })
        } else {
            (self.rows.is_empty()).then(|| wire::Blank::NoMessages {
                words: t.no_messages_yet.to_owned(),
            })
        };
        let older = if thread.loading_older() {
            wire::Older::Loading {
                words: t.loading_earlier.to_owned(),
            }
        } else if thread.older_error().is_some() {
            wire::Older::Failed
        } else if thread.has_older() {
            wire::Older::Rows
        } else {
            wire::Older::Nothing
        };
        wire::Talk {
            thread: self.thread.as_ref().map(|thread| thread.0.clone()),
            blank,
            closed: self.closed.then(|| t.thread_not_loaded.to_owned()),
            older,
        }
    }
}
