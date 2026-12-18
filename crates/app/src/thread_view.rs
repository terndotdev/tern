//! The conversation of the open thread.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::bubble::{Bubble, BubbleVariant};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::message::{Message, MessageContent, MessageFooter};
use gpui_kit::component::text::TextView;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_command_output::{CommandOutput, Pen};
use tern_composer::composer_attachments::Staged;
use tern_composer::drafts::{self, Drafts};
use tern_composer::relocate;
use tern_composer_view::text as composer_text;
use tern_conversation::mcp::{MutedNotices, NoticeState, Notices, sign_in_requests};
use tern_conversation::questions::{self, Draft};
use tern_conversation::timeline::{Detail, Tone, Work, WorkStatus};
use tern_conversation::user_message::{self, Attribution, Fold, SteerMark};
use tern_conversation::work_log::{self, Action};
use tern_conversation::{Author, Thread};
use tern_core::command::{self, Attempt};
use tern_core::outgoing::Outgoing;
use tern_core::timestamps;
use tern_git::changes::{self, TurnChanges};
use tern_l10n::Locale;
use tern_protocol::command::Command;
use tern_protocol::ids::{RunId, RuntimeRequestId, ScheduledTaskId, ThreadId, TurnItemId};
use tern_protocol::mcp::McpSignInStartInput;
use tern_protocol::thread::McpStartupFailure;
use tern_protocol::thread::{
    ApprovalDecision, CommandOutputFrame, PromptSuggestion, RuntimeRequestKind, ThreadHistoryPage,
    ThreadStreamItem, TurnItem, UserInputQuestion,
};

use crate::l10n;
use crate::prefs::{self, ChatWidth, Prefs, TextSize};
use crate::workspace::McpSignIns;
use tern_conversation_view::text::{self as conversation_text, t};
use tern_ui::look::{self, Lucide, Spinner};
use tern_ui::scroller::{Scroller, ScrollerState};
use tern_ui::text;

#[cfg(debug_assertions)]
pub use rows::debug_mcp::{
    PROVIDER_THREAD as DEBUG_MCP_PROVIDER_THREAD, skills as debug_mcp_skills,
};
pub use tern_composer_view::catalog::{CatalogSource, CommandCatalog};
use tern_conversation_view::images;
use tern_conversation_view::{code_block, mermaid, viewer};

/// The key context of the composer's text, which takes the alternate send
/// shortcut before the text field does.
const COMPOSER_CONTEXT: &str = "Composer";
pub const COMPOSER_INPUT_CONTEXT: &str = "Composer > Input";

mod attach;
mod chips;
mod composer;
mod composer_history;
mod composer_menu;
mod find;
mod image_host;
mod limit_recovery;
mod menus;
mod pages;
mod queue;
mod rail;
mod requests;
mod rewind;
mod rows;
mod sending;

/// The parsed text of each answer and plan, by row, with the text it was
/// given.
type Texts = Rc<RefCell<HashMap<SharedString, (SharedString, Entity<base::text::TextViewState>)>>>;

/// One entry of the conversation as the list draws it. Texts are shared
/// strings, so drawing a frame copies none, and a row that did not change is
/// reused as it was.
#[derive(Debug, Clone, PartialEq)]
enum Row {
    Message {
        id: SharedString,
        author: Author,
        text: SharedString,
        /// For a user message whose context links show as chips, its text
        /// with them.
        chips: Option<chips::ChipText>,
        streaming: bool,
        /// The names of the files that came with it, less those its chips
        /// stand for.
        attachments: Option<SharedString>,
        /// The images that came with it.
        images: Rc<[attach::SentImageRef]>,
        /// Where a fork from it starts, for a finished answer.
        fork: Option<(ThreadId, RunId)>,
        /// For an answer that did not complete, its status.
        unfinished: Option<&'static str>,
        /// For a user message, the turn count a rewind to before it goes to.
        rewind: Option<u64>,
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
        kind: tern_protocol::thread::RuntimeRequestKind,
        /// What it asks to do, such as the command to run.
        prompt: Option<SharedString>,
        /// The name beside `prompt` when the tool is tern's own.
        server: Option<&'static str>,
        reason: Option<SharedString>,
        options: Vec<tern_protocol::thread::ApprovalOption>,
        can_respond: bool,
    },
    /// The queued runs and their controls, after the conversation.
    Queue,
    /// What a turn changed in the files, after its last row.
    Changes {
        id: SharedString,
        turn_count: u64,
        files: u64,
        additions: u64,
        deletions: u64,
    },
}

/// Steps between two messages, under one line or as one step.
#[derive(Debug, Clone, PartialEq)]
struct Group {
    /// The first step's id, which names the group for whether it is open.
    id: SharedString,
    steps: Rc<[Step]>,
    shape: GroupShape,
    /// Whether its steps show under its line.
    open: bool,
    /// The images its steps opened, as their paths.
    images: Rc<[SharedString]>,
}

