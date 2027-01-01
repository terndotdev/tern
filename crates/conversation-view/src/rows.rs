//! The conversation as rows: messages, plans, pages, the steps between them,
//! what each turn changed, the approvals the provider waits on and the
//! queue. [`build`] reads them from the conversation, [`list`] draws them,
//! and [`relayout`] says which of them the list lays out again. The thread
//! view keeps the conversation and what is open, and answers what the rows
//! ask through [`Host`].

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_conversation::user_message::{Attribution, SteerMark};
use tern_conversation::{Author, QueuedMessage};
use tern_protocol::ids::{RunId, RuntimeRequestId, ScheduledTaskId, ThreadId};
use tern_protocol::thread::{ApprovalOption, RuntimeRequestKind};
use tern_ui::scroller::{HeightAt, Scroller, ScrollerState};

use crate::Uses;
use crate::chip_text::ChipText;
use crate::find::{Drawn, FindPaint};
use crate::find_marks::RowMarks;
use crate::images::{Images, SentImageRef};
use crate::steps::Group;
use crate::{
    answers, approvals, changes, chip_text, message_menu, sent_images, steps, turns, user_messages,
};

mod build;
mod images;
mod relayout;
mod texts;

pub use build::{LiveOutput, Source, build};
pub use images::{preload_opened, unfetched};
pub use relayout::{Relayout, relayout};
pub use texts::Texts;

/// The view the rows show in: it answers what each kind of row asks, and it
/// draws the two rows that hold more than their own data.
pub trait Host:
    approvals::Host + changes::Host + chip_text::Host + message_menu::Host + steps::Host + turns::Host
{
    /// The queued messages after the conversation. `view` is this view.
    fn render_queue(&self, view: &Entity<Self>, window: &Window, cx: &App) -> AnyElement;
}

/// One entry of the conversation as the list draws it. Texts are shared
/// strings, so drawing a frame copies none, and a row that did not change is
/// reused as it was.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Message {
        id: SharedString,
        author: Author,
        text: SharedString,
        /// For a user message whose context links show as chips, its text
        /// with them.
        chips: Option<ChipText>,
        streaming: bool,
        /// The names of the files that came with it, less those its chips
        /// stand for.
        attachments: Option<SharedString>,
        /// The images that came with it.
        images: Rc<[SentImageRef]>,
        /// Where a fork from it starts, for a finished answer.
        fork: Option<(ThreadId, RunId)>,
        /// For an answer that did not complete, its status.
        unfinished: Option<&'static str>,
        /// For a user message, the thread that a rewind to before it is of, and the
        /// turn count it goes to.
        rewind: Option<(ThreadId, u64)>,
        /// When it last changed, once it stopped streaming.
        time: Option<SharedString>,
        /// For a user message a schedule sent, its task.
        scheduled_task: Option<ScheduledTaskId>,
        /// For a user message, who sent it when it was not the user.
        attribution: Option<Attribution>,
        /// For a message an agent sent: its thread, the title the message
        /// carries, and whether it is on a linked server.
        sender: Option<(ThreadId, Option<SharedString>, bool)>,
        /// For a message that steered a running turn, its mark, unless the
        /// steer before it already shows one.
        steer: Option<SteerMark>,
        /// For an answer, whether it closes its response, the only answer
        /// that shows its actions and time.
        closing: bool,
    },
    Plan {
        id: SharedString,
        markdown: SharedString,
    },
    /// A page the agent shows.
    Page {
        id: SharedString,
        /// The attachment that holds it.
        attachment: SharedString,
        title: SharedString,
        /// How tall it is until it is measured.
        height: f32,
    },
    /// A finished turn's work, folded under one line that says how long it
    /// took.
    Turn {
        id: SharedString,
        /// Names the turn for whether it is open.
        key: SharedString,
        label: SharedString,
        open: bool,
        /// The last plan it folds, for the card of its question.
        plan: Option<SharedString>,
    },
    /// Steps the agent took between two messages.
    Work(Group),
    /// At the top of the turn under way: how long it has worked, from
    /// `since`.
    Working { since: Option<SharedString> },
    /// An approval the provider waits on, at the end of the conversation,
    /// as upstream's pending approval row.
    Approval {
        id: SharedString,
        request: RuntimeRequestId,
        kind: RuntimeRequestKind,
        /// What it asks to do, such as the command to run.
        prompt: Option<SharedString>,
        /// The name beside `prompt` when the tool is tern's own.
        server: Option<&'static str>,
        reason: Option<SharedString>,
        options: Vec<ApprovalOption>,
        can_respond: bool,
    },
    /// The queued runs and their controls, after the conversation.
    Queue,
    /// What a turn changed in the files, after its last row.
    Changes(Changes),
}

