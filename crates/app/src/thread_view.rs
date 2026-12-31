//! The conversation of the open thread.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_composer::composer_attachments::Staged;
use tern_composer::drafts::{self, Draft};
use tern_composer::queued_edit::QueuedEdit;
use tern_composer_view::held::Held;
use tern_composer_view::{intake, menu, text as composer_text};
use tern_conversation::questions::{self, ActiveQuestion, Answering};
use tern_conversation::width::ChatWidth;
use tern_core::command::{self, Attempt};
use tern_core::outgoing::Outgoing;
use tern_git::changes::{self, TurnChanges};
use tern_l10n::Locale;
use tern_protocol::command::Command;
use tern_protocol::ids::{RunId, RuntimeRequestId, ScheduledTaskId, ThreadId, TurnItemId};
use tern_protocol::mcp::McpSignInStartInput;
use tern_protocol::thread::McpStartupFailure;
use tern_protocol::thread::{
    ApprovalDecision, CommandOutputFrame, PromptSuggestion, ThreadHistoryPage, ThreadStreamItem,
    TurnItem,
};

use crate::prefs::{self, Prefs, TextSize};
use crate::state;
use crate::workspace::McpSignIns;
use tern_connections_view::folder_change;
use tern_conversation_view::text::t;
use tern_preview_view::pages::Pages;
use tern_ui::text;

pub use tern_composer_view::catalog::{CatalogSource, CommandCatalog};
use tern_conversation_view::blank::{self, Blank};
use tern_conversation_view::changes as changes_card;
use tern_conversation_view::conversation::{self, Conversation, finding};
use tern_conversation_view::images;
use tern_conversation_view::question_banner;
use tern_conversation_view::rows::Row;
pub(crate) use tern_conversation_view::rows::{GUTTER, in_lane};
use tern_conversation_view::steps::{self, Need};
use tern_conversation_view::{
    answers, approvals, message_menu, older, turns, user_messages, viewer,
};

pub const COMPOSER_INPUT_CONTEXT: &str = "Composer > Input";

mod attach;
mod composer;
mod composer_history;
mod composer_menu;
mod find;
mod image_host;
mod limit_recovery;
mod menus;
mod pages;
pub(crate) mod perf;
mod queue;
mod requests;
mod rewind;
mod rows;
mod sending;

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
    /// With no thread open, the new thread the first message starts.
    draft: Option<NewThread>,
    /// The thread on screen as its stream builds it, with its rows and what
    /// is open in them.
    conversation: Conversation,
    /// Redraws the working time each second while a run is under way.
    clock: Option<Task<()>>,
    /// The composer's text and files, with the drafts of the threads, and
    /// new threads, not on screen.
    held: Held<Place>,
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
    queued_edit: Option<QueuedEdit<Staged<attach::Preview>>>,
    /// What became of an edit whose message left the queue.
    queue_notice: Option<SharedString>,
    /// The images sent messages carry, as fetched.
    sent_images: attach::SentImages,
    /// The pages agents show in the conversation.
    pages: Pages,
    /// The messages sent that the server has not echoed yet, of any thread.
    outbox: tern_conversation::outbox::Outbox<sending::Restore>,
    /// The new thread the draft on screen sent its first message to.
    launching: Option<ThreadId>,
    /// The provider's guess at the next prompt for the open thread.
    suggestion: Option<PromptSuggestion>,
    /// The run whose suggestion the user put away.
    dismissed_suggestion: Option<RunId>,
    /// The composer's placeholder as last set: the suggested prompt while
    /// one is offered, or the usual line.
    placeholder: SharedString,
    /// Whether the thread's provider can rewind a conversation.
    rewind_supported: bool,
    /// Whether the server starts threads without a project.
    offers_no_project: bool,
    /// Approvals answered and not yet resolved. Their buttons stay disabled,
    /// so a second click does not send a second answer.
    responding: HashSet<RuntimeRequestId>,
    /// Whether a stop went out and the run has not ended yet.
    stopping: bool,
    /// The question shown of the pending requests, and the answers given so
    /// far with the files attached to them.
    answering: Answering<Staged<attach::Preview>>,
    /// Moves on after a single choice is picked, as upstream does 200ms on.
    _question_advance: Option<Task<()>>,
    /// The question banner's focus, which a click on it takes from the
    /// composer so the digit keys pick its options.
    question_focus: FocusHandle,
    _composer_events: Subscription,
    /// Loads older rows when the user scrolls near the top.
    _scrolling: Subscription,
    /// The chat width and text size the rows were measured at.
    column: (ChatWidth, TextSize),
    show_message_rail: bool,
    /// The room of the thread panel's card, pinned right of the view, which
    /// the conversation's list reaches under. The workspace sets it as it
    /// draws, and a change of it draws the view again too.
    pub card_room: Pixels,
    /// How far the pane goes on over the view, as under the window's top bar,
    /// which the message rail's middle counts. The workspace sets it too, and
    /// a change of it changes the view's height.
    pub above: Pixels,
    /// Remeasures the rows when the column changes, and rebuilds them when
    /// the hidden notices do.
    _prefs: Subscription,
    /// Draws the composer's mode and model controls, which the workspace
    /// keeps.
    composer_controls: Option<ComposerControls>,
    /// The `@`, `/` and `$` menu over the composer.
    mention_menu: menu::Menu,
    /// Redraws the MCP notices when a sign-in moves on.
    _mcp_sign_ins: Subscription,
    /// The image viewer open over the window, with the focus to give back
    /// when it closes.
    viewer: Option<(
        Entity<viewer::ImageViewer<ThreadView>>,
        Subscription,
        Option<FocusHandle>,
    )>,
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
    prefs.chat_width.max_width(prefs.text_size.pixels()).map(px)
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