#[derive(Debug, Clone, PartialEq)]
enum GroupShape {
    /// One step, shown as it is.
    Single,
    /// Several steps under one line: "명령 3개 실행함 및 파일 1개 읽음".
    Summary {
        text: SharedString,
        failed: usize,
        /// The one kind of step it holds, for its icon.
        action: Option<Action>,
    },
    /// The steps of the turn under way, under the one it is on.
    Live {
        label: SharedString,
        action: Action,
        running: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct Step {
    id: SharedString,
    label: SharedString,
    /// What kind of step it is, for its icon.
    action: Action,
    /// Whether it failed or was declined.
    failed: bool,
    detail: Option<StepDetail>,
    /// Whether the server holds more to show, fetched when the step opens.
    fetch: bool,
    status: WorkStatus,
    tone: Tone,
    /// The MCP server of a tool call, shown beside its tool.
    server: Option<SharedString>,
    /// For a notice that an MCP server needs the user to sign in.
    sign_in: Option<StepSignIn>,
    /// For a notice that an MCP server failed to start, the server and kind
    /// the user can hide its notices by.
    mute: Option<(SharedString, McpStartupFailure)>,
    /// For the error of a run a usage limit stopped, the run, whose notice
    /// offers to switch Claude accounts while it stays stopped.
    usage_limit: Option<RunId>,
    /// For the latest notice that a server restart cancelled a turn, while
    /// that turn can be continued, the run a retry continues.
    retry: Option<StepRetry>,
}

/// The run a restart notice's Retry continues, and whether a retry of it
/// went out.
#[derive(Debug, Clone, PartialEq)]
struct StepRetry {
    run: RunId,
    pending: bool,
}

/// An MCP server a notice asks the user to sign in to.
#[derive(Debug, Clone, PartialEq)]
struct StepSignIn {
    target: McpSignInStartInput,
    /// ISO 8601, the server's time: when the notice was raised.
    notice_at: Option<String>,
    state: NoticeState,
}

/// What a tool call was given, as the step shows it.
#[derive(Debug, Clone, PartialEq)]
enum StepInput {
    None,
    Text(SharedString),
    /// An object's fields in order.
    Fields(Rc<[(SharedString, SharedString)]>),
}

#[derive(Debug, Clone, PartialEq)]
enum StepDetail {
    Text(SharedString),
    Code(SharedString),
    Command {
        input: SharedString,
        output: Option<CommandText>,
    },
    Diff(SharedString),
    Tool {
        input: StepInput,
        output: Option<SharedString>,
        /// Whether it returned an MCP app, which tern cannot show.
        app: bool,
    },
    Lines(SharedString),
}

impl Row {
    /// Identifies the row across updates, as the id of its first item.
    fn id(&self) -> &SharedString {
        static WORKING: SharedString = SharedString::new_static("working");
        static QUEUE: SharedString = SharedString::new_static("queued-runs-footer");
        match self {
            Self::Message { id, .. }
            | Self::Plan { id, .. }
            | Self::Page { id, .. }
            | Self::Changes { id, .. }
            | Self::Approval { id, .. }
            | Self::Turn { id, .. } => id,
            Self::Work(group) => &group.id,
            Self::Working { .. } => &WORKING,
            Self::Queue => &QUEUE,
        }
    }
}

/// A command's output, styled once when it arrives.
#[derive(Debug, Clone, Default, PartialEq)]
struct CommandText {
    /// The output as the server keeps it, for a finished command. Empty for
    /// streamed output.
    source: SharedString,
    text: SharedString,
    /// Byte lengths of `text` and their styles.
    spans: Rc<[(usize, Pen)]>,
}

impl CommandText {
    fn new(source: SharedString, output: &CommandOutput) -> Self {
        let styled = output.styled();
        Self {
            source,
            text: styled.text.into(),
            spans: styled.spans.into(),
        }
    }

    /// A finished command's output, reusing `old` when it came from the same text.
    fn finished(old: Option<&Self>, source: &str) -> Self {
        match old {
            Some(old) if old.source.as_ref() == source => old.clone(),
            _ => Self::new(source.to_owned().into(), &CommandOutput::finished(source)),
        }
    }
}

/// `text` as a shared string, reusing `old` when it already holds the same text.
fn share(old: Option<&SharedString>, text: &str) -> SharedString {
    match old {
        Some(old) if old.as_ref() == text => old.clone(),
        _ => SharedString::from(text.to_owned()),
    }
}

pub struct ThreadView {
    /// The thread on screen. Stream items of any other thread are stale.
    open: Option<ThreadId>,
    /// Whether the view shows a side chat in the panel, which cannot start
    /// side chats of its own.
    side_pane: bool,
    /// Whether the server forks side chats, `None` until its config
    /// arrives.
    side_chat_support: Option<bool>,
    /// Where the composer and what shows above it were last drawn, in
    /// window coordinates, for the floating player to keep clear of.
    composer_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    /// Whether the composer last drew the pointer as a hand, over a web
    /// link with ⌘ held, so a move on or off one redraws it.
    composer_link_hover: Rc<std::cell::Cell<bool>>,
    /// With no thread open, the project a new thread would start in.
    draft: Option<SharedString>,
    thread: Thread,
    /// Why the thread's stream ended, if it did.
    closed: Option<SharedString>,
    rows: Rc<[Row]>,
    /// Whether stream items changed the thread since the rows were built.
    /// Items that arrive together rebuild them once, in `flush_rows`.
    rows_stale: bool,
    /// How full the model's context is, read from the thread with its rows,
    /// as reading it walks the whole conversation.
    context: Option<tern_conversation::context::ContextUsage>,
    /// The steps opened to show their detail.
    expanded: Rc<HashSet<SharedString>>,
    /// The finished turns opened to show their work, by turn key.
    open_turns: HashSet<String>,
    /// The groups of steps opened to show each step, by their first step.
    open_groups: HashSet<String>,
    /// The thread's folder, which paths in step labels show relative to and
    /// images a step opened are found in.
    folder: Option<SharedString>,
    /// Redraws the working time each second while a run is under way.
    clock: Option<Task<()>>,
    /// What the list measured as it drew, for the message rail.
    measures: rail::Measures,
    /// How tall each user message's text is, unfolded, by row: a long one
    /// folds.
    message_heights: Rc<RefCell<HashMap<SharedString, f32>>>,
    /// The parsed text of each answer and plan in the rows, by row, with the
    /// text it was given. A text view parses a long text off the main thread
    /// and draws nothing until it is done, and one made as its row is drawn
    /// is dropped once the row leaves the list. A long answer that came back
    /// into view measured a few pixels tall and grew a frame later, so the
    /// rows below it jumped. Kept here, each is parsed once, as its row
    /// arrives.
    texts: Texts,
    /// The rail's tick under the pointer, whose prompt shows beside it.
    rail_hover: Option<usize>,
    /// Turn items fetched whole, and those asked for.
    fetched: HashMap<TurnItemId, TurnItem>,
    requested: HashSet<TurnItemId>,
    /// The output of running commands opened to show it, as it streams.
    live_output: HashMap<TurnItemId, (CommandOutput, CommandText)>,
    scroller: Entity<ScrollerState>,
    composer: Entity<TextareaState>,
    composer_history: Option<composer_history::History>,
    /// The open thread as the shell has it, for the usage-limit notice.
    shell_thread: Option<tern_protocol::shell::ThreadShell>,
    /// Redraws the usage-limit notice when its reset or resume time comes.
    _limit_tick: Option<Task<()>>,
    /// What the last command that failed was meant to do, and why it failed,
    /// until the next one goes out.
    command_error: Option<(Attempt, SharedString)>,
    /// Why the last attachment was turned away, until the next comes in.
    attach_error: Option<SharedString>,
    /// The queued message the composer holds for editing.
    queued_edit: Option<queue::QueuedEdit>,
    /// Whether a long queue shows all its messages.
    queue_show_all: bool,
    /// The folded queued messages the user opened, by the run they start.
    queue_open: HashSet<RunId>,
    /// What became of an edit whose message left the queue.
    queue_notice: Option<SharedString>,
    /// Images and files to send with the next message.
    attachments: attach::Attachments,
    /// The drafts of the threads, and new threads, not on screen.
    drafts: Drafts<Place, Staged<attach::Preview>>,
    /// The images sent messages carry, as fetched.
    sent_images: attach::SentImages,
    /// The pages agents show in the conversation.
    pages: pages::Pages,
    /// The messages sent that the server has not echoed yet, of any thread.
    outbox: tern_conversation::outbox::Outbox<sending::Restore>,
    /// The new thread the draft on screen sent its first message to.
    launching: Option<ThreadId>,
    /// The files attached to the answers of questions not on screen, by
    /// request and question id. The question on screen has the composer's.
    question_attachments: HashMap<(RuntimeRequestId, String), Vec<Staged<attach::Preview>>>,
    /// Where the composer's draft belongs.
    place: Option<Place>,
    /// The provider's guess at the next prompt for the open thread.
    suggestion: Option<PromptSuggestion>,
    /// The run whose suggestion the user put away.
    dismissed_suggestion: Option<RunId>,
    /// The composer's placeholder as last set: the suggested prompt while
    /// one is offered, or the usual line.
    placeholder: SharedString,
    /// Whether the thread's provider can rewind a conversation.
    rewind_supported: bool,
    /// Text to put in the composer at the next render, which has the window
    /// setting it needs.
    restore: Option<String>,
    /// Approvals answered and not yet resolved. Their buttons stay disabled,
    /// so a second click does not send a second answer.
    responding: HashSet<RuntimeRequestId>,
    /// Whether a stop went out and the run has not ended yet.
    stopping: bool,
    /// The run a retry went out for, until its notice no longer offers one
    /// or the server refuses it.
    retrying: Option<RunId>,
    /// The answers given so far to each pending request's questions, by
    /// question id.
    question_drafts: HashMap<RuntimeRequestId, HashMap<String, Draft>>,
    /// The question shown of each pending request, by index: they go one at
    /// a time, as upstream's.
    question_index: HashMap<RuntimeRequestId, usize>,
    /// The question whose banner is folded to its header line.
    question_folded: Option<(RuntimeRequestId, usize)>,
    /// Moves on after a single choice is picked, as upstream does 200ms on.
    _question_advance: Option<Task<()>>,
    /// The question banner's focus, which a click on it takes from the
    /// composer so the digit keys pick its options.
    question_focus: FocusHandle,
    _composer_events: Subscription,
    /// Loads older rows when the user scrolls near the top.
    _scrolling: Subscription,
    /// The language the rows were built in.
    locale: Locale,
    /// The chat width and text size the rows were measured at.
    column: (ChatWidth, TextSize),
    /// The MCP startup notices the user hid, which the rows leave out.
    muted_notices: MutedNotices,
    /// Remeasures the rows when the column changes, and rebuilds them when
    /// the hidden notices do.
    _prefs: Subscription,
    /// Draws the composer's mode and model controls, which the workspace
    /// keeps.
    composer_controls: Option<ComposerControls>,
    /// Reads the provider's commands for the `/` menu.
    command_catalog: Option<CatalogSource>,
    /// The `@` and `/` menu over the composer.
    mention_menu: composer_menu::MenuState,
    /// Redraws the MCP notices when a sign-in moves on.
    _mcp_sign_ins: Subscription,
    /// The image viewer open over the window, with the focus to give back
    /// when it closes.
    viewer: Option<(
        Entity<viewer::ImageViewer<ThreadView>>,
        Subscription,
        Option<FocusHandle>,
    )>,
    /// Find, while it is open over the conversation.
    find: Option<find::Find>,
    /// The right-click menu open over the conversation, where it opened.
    menu: Option<(
        Entity<gpui_kit::component::menu::PopupMenu>,
        Point<Pixels>,
        Subscription,
    )>,
}

/// The widest the conversation and the composer grow, as the chat width
/// setting says, or `None` for the whole width.
pub(crate) fn column_width(cx: &App) -> Option<Pixels> {
    let prefs = prefs::get(cx);
    prefs.chat_width.max_width(prefs.text_size).map(px)
}

/// `content` centered in a column at most `width` wide, as upstream's chat
/// lane, so lines stay short enough to read on a wide window, and in from
/// each side by the message rail's room, which every thread keeps, so the
/// column is as wide in a thread with a rail as in one without.
pub(crate) fn in_lane(content: impl IntoElement, width: Option<Pixels>) -> Div {
    h_flex()
        .w_full()
        .px(px(tern_conversation::message_rail::LANE_INSET))
        .justify_center()
        .child(
            div()
                .w_full()
                .min_w_0()
                .when_some(width, |this, width| this.max_w(width))
                .child(content),
        )
}

/// Draws the composer's controls that the workspace keeps.
pub type ComposerControls = Rc<dyn Fn(&mut App) -> ComposerParts>;

/// The controls the workspace draws in the composer, each missing when
/// there is no thread or new thread to set it for.
#[derive(Default)]
pub struct ComposerParts {
    /// The permission mode, on the left.
    pub mode: Option<AnyElement>,
    /// The model and its effort, on the right.
    pub model: Option<AnyElement>,
    /// Why the provider the composer sends to cannot run, above the card.
    pub notice: Option<AnyElement>,
}

/// Where a draft belongs: a thread, or the new thread a project is about to
/// start.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Place {
    Thread(ThreadId),
    New(SharedString),
}

/// A `/side` question on its way to a new side chat, with what the composer
/// held, to give back should it not get there.
#[derive(Clone)]
pub struct SideChatDraft {
    /// Where it was typed.
    place: Place,
    /// The whole message, `/side` included.
    typed: String,
    /// What followed `/side`, as typed.
    question: String,
    /// The attachments the composer held.
    items: Vec<Staged<attach::Preview>>,
    /// The text and attachments that go, or `None` for `/side` alone, which
    /// opens the side chat empty.
    message: Option<(String, Vec<Outgoing>)>,
}

/// What the view asks of the workspace.
pub enum ThreadViewEvent {
    /// A command for the backend to send.
    Dispatch(Command),
    /// A message to send with attachments, stored first, after the
    /// commands that go before it, such as declining the approvals it
    /// redirects.
    Send(Command, Vec<Outgoing>, Vec<Command>),
    /// The first message of a new thread, with the ids the thread and the
    /// message go by.
    StartThread(
        String,
        Vec<Outgoing>,
        ThreadId,
        tern_protocol::ids::MessageId,
    ),
    /// Answers to questions, with the files attached to each answer by
    /// question id, stored first.
    Answer(Command, Vec<(String, Vec<Outgoing>)>),
    /// A stored attachment whose bytes to fetch, to show a sent image.
    LoadAttachment(String),
    /// A stored file a message carries, by its id and name, to open in the
    /// file panel.
    OpenAttachment(String, String),
    /// A turn item to fetch whole, for what the stream left out.
    FetchItem(ThreadId, TurnItemId),
    /// A running command whose output to stream.
    FollowOutput(ThreadId, TurnItemId),
    /// A new thread to fork from a thread at the end of a run.
    Fork(ThreadId, RunId),
    /// A side chat to start beside the thread, with the question `/side`
    /// asked, to send it first.
    SideChat(ThreadId, SideChatDraft),
    /// A code block's shell command to run in a terminal of the thread on
    /// screen.
    RunInTerminal(String),
    /// The page of a thread's conversation before a cursor, to fetch.
    LoadOlder(ThreadId, String),
    /// The changes of a turn, by its turn count, to show beside the
    /// conversation.
    ShowChanges(u64),
    /// The context usage shown in the thread panel changed.
    ContextUsageChanged,
    /// The files of the folder on screen that match a query, for the `@`
    /// menu.
    SearchFiles(String),
    /// An agent's MCP server to sign in to, from the notice that asked,
    /// with when the notice was raised.
    McpSignIn(McpSignInStartInput, Option<String>),
}

/// What opening a step asks of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Need {
    Nothing,
    /// The item whole, for what the stream left out.
    Fetch,
    /// The output of the running command, as it streams.
    Follow,
}