/// What a turn changed in the files, as its card counts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    pub id: SharedString,
    pub turn_count: u64,
    pub files: u64,
    pub additions: u64,
    pub deletions: u64,
}

impl Row {
    /// Identifies the row across updates, as the id of its first item.
    pub fn id(&self) -> &SharedString {
        static WORKING: SharedString = SharedString::new_static("working");
        static QUEUE: SharedString = SharedString::new_static("queued-runs-footer");
        match self {
            Self::Message { id, .. }
            | Self::Plan { id, .. }
            | Self::Page { id, .. }
            | Self::Changes(Changes { id, .. })
            | Self::Approval { id, .. }
            | Self::Turn { id, .. } => id,
            Self::Work(group) => &group.id,
            Self::Working { .. } => &WORKING,
            Self::Queue => &QUEUE,
        }
    }

    /// What the row draws its text from, for a row find searches.
    fn searched(&self) -> Option<Drawn<'_>> {
        match self {
            Self::Message {
                author: Author::User,
                chips,
                ..
            } => Some(chips.as_ref().map_or(Drawn::Typed, Drawn::Chips)),
            Self::Message { text, .. } => Some(Drawn::Markdown(text)),
            Self::Plan { markdown, .. } => Some(Drawn::Markdown(markdown)),
            _ => None,
        }
    }

    /// The room under the row, as upstream's timeline gives each kind: steps sit
    /// close together, and the last before something else keeps `pb-2` under it.
    fn gap(&self, next: Option<&Row>) -> Pixels {
        match self {
            // Upstream's `pb-4` under the user's message and its actions, and
            // `pb-2` under the assistant's.
            Self::Message {
                author: Author::User,
                ..
            } => px(16.),
            Self::Message { .. } => px(8.),
            Self::Plan { .. } | Self::Page { .. } => px(16.),
            Self::Approval { .. } => px(8.),
            Self::Queue => px(0.),
            Self::Changes(_) => px(12.),
            Self::Turn { .. } | Self::Working { .. } => px(6.),
            Self::Work(_) if matches!(next, Some(Self::Work(_))) => px(0.),
            Self::Work(_) => px(8.),
        }
    }
}