/// Where a draft belongs: a thread, the new thread a project is about to
/// start, or the new subagent a thread is about to start.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Place {
    Thread(ThreadId),
    New(SharedString),
    NewWithoutProject,
    NewSubagent(ThreadId),
}

/// What the composer held for one new thread, on its way to another.
pub struct Carried {
    from: Place,
    draft: Draft<Staged<attach::Preview>>,
}

/// The new thread an empty conversation's first message starts.
#[derive(Debug, Clone, PartialEq, Eq)]
enum NewThread {
    /// A thread in the project of this title.
    InProject(SharedString),
    WithoutProject,
    /// A subagent of `parent`, titled `title`, which the user starts.
    Subagent {
        parent: ThreadId,
        title: SharedString,
    },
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
    /// The first message of a new subagent of the thread, sent with
    /// `command`, whose id names the subagent and the message
    /// (`tern_protocol::command::started_subagent_thread`).
    StartSubagent {
        parent: ThreadId,
        command: tern_protocol::ids::CommandId,
        text: String,
    },
    /// The first message of a new thread, with the ids the thread and the
    /// message go by.
    StartThread(
        String,
        Vec<Outgoing>,
        ThreadId,
        tern_protocol::ids::MessageId,
    ),
    /// The project of the thread on screen, to point at the folder it was
    /// moved to.
    ChangeProjectFolder,
    /// The new thread on screen, without its project.
    StartWithoutProject,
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

impl EventEmitter<ThreadViewEvent> for ThreadView {}

/// Binds the keys of the conversation's own screens, such as the image
/// viewer.
pub fn init(cx: &mut App) {
    viewer::init(cx);
    tern_preview_view::frame::viewer::init(cx);
}

impl ThreadView {
    pub(super) fn subagents(&self) -> &[tern_protocol::thread::Subagent] {
        self.conversation
            .thread
            .projection
            .as_ref()
            .map_or(&[], |projection| projection.subagents.as_slice())
    }