impl EventEmitter<ThreadViewEvent> for ThreadView {}

/// Binds the keys of the conversation's own screens, such as the image
/// viewer.
pub fn init(cx: &mut App) {
    viewer::init(cx);
    tern_preview_view::frame::viewer::init(cx);
}

impl ThreadView {
    pub(super) fn subagents(&self) -> &[tern_protocol::thread::Subagent] {
        self.thread
            .projection
            .as_ref()
            .map_or(&[], |projection| projection.subagents.as_slice())
    }

    /// Puts the caret in the composer.
    pub fn focus_composer(&self, window: &mut Window, cx: &mut App) {
        self.composer.focus_handle(cx).focus(window, cx);
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let locale = text::locale(cx);
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 10)
                .submit_on_enter(true)
                .placeholder(composer_text::text(locale).composer_placeholder)
        });
        // Enter sends and Shift+Enter adds a line, as in other chat clients.
        let composer_events =
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event, window, cx| match event {
                    InputEvent::PressEnter {
                        shift: false,
                        secondary,
                    } => {
                        // The input component also submits on the platform's
                        // secondary Enter (Cmd+Enter on macOS, Ctrl+Enter on
                        // Linux). Once Alternate Send moves off that chord,
                        // ignore the input fallback. Other commands get the
                        // key first.
                        if !secondary
                            || crate::keymap::keys_for("composer.sendAlternate", cx)
                                == tern_shortcuts_view::keybindings::Keys::parse(
                                    crate::keymap::primary_key!("enter"),
                                )
                        {
                            this.send(window, cx);
                        }
                    }
                    // An attachment follows its chip, and the send button
                    // whether there is anything to send.
                    InputEvent::Change => {
                        if let Some(history) = &mut this.composer_history {
                            history.edited = true;
                        }
                        let text = this.composer.read(cx).value();
                        this.attachments.reconcile(&text);
                        // While a question waits, what is typed is its answer.
                        this.type_answer(&text, cx);
                        cx.notify();
                    }
                    _ => {}
                },
            );
        let scroller = cx.new(|cx| ScrollerState::new(0, cx));
        // The scroller tells its observers of every scroll and of rows that
        // no longer fill it, which is the moment to see whether the top is
        // near or older rows are wanted to fill the view.
        let scrolling = cx.observe(&scroller, |this, _, cx| {
            this.load_older_near_top(cx);
            // The message rail lights the turns that scrolled into view.
            cx.notify();
        });
        let column_of = |prefs: Prefs| (prefs.chat_width, prefs.text_size);
        let prefs_changes = cx.observe_global::<Prefs>(move |this: &mut Self, cx| {
            let prefs = prefs::get(cx);
            if prefs.muted_mcp_notices != this.muted_notices {
                this.muted_notices = prefs.muted_mcp_notices.clone();
                this.set_rows(cx);
                cx.notify();
            }
            let column = column_of(prefs);
            if column != this.column {
                this.column = column;
                // The rows wrap anew at another width or text size.
                this.scroller
                    .update(cx, |scroller, cx| scroller.remeasure(cx));
                cx.notify();
            }
        });
        // Each notice says where its sign-in is, wherever it was started.
        let mcp_sign_ins = cx.observe_global::<McpSignIns>(|this: &mut Self, cx| {
            this.set_rows(cx);
            cx.notify();
        });
        Self {
            open: None,
            side_pane: false,
            side_chat_support: None,
            composer_bounds: Rc::default(),
            composer_link_hover: Rc::default(),
            draft: None,
            drafts: Drafts::default(),
            place: None,
            suggestion: None,
            dismissed_suggestion: None,
            placeholder: composer_text::text(locale).composer_placeholder.into(),
            rewind_supported: true,
            restore: None,
            thread: Thread::default(),
            closed: None,
            rows: Rc::from([]),
            rows_stale: false,
            context: None,
            expanded: Rc::default(),
            open_turns: HashSet::new(),
            open_groups: HashSet::new(),
            folder: None,
            clock: None,
            measures: Rc::default(),
            message_heights: Rc::default(),
            texts: Rc::default(),
            rail_hover: None,
            fetched: HashMap::new(),
            requested: HashSet::new(),
            live_output: HashMap::new(),
            scroller,
            composer,
            composer_history: None,
            shell_thread: None,
            _limit_tick: None,
            command_error: None,
            attach_error: None,
            queued_edit: None,
            queue_show_all: false,
            queue_open: HashSet::new(),
            queue_notice: None,
            attachments: attach::Attachments::default(),
            sent_images: attach::SentImages::default(),
            pages: pages::Pages::default(),
            outbox: Default::default(),
            launching: None,
            question_attachments: HashMap::new(),
            responding: HashSet::new(),
            stopping: false,
            retrying: None,
            question_drafts: HashMap::new(),
            question_index: HashMap::new(),
            question_folded: None,
            _question_advance: None,
            question_focus: cx.focus_handle(),
            _composer_events: composer_events,
            _scrolling: scrolling,
            locale,
            column: column_of(prefs::get(cx)),
            muted_notices: prefs::get(cx).muted_mcp_notices,
            _prefs: prefs_changes,
            composer_controls: None,
            command_catalog: None,
            mention_menu: composer_menu::MenuState::default(),
            _mcp_sign_ins: mcp_sign_ins,
            viewer: None,
            find: None,
            menu: None,
        }
    }

    /// Makes the view the side chat pane's, which starts no side chats.
    pub fn set_side_pane(&mut self) {
        self.side_pane = true;
    }

    /// Says whether the server forks side chats, `None` until its config
    /// arrives.
    pub fn set_side_chat_support(&mut self, supported: Option<bool>) {
        self.side_chat_support = supported;
    }

    /// The thread on screen, if any.
    pub fn open_thread(&self) -> Option<&ThreadId> {
        self.open.as_ref()
    }

    /// The conversation on screen, once its stream has caught up.
    pub(super) fn conversation_for(
        &self,
        id: &ThreadId,
    ) -> Option<&tern_protocol::thread::ThreadProjection> {
        if self.open.as_ref() != Some(id) || self.closed.is_some() || !self.thread.synchronized {
            return None;
        }
        self.thread
            .projection
            .as_ref()
            .filter(|p| &p.thread.id == id)
    }

    pub fn set_composer_controls(&mut self, controls: ComposerControls) {
        self.composer_controls = Some(controls);
    }

    /// Shows tern's text in `locale`, rebuilding what was built in another.
    pub fn relocalize(&mut self, locale: Locale, window: &mut Window, cx: &mut Context<Self>) {
        self.locale = locale;
        let strings = composer_text::text(locale);
        self.placeholder = strings.composer_placeholder.into();
        self.composer.update(cx, |composer, cx| {
            composer.set_placeholder(strings.composer_placeholder, window, cx)
        });
        self.relocalize_find(locale, window, cx);
        self.set_rows(cx);
        cx.notify();
    }

    /// Shows an empty conversation whose first message starts a thread in
    /// `project`.
    pub fn start_draft(&mut self, project: SharedString, cx: &mut Context<Self>) {
        self.open(None, cx);
        self.reset_menu();
        self.launching = None;
        self.draft = Some(project);
        self.move_draft(cx);
        cx.notify();
    }

    /// Where the composer was last drawn, in window coordinates.
    #[cfg(test)]
    pub fn composer_bounds(&self) -> Bounds<Pixels> {
        self.composer_bounds.get()
    }

    /// The cell the composer's place is kept in, read as it is laid out.
    pub fn composer_cell(&self) -> Rc<std::cell::Cell<Bounds<Pixels>>> {
        self.composer_bounds.clone()
    }

    /// What the open thread's turns changed, latest first.
    pub fn turn_changes(&self) -> Vec<TurnChanges> {
        self.thread
            .projection
            .as_ref()
            .map(|projection| changes::turns(&projection.checkpoints))
            .unwrap_or_default()
    }

    /// A key that changes each time the agent may have changed the open
    /// thread's files.
    pub fn folder_change_key(&self) -> Option<String> {
        tern_conversation::folder_changes::key(self.thread.projection.as_ref()?)
    }

    /// The provider's own id of the open thread's conversation, once known.
    pub fn provider_session_id(&self) -> Option<String> {
        self.thread.provider_session_id().map(str::to_owned)
    }

    /// Shows why the server refused the last command, `attempt`.
    pub fn command_failed(&mut self, attempt: Attempt, reason: String, cx: &mut Context<Self>) {
        self.command_error = Some((attempt, reason.into()));
        self.stopping = false;
        if self.retrying.take().is_some() {
            self.set_rows(cx);
        }
        // The failed command may be an answer, so let the user answer again,
        // with the files attached to it back in the composer.
        self.responding.clear();
        if let Some(active) = self.active_question()
            && self.attachments.is_empty()
        {
            self.show_question_attachments(&active.request, &active.question.id);
            let typed = self.typed_answer(&active.request, active.index);
            if !typed.is_empty() && self.composer.read(cx).value().is_empty() {
                self.restore = Some(typed);
            }
        }
        cx.notify();
    }

    /// Continues `run`, which a server restart cancelled: the Retry on its
    /// notice. The button spins until the continuation starts or the server
    /// refuses it.
    pub(super) fn retry_restarted_run(&mut self, run: RunId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        if self.retrying.is_some() {
            return;
        }
        self.retrying = Some(run.clone());
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::continue_restarted_run(
            thread, run,
        )));
        self.set_rows(cx);
        cx.notify();
    }

    /// Shows `thread`, empty until its first snapshot lands.
    pub fn open(&mut self, thread: Option<ThreadId>, cx: &mut Context<Self>) {
        if self.open == thread {
            return;
        }
        // An edit under way gives the composer back its draft, which stays
        // with the thread it was typed in.
        self.cancel_queued_edit(cx);
        self.queue_notice = None;
        self.queue_show_all = false;
        self.queue_open.clear();
        // Find belongs to the thread it was opened in.
        self.drop_find();
        self.open = thread;
        self.draft = None;
        self.command_error = None;
        self.suggestion = None;
        self.dismissed_suggestion = None;
        self.reset_menu();
        self.move_draft(cx);
        self.reset(cx);
        // Another thread opens at its newest row, wherever the reader was in
        // the one before.
        self.measures.borrow_mut().forget_rows();
        self.scroller
            .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
    }

    /// Forgets what the thread held. After a reconnect the server sends a new
    /// snapshot, and until then the old conversation may be out of date.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.thread = Thread::default();
        self.closed = None;
        self.responding.clear();
        self.stopping = false;
        self.retrying = None;
        self.question_drafts.clear();
        self.question_index.clear();
        self.question_attachments.clear();
        self.question_folded = None;
        self.expanded = Rc::default();
        self.open_turns.clear();
        self.open_groups.clear();
        self.fetched.clear();
        self.requested.clear();
        self.live_output.clear();
        self.set_rows(cx);
        cx.notify();
    }

    /// The active thread's context usage, if the provider reported it.
    pub(crate) fn context_usage(&self) -> Option<&tern_conversation::context::ContextUsage> {
        self.context.as_ref()
    }

    /// The agent's newest task list in the open thread, for the thread panel.
    pub(crate) fn task_list(&self) -> Option<Vec<tern_protocol::thread::PlanStep>> {
        self.open.as_ref()?;
        self.thread.task_list().map(<[_]>::to_vec)
    }

    pub fn apply(&mut self, thread: &ThreadId, item: ThreadStreamItem, cx: &mut Context<Self>) {
        if self.open.as_ref() != Some(thread) {
            return;
        }
        let _span = crate::perf::span("thread item");
        let snapshot = matches!(item, ThreadStreamItem::Snapshot { .. });
        self.thread.apply(item);
        if !self.thread.is_working() {
            self.stopping = false;
        }
        // What was given for a request that no longer waits is of no more use.
        let pending: HashSet<RuntimeRequestId> = self
            .thread
            .pending_approvals(self.locale)
            .into_iter()
            .map(|approval| approval.request_id.clone())
            .chain(
                self.thread
                    .pending_questions()
                    .into_iter()
                    .map(|pending| pending.request_id.clone()),
            )
            .collect();
        self.responding.retain(|request| pending.contains(request));
        self.question_drafts
            .retain(|request, _| pending.contains(request));
        self.question_index
            .retain(|request, _| pending.contains(request));
        self.question_attachments
            .retain(|(request, _), _| pending.contains(request));
        if snapshot {
            self.set_rows(cx);
            crate::perf::mark_with(|| format!("thread snapshot, {} rows", self.rows.len()));
        } else {
            self.rows_stale = true;
        }
        cx.notify();
    }

    /// Rebuilds the rows after the stream items that arrived together.
    pub fn flush_rows(&mut self, cx: &mut Context<Self>) {
        if self.rows_stale {
            self.set_rows(cx);
        }
    }

    pub fn close(&mut self, thread: &ThreadId, reason: String, cx: &mut Context<Self>) {
        if self.open.as_ref() == Some(thread) {
            self.closed = Some(reason.into());
            cx.notify();
        }
    }

    fn render_placeholder(
        &self,
        icon: Lucide,
        text: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        look::empty_state(icon, text, None, cx).into_any_element()
    }
}

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.composer_history.is_some() && self.active_question().is_some() {
            self.finish_composer_history();
        }
        if let Some(text) = self.restore.take() {
            self.composer.update(cx, |composer, cx| {
                composer.set_value(
                    tern_composer_view::chips::with_mention_chips(text),
                    window,
                    cx,
                )
            });
        }
        self.sync_menu(window, cx);
        self.sync_placeholder(window, cx);
        self.prepare_questions();
        let t = t(cx);
        // A message just sent shows at once, before the thread has loaded
        // or, for a new thread, before it exists.
        let conversation = self.sending_here()
            || (!matches!((&self.open, &self.draft), (None, Some(_)))
                && self.thread.projection.is_some()
                && !self.rows.is_empty());
        let body = if conversation {
            self.render_conversation(cx)
        } else if let (None, Some(project)) = (&self.open, &self.draft) {
            self.render_placeholder(Lucide::MessagesSquare, (t.start_thread_in)(project), cx)
        } else if self.thread.projection.is_none() {
            // The stream's first item is the snapshot, so this lasts a moment.
            match &self.closed {
                Some(_) => self.render_placeholder(Lucide::CircleAlert, t.thread_not_loaded, cx),
                None => div().into_any_element(),
            }
        } else {
            self.render_placeholder(Lucide::MessagesSquare, t.no_messages_yet, cx)
        };

        // The rail notes what it was drawn with, if it is drawn.
        self.measures.borrow_mut().no_rail();
        let rail = conversation.then(|| self.render_rail(cx)).flatten();
        self.tick_while_working(cx);
        let width = column_width(cx);
        v_flex()
            .id("thread-view")
            .group(attach::drop_group())
            .relative()
            .size_full()
            .min_h_0()
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Escape, window, cx| {
                    if this.find_open() {
                        this.close_find(window, cx);
                    } else {
                        cx.propagate();
                    }
                }),
            )
            // Files dropped anywhere on the conversation are attached, as
            // upstream takes them.
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.drop_files(paths, window, cx)
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(body)
                    // The rail is centered on the conversation, between the
                    // top bar and the composer, and capped by its height, so
                    // it follows the composer as it grows with lines typed,
                    // attachments or a banner above it.
                    .children(rail)
                    .children(self.render_find_bar(window, cx))
                    // After the list, so it has laid out its rows.
                    .child(rail::probe(&self.measures, &self.scroller, cx.entity_id())),
            )
            .when_some(self.closed.clone(), |this, reason| {
                this.child(in_lane(
                    div()
                        .flex_none()
                        .px_4()
                        .py_2()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(reason),
                    width,
                ))
            })
            // The conversation's rows sit in the list's 12px gutters and
            // further in by the rail's room, so the composer keeps the same
            // room and its edges line up with theirs.
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .child(in_lane(self.render_composer(window, cx), width)),
            )
            .children(
                self.viewer
                    .as_ref()
                    .map(|(viewer, _, _)| deferred(viewer.clone()).with_priority(viewer::PRIORITY)),
            )
            .children(
                self.pages
                    .viewer()
                    .map(|viewer| deferred(viewer).with_priority(viewer::PRIORITY)),
            )
            .children(self.render_menu())
    }
}