/// What the user themselves wrote in `rows`, the oldest first, for the
/// composer to browse: not what a schedule, another thread's agent or
/// another person sent.
pub fn sent_prompts(rows: &[Row]) -> Vec<SharedString> {
    rows.iter()
        .filter_map(|row| match row {
            Row::Message {
                author: Author::User,
                attribution: None,
                scheduled_task: None,
                sender: None,
                text,
                ..
            } if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// The threads of this server that `rows` and the `queued` messages name by their titles:
/// whose agent sent a message, and those in its text.
pub(crate) fn named_threads(rows: &[Row], queued: &[QueuedMessage<'_>]) -> HashSet<ThreadId> {
    let in_rows = rows.iter().flat_map(|row| {
        let (sender, chips) = match row {
            Row::Message { sender, chips, .. } => (sender.as_ref(), chips.as_ref()),
            _ => (None, None),
        };
        let sender = sender.filter(|(_, _, linked)| !linked);
        let sender = sender.map(|(thread, _, _)| thread);
        sender
            .into_iter()
            .chain(chips.into_iter().flat_map(ChipText::threads))
    });
    let in_queue = queued.iter().filter_map(|message| message.sender.as_ref());
    let in_queue = in_queue.filter(|sender| !sender.linked);
    let in_queue = in_queue.map(|sender| sender.thread);
    in_rows.chain(in_queue).cloned().collect()
}

/// The least room at each side of the conversation's rows and the composer,
/// which the message rail's marks stand in while the pane is narrow.
pub const GUTTER: Rems = rems(1.5);

/// Draws the page that the attachment of this id holds, this tall until it is measured.
pub type DrawPage = Box<dyn Fn(&SharedString, f32, &App) -> AnyElement>;

/// What the list of rows draws.
pub struct List {
    pub rows: Rc<[Row]>,
    /// The list's state, which knows how many `rows` there are.
    pub scroller: Entity<ScrollerState>,
    /// The steps and messages opened, by their ids.
    pub expanded: Rc<HashSet<SharedString>>,
    /// How tall each user message's text is, unfolded, by row.
    pub heights: Rc<RefCell<HashMap<SharedString, f32>>>,
    /// The images the messages carry, as fetched.
    pub images: Images,
    /// The text size the user chose, in pixels.
    pub text_size: f32,
    /// Whether a Mermaid fence shows as its diagram before its code.
    pub diagrams: bool,
    pub uses: &'static Uses,
    pub page: DrawPage,
    /// What find marks, while it has a query.
    pub find: Option<Rc<FindPaint>>,
    /// The widest a row grows, or `None` for the whole width.
    pub width: Option<Pixels>,
}

/// The conversation's rows in a list that scrolls, each centered in its
/// lane, with the kit's scrollbar at the edge. `view` is the view they show
/// in.
pub fn list<V: Host>(list: List, view: WeakEntity<V>) -> Scroller {
    let List {
        rows,
        scroller,
        expanded,
        heights,
        images,
        text_size,
        diagrams,
        uses,
        page,
        find,
        width,
    } = list;
    let state = scroller.clone();
    let estimates = rows.clone();
    let open = expanded.clone();
    let texts = rows.clone();
    // Find marks a row, and scrolls to its selected match, as it is laid out.
    let finds = find.is_some();
    Scroller::new("conversation", scroller, move |index, window, cx| {
        // The selected match scrolls into its row once the list has
        // brought the row into view.
        let positioning = state.read(cx).is_positioning();
        let available = state.read(cx).row_width();
        if let Row::Message {
            author: Author::User,
            id,
            text,
            chips: None,
            ..
        } = &rows[index]
            && !heights.borrow().contains_key(id)
            && !text.is_empty()
        {
            let lane = width.map_or(available, |max| available.min(max));
            let h = user_messages::body_height(text, lane, uses, window, cx);
            heights.borrow_mut().insert(id.clone(), h);
        }
        let marks = find
            .as_ref()
            .zip(rows[index].searched())
            .and_then(|(find, drawn)| find.marks(rows[index].id(), drawn, positioning, window, cx));
        let draw = RowDraw {
            expanded: &expanded,
            heights: &heights,
            view: &view,
            images: &images,
            text_size,
            diagrams,
            uses,
            page: &page,
        };
        in_lane(
            render_row(index, &rows[index], &draw, marks.as_ref(), window, cx),
            width,
        )
        .pb(rows[index].gap(rows.get(index + 1)))
        .into_any_element()
    })
    .estimate_heights(move |index| estimate_height(&estimates[index], width, &open))
    .ready_ahead(move |index| !finds && is_long(&texts[index]))
}

/// How long an answer or a plan is, in bytes, whose layout alone takes a good
/// part of a frame.
const LONG: usize = 1024;

/// Whether `row` is a long text that keeps its layout ([`Texts`]). One that
/// still streams in is laid out anew with every word.
fn is_long(row: &Row) -> bool {
    match row {
        Row::Message {
            author: Author::Assistant,
            streaming: false,
            text,
            ..
        }
        | Row::Plan { markdown: text, .. } => text.len() > LONG,
        _ => false,
    }
}

// The drag needs relative distances, not a second layout of the transcript.
// Count wrapped lines in approximate Latin character widths. A three-byte
// CJK character occupies about twice the space of a Latin character. The text
// is read once, and its lines are wrapped anew at each width.
fn estimate_height(row: &Row, lane: Option<Pixels>, expanded: &HashSet<SharedString>) -> HeightAt {
    let (text, user, can_fold) = match row {
        Row::Message {
            text,
            author: Author::User,
            id,
            attribution,
            scheduled_task,
            ..
        } => {
            if tern_conversation::user_message::fold(*attribution, scheduled_task.is_some(), text)
                .is_some()
            {
                if !expanded.contains(id) {
                    return Box::new(|_| px(90.));
                }
                (text, true, false)
            } else {
                (
                    text,
                    true,
                    expanded.is_empty() || !expanded.contains(format!("full-{id}").as_str()),
                )
            }
        }
        Row::Message { text, .. } => (text, false, false),
        Row::Plan { markdown, .. } => (markdown, false, false),
        Row::Page { height, .. } => {
            let height = px(*height);
            return Box::new(move |_| height);
        }
        _ => return Box::new(|_| px(60.)),
    };
    let cells: Box<[usize]> = text
        .lines()
        .map(|line| (line.len() + line.chars().count()) / 2)
        .collect();
    Box::new(move |available| {
        let width = lane.map_or(available, |max| max.min(available));
        let columns = (f32::from(width) * if user { 0.8 } else { 1. } / 7.5).max(1.) as usize;
        let lines = cells
            .iter()
            .map(|cells| cells.div_ceil(columns).max(1))
            .sum::<usize>();
        if can_fold && lines >= 16 {
            return px(280.);
        }
        px(23. * lines as f32 + if user { 76. } else { 48. })
    })
}

/// `content` centered in a column at most `width` wide, as upstream's chat
/// lane, so lines stay short enough to read on a wide window.
pub fn in_lane(content: impl IntoElement, width: Option<Pixels>) -> Div {
    h_flex().w_full().justify_center().child(
        div()
            .w_full()
            .min_w_0()
            .when_some(width, |this, width| this.max_w(width))
            .child(content),
    )
}

/// Shared state each row reads while drawing.
struct RowDraw<'a, V> {
    expanded: &'a HashSet<SharedString>,
    heights: &'a Rc<RefCell<HashMap<SharedString, f32>>>,
    view: &'a WeakEntity<V>,
    images: &'a Images,
    text_size: f32,
    diagrams: bool,
    uses: &'static Uses,
    page: &'a DrawPage,
}

fn render_row<V: Host>(
    index: usize,
    row: &Row,
    draw: &RowDraw<'_, V>,
    marks: Option<&RowMarks>,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let RowDraw {
        expanded,
        heights,
        view,
        images,
        text_size,
        diagrams,
        uses,
        page,
    } = *draw;
    match row {
        Row::Queue => view
            .upgrade()
            .map(|view| view.read(cx).render_queue(&view, window, cx))
            .unwrap_or_else(|| div().into_any_element()),
        Row::Page {
            attachment, height, ..
        } => page(attachment, *height, cx),
        Row::Message {
            id,
            author,
            text,
            chips,
            streaming,
            attachments,
            images: sent,
            fork,
            unfinished,
            rewind,
            time,
            scheduled_task,
            attribution,
            sender,
            steer,
            closing,
        } => {
            let target = message_menu::MessageTarget {
                author: *author,
                text: text.clone(),
                fork: fork.clone(),
                rewind: rewind.clone(),
            };
            let message = match author {
                // The user's words are shown as typed, not read as Markdown.
                Author::User => user_messages::message(
                    user_messages::UserMessage {
                        index,
                        id,
                        text,
                        streaming: *streaming,
                        attachments,
                        rewind,
                        time,
                        scheduled_task: scheduled_task.as_ref(),
                        attribution: *attribution,
                        sender,
                        steer: *steer,
                        chips: chips.as_ref().map(|chips| {
                            Box::new(move |cx: &App| {
                                let chips = chip_text::Chips {
                                    id,
                                    text: chips,
                                    sent,
                                    images,
                                    marked: marks.and_then(|marks| marks.text.as_ref()),
                                    uses,
                                };
                                chip_text::chip_text_view(chips, view, cx)
                            }) as Box<dyn FnOnce(&App) -> AnyElement>
                        }),
                        images: (!sent.is_empty()).then(|| {
                            Box::new(move |has_bubble, cx: &App| {
                                sent_images::sent_images(id, sent, images, has_bubble, cx)
                            })
                                as Box<dyn FnOnce(bool, &App) -> AnyElement>
                        }),
                        text_size,
                        uses,
                    },
                    expanded,
                    heights,
                    view,
                    marks,
                    cx,
                ),
                Author::Assistant => answers::answer(
                    answers::Answer {
                        id,
                        text,
                        streaming: *streaming,
                        fork,
                        unfinished: *unfinished,
                        time,
                        closing: *closing,
                        diagrams,
                        uses,
                    },
                    view,
                    marks,
                    cx,
                ),
            };
            message_menu::with_menu(message, id, target, view)
        }
        Row::Plan { id, markdown: text } => answers::plan(id, text, diagrams, view, marks, cx),
        Row::Changes(changes) => changes::card(changes, view, uses, cx),
        Row::Work(group) => steps::render_group(index, group, expanded, text_size, view, uses, cx),
        Row::Approval {
            request,
            kind,
            prompt,
            server,
            reason,
            options,
            can_respond,
            ..
        } => approvals::approval_row(
            index,
            request,
            *kind,
            prompt.as_ref(),
            *server,
            reason.as_ref(),
            options,
            *can_respond,
            view,
            cx,
        ),
        Row::Turn {
            key, label, open, ..
        } => turns::turn_line(key, label, *open, view, cx),
        Row::Working { since } => turns::working_line(since.as_ref(), view, cx),
    }
}