    /// Puts the caret in the composer.
    pub fn focus_composer(&self, window: &mut Window, cx: &mut App) {
        self.held.field.focus_handle(cx).focus(window, cx);
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let locale = text::locale(cx);
        let composer = tern_composer_view::field::new(window, cx);
        let mention_menu = menu::Menu::new(composer.clone());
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
                        this.held.history.text_changed();
                        let text = this.held.field.read(cx).value();
                        this.held.attachments.reconcile(&text);
                        // While a question waits, what is typed is its answer.
                        this.type_answer(&text, cx);
                        cx.notify();
                    }
                    _ => {}
                },
            );
        let conversation = Conversation::new(locale, prefs::get(cx).muted_mcp_notices, cx);
        let pages = Pages::new(conversation.scroller().clone());
        // The scroller tells its observers of every scroll and of rows that
        // no longer fill it, which is the moment to see whether the top is
        // near or older rows are wanted to fill the view.
        let scrolling = cx.observe(conversation.scroller(), |this, _, cx| {
            conversation::load_older_near_top(this, cx);
            this.pages.scrolled(cx);
            // The jump button shows once the reader scrolls away from the
            // newest row.
            cx.notify();
        });
        let column_of = |prefs: Prefs| (prefs.chat_width, prefs.text_size);
        let prefs_changes = cx.observe_global::<Prefs>(move |this: &mut Self, cx| {
            let prefs = prefs::get(cx);
            if this
                .conversation
                .set_muted_notices(&prefs.muted_mcp_notices)
            {
                this.set_rows(cx);
                cx.notify();
            }
            if this.show_message_rail != prefs.show_message_rail {
                this.show_message_rail = prefs.show_message_rail;
                cx.notify();
            }
            let column = column_of(prefs);
            if column != this.column {
                this.column = column;
                // The rows wrap anew at another width or text size.
                this.conversation
                    .scroller()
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
            suggestion: None,
            dismissed_suggestion: None,
            placeholder: composer_text::text(locale).composer_placeholder.into(),
            rewind_supported: true,
            offers_no_project: false,
            conversation,
            clock: None,
            held: Held::new(composer),
            shell_thread: None,
            _limit_tick: None,
            command_error: None,
            attach_error: None,
            queued_edit: None,
            queue_notice: None,
            sent_images: attach::SentImages::default(),
            pages,
            outbox: Default::default(),
            launching: None,
            responding: HashSet::new(),
            stopping: false,
            answering: Answering::default(),
            _question_advance: None,
            question_focus: cx.focus_handle(),
            _composer_events: composer_events,
            _scrolling: scrolling,
            column: column_of(prefs::get(cx)),
            show_message_rail: prefs::get(cx).show_message_rail,
            card_room: px(0.),
            above: px(0.),
            _prefs: prefs_changes,
            composer_controls: None,
            mention_menu,
            _mcp_sign_ins: mcp_sign_ins,
            viewer: None,
            menu: None,
        }
    }

    /// Makes the view the side chat pane's, which starts no side chats.
    pub fn set_side_pane(&mut self) {
        self.side_pane = true;
    }

    /// Goes on with what the window knows now of the thread and its server.
    pub fn show(&mut self, shown: &state::Conversation, cx: &mut Context<Self>) {
        let state::Conversation {
            row,
            can_rewind,
            forks_side_chats,
            offers_no_project,
        } = shown;
        self.set_shell_thread(row.clone(), cx);
        self.set_rewind_supported(*can_rewind, cx);
        self.side_chat_support = *forks_side_chats;
        if self.offers_no_project != *offers_no_project {
            self.offers_no_project = *offers_no_project;
            cx.notify();
        }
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
        let Conversation { thread, closed, .. } = &self.conversation;
        if self.open.as_ref() != Some(id) || closed.is_some() || !thread.synchronized {
            return None;
        }
        thread.projection.as_ref().filter(|p| &p.thread.id == id)
    }

    pub fn set_composer_controls(&mut self, controls: ComposerControls) {
        self.composer_controls = Some(controls);
    }

    /// Shows tern's text in `locale`, rebuilding what was built in another.
    pub fn relocalize(&mut self, locale: Locale, window: &mut Window, cx: &mut Context<Self>) {
        self.conversation.locale = locale;
        let strings = composer_text::text(locale);
        self.placeholder = strings.composer_placeholder.into();
        self.held.field.update(cx, |composer, cx| {
            composer.set_placeholder(strings.composer_placeholder, window, cx)
        });
        self.conversation.relocalize_find(locale, window, cx);
        self.set_rows(cx);
        cx.notify();
    }

    /// Shows an empty conversation whose first message starts a thread in
    /// the project titled `project`, or without one. It takes in what was
    /// `carried` to it.
    pub fn start_draft(
        &mut self,
        project: Option<SharedString>,
        carried: Option<Carried>,
        cx: &mut Context<Self>,
    ) {
        self.open(None, cx);
        self.mention_menu.reset();
        self.launching = None;
        self.draft = Some(project.map_or(NewThread::WithoutProject, NewThread::InProject));
        self.move_draft(cx);
        if let Some(carried) = carried {
            self.take_in(carried, cx);
        }
        cx.notify();
    }

    /// Shows an empty conversation whose first message starts a subagent
    /// of `parent`, titled `title`. Its draft stays with `parent`.
    pub fn start_subagent_draft(
        &mut self,
        parent: ThreadId,
        title: SharedString,
        cx: &mut Context<Self>,
    ) {
        // The same one keeps what it holds, a first message on its way
        // included, as the thread's title changes.
        if self.open.is_none()
            && let Some(NewThread::Subagent {
                parent: shown,
                title: shown_title,
            }) = &mut self.draft
            && *shown == parent
        {
            if *shown_title != title {
                *shown_title = title;
                cx.notify();
            }
            return;
        }
        self.open(None, cx);
        self.mention_menu.reset();
        self.launching = None;
        self.draft = Some(NewThread::Subagent { parent, title });
        self.move_draft(cx);
        cx.notify();
    }

    /// The thread whose new subagent the empty conversation on screen
    /// starts, if it starts one.
    #[cfg(test)]
    pub fn subagent_draft_parent(&self) -> Option<&ThreadId> {
        match (&self.open, &self.draft) {
            (None, Some(NewThread::Subagent { parent, .. })) => Some(parent),
            _ => None,
        }
    }

    /// Shows nothing: no thread, and no new one.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.open(None, cx);
        if self.draft.take().is_some() {
            self.launching = None;
            self.move_draft(cx);
            cx.notify();
        }
    }

    /// The list of the open thread's rows.
    #[cfg(test)]
    pub fn scroller(&self) -> &Entity<tern_ui::scroller::ScrollerState> {
        self.conversation.scroller()
    }

    /// The cell the composer's place is kept in, read as it is laid out.
    pub fn composer_cell(&self) -> Rc<std::cell::Cell<Bounds<Pixels>>> {
        self.composer_bounds.clone()
    }

    /// What the open thread's turns changed, latest first.
    pub fn turn_changes(&self) -> Vec<TurnChanges> {
        self.conversation
            .thread
            .projection
            .as_ref()
            .map(|projection| changes::turns(&projection.checkpoints))
            .unwrap_or_default()
    }

    /// A key that changes each time the agent may have changed the open
    /// thread's files.
    pub fn folder_change_key(&self) -> Option<String> {
        tern_conversation::folder_changes::key(self.conversation.thread.projection.as_ref()?)
    }

    /// The provider's own id of the open thread's conversation, once known.
    pub fn provider_session_id(&self) -> Option<String> {
        self.conversation
            .thread
            .provider_session_id()
            .map(str::to_owned)
    }

    /// Lets go of what waited here for a command of `thread` that the server
    /// refused, if the view shows that thread.
    pub fn command_refused(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        if self.open.as_ref() != Some(thread) {
            return;
        }
        self.stopping = false;
        if self.conversation.end_retry() {
            self.set_rows(cx);
        }
        // The failed command may be an answer, so let the user answer again,
        // with the files attached to it back in the composer.
        self.responding.clear();
        self.restore_answer(cx);
        cx.notify();
    }

    /// Says above the composer that `attempt` failed, and why.
    pub fn say_failure(&mut self, attempt: Attempt, reason: SharedString, cx: &mut Context<Self>) {
        self.command_error = Some((attempt, reason));
        // Only the last failure shows.
        self.conversation.not_started_from = None;
        cx.notify();
    }

    /// Says above the composer that the new thread did not start because its
    /// project's folder is not at `folder`.
    pub fn say_missing_folder(&mut self, folder: String, cx: &mut Context<Self>) {
        self.conversation.not_started_from = Some(folder.into());
        self.command_error = None;
        cx.notify();
    }

    /// Takes in that the project in the folder `old` is in `new` now.
    pub fn follow_folder(&mut self, old: &str, new: &str, cx: &mut Context<Self>) {
        let is_old = |folder: Option<&SharedString>| folder.is_some_and(|folder| folder == old);
        if is_old(self.conversation.not_started_from.as_ref()) {
            self.conversation.not_started_from = None;
        }
        if is_old(self.conversation.folder()) {
            self.set_folder(Some(new.to_owned()), cx);
        }
        cx.notify();
    }

    /// The folder a new thread did not find, while the composer says so.
    #[cfg(test)]
    pub(crate) fn missing_folder(&self) -> Option<&SharedString> {
        self.conversation.not_started_from.as_ref()
    }

    /// What the composer says failed.
    #[cfg(test)]
    pub(crate) fn failure(&self) -> Option<&(Attempt, SharedString)> {
        self.command_error.as_ref()
    }

    /// Whether the server ended the open thread's stream.
    #[cfg(test)]
    pub(crate) fn is_closed(&self) -> bool {
        self.conversation.closed.is_some()
    }

    /// What the composer holds, once it draws it.
    #[cfg(test)]
    pub(crate) fn typed(&self, cx: &App) -> String {
        self.held.text(cx)
    }

    /// Continues `run`, which a server restart cancelled: the Retry on its
    /// notice. The button spins until the continuation starts or the server
    /// refuses it.
    pub(super) fn retry_restarted_run(&mut self, run: RunId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        if !self.conversation.begin_retry(run.clone()) {
            return;
        }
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
        self.conversation.queue_show_all = false;
        self.conversation.queue_open.clear();
        // Find belongs to the thread it was opened in.
        self.conversation.drop_find();
        self.open = thread;
        self.draft = None;
        self.command_error = None;
        self.suggestion = None;
        self.dismissed_suggestion = None;
        self.mention_menu.reset();
        self.move_draft(cx);
        self.leave_sent_images(cx);
        self.reset(cx);
        // Another thread opens at its newest row, wherever the reader was in
        // the one before.
        self.conversation
            .scroller()
            .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
    }

    /// Forgets what the thread held. After a reconnect the server sends a new
    /// snapshot, and until then the old conversation may be out of date.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.conversation.scroller().read(cx).cancel_drag();
        self.conversation.reset();
        self.responding.clear();
        self.stopping = false;
        self.answering = Answering::default();
        self.retry_sent_images(cx);
        self.set_rows(cx);
        cx.notify();
    }

    /// The active thread's context usage, if the provider reported it.
    pub(crate) fn context_usage(&self) -> Option<&tern_conversation::context::ContextUsage> {
        self.conversation.context_usage()
    }

    /// The agent's newest task list in the open thread, for the thread panel.
    pub(crate) fn task_list(&self) -> Option<Vec<tern_protocol::thread::PlanStep>> {
        self.open.as_ref()?;
        self.conversation.thread.task_list().map(<[_]>::to_vec)
    }

    pub fn apply(&mut self, thread: &ThreadId, item: ThreadStreamItem, cx: &mut Context<Self>) {
        if self.open.as_ref() != Some(thread) {
            return;
        }
        let _span = crate::perf::span("thread item");
        let snapshot = matches!(item, ThreadStreamItem::Snapshot { .. });
        let conversation = &mut self.conversation;
        conversation.thread.apply(item);
        if !conversation.thread.is_working() {
            self.stopping = false;
        }
        // What was given for a request that no longer waits is of no more use.
        let pending: HashSet<RuntimeRequestId> = conversation
            .thread
            .pending_approvals(conversation.locale)
            .into_iter()
            .map(|approval| approval.request_id.clone())
            .chain(
                conversation
                    .thread
                    .pending_questions()
                    .into_iter()
                    .map(|pending| pending.request_id.clone()),
            )
            .collect();
        self.responding.retain(|request| pending.contains(request));
        self.answering.retain(&pending);
        if snapshot {
            // It drops a page still on its way, so none would go on to a
            // question picked on the rail.
            self.conversation.stay_here(cx);
            self.set_rows(cx);
            crate::perf::mark_with(|| {
                format!("thread snapshot, {} rows", self.conversation.rows().len())
            });
        } else {
            self.conversation.stale = true;
        }
        cx.notify();
    }

    /// Rebuilds the rows after the stream items that arrived together.
    pub fn flush_rows(&mut self, cx: &mut Context<Self>) {
        if self.conversation.stale {
            self.set_rows(cx);
        }
    }

    pub fn close(&mut self, thread: &ThreadId, reason: String, cx: &mut Context<Self>) {
        if self.open.as_ref() == Some(thread) {
            self.conversation.closed = Some(reason.into());
            cx.notify();
        }
    }
}

/// The way to start a new thread without the project it is for.
fn start_without_project(cx: &mut Context<ThreadView>) -> AnyElement {
    let t = crate::l10n::t(cx);
    Button::new("or-start-without-project")
        .ghost()
        .xsmall()
        .label(t.or_start_without_project)
        .text_color(cx.theme().muted_foreground)
        .tooltip_with_action(
            t.menu_new_thread_without_project,
            &crate::NewThreadWithoutProject,
            None,
        )
        .on_click(cx.listener(|_, _, _, cx| cx.emit(ThreadViewEvent::StartWithoutProject)))
        .into_any_element()
}

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.held.history.is_open() && self.active_question().is_some() {
            self.held.end_browsing();
        }
        self.held.show_waiting(window, cx);
        menu::sync(self, window, cx);
        self.sync_placeholder(window, cx);
        self.prepare_questions();
        let width = column_width(cx);
        // A message just sent shows at once, before the thread has loaded
        // or, for a new thread, before it exists.
        let blank = match (&self.open, &self.draft) {
            _ if self.sending_here() => None,
            (None, Some(NewThread::InProject(project))) => Some(Blank::NewThread(project)),
            (None, Some(NewThread::WithoutProject)) => Some(Blank::NewThreadWithoutProject),
            (None, Some(NewThread::Subagent { title, .. })) => Some(Blank::NewSubagent(title)),
            _ => self.conversation.blank(),
        };
        let rail = (blank.is_none() && self.show_message_rail)
            .then(|| conversation::message_rail(width, self.above, cx));
        let body = match blank {
            Some(blank) => {
                let offer = (self.offers_no_project && matches!(blank, Blank::NewThread(_)))
                    .then(|| start_without_project(cx));
                blank::blank(blank, offer, cx)
            }
            None => {
                #[expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]
                let this = cx.entity();
                let painter = self.pages.render_painter(&this, cx);
                conversation::body(self, width, self.card_room, painter, cx)
            }
        };

        let texts = conversation::prepare_texts(self, cx);
        self.tick_while_working(cx);
        v_flex()
            .id("thread-view")
            .group(tern_composer_view::attachments::drop_group())
            .relative()
            .size_full()
            .min_h_0()
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Escape, window, cx| {
                    if this.conversation.find_open() {
                        this.close_find(window, cx);
                    } else {
                        cx.propagate();
                    }
                }),
            )
            // Files dropped anywhere on the conversation are attached, as
            // upstream takes them.
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                intake::drop_files(this, paths, window, cx)
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(texts)
                    .child(body)
                    .children(self.render_find_bar(window, cx)),
            )
            .children(self.conversation.closed.clone().map(|reason| {
                let line = blank::closed_line(reason, width, cx);
                if self.side_pane {
                    line
                } else {
                    line.px(GUTTER)
                }
            }))
            // The composer keeps the room the conversation's rows have at
            // their sides, so its edges line up with theirs.
            .child(
                div()
                    .flex_none()
                    .px(conversation::Host::gutter(self))
                    .child(in_lane(self.render_composer(window, cx), width)),
            )
            .children(rail)
            .children(self.render_viewer())
            .children(
                self.pages
                    .viewer()
                    .map(|viewer| deferred(viewer).with_priority(viewer::PRIORITY)),
            )
            .children(self.render_menu())
    }
}
