//! The conversation of the open thread.

use std::collections::{HashMap, HashSet};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_composer::composer_attachments::Staged;
use tern_composer::drafts::Draft;
use tern_composer_view::composer::Composer;
use tern_composer_view::text as composer_text;
use tern_conversation::facts::{Facts, Silence};
use tern_conversation::outbox::Outbox;
use tern_conversation::width::ChatWidth;
use tern_core::command::{self, Attempt};
use tern_git::changes::{self, TurnChanges};
use tern_l10n::Locale;
use tern_protocol::command::Command;
use tern_protocol::ids::{
    MessageId, RunId, RuntimeRequestId, ScheduledTaskId, ThreadId, TurnItemId,
};
use tern_protocol::mcp::McpSignInStartInput;
use tern_protocol::thread::McpStartupFailure;
use tern_protocol::thread::{
    ApprovalDecision, CommandOutputFrame, ThreadHistoryPage, ThreadStreamItem, TurnItem,
};

use crate::prefs::{self, Prefs, TextSize};
use crate::state::{self, OpenTalk, Sought, Starts, StreamId, TalkAsk, TalkChange};
use crate::workspace::{McpSignIns, shown_title};
use tern_connections_view::folder_change;
use tern_conversation_view::text::t;
use tern_preview_view::pages::Pages;
use tern_ui::{Sends, text};

pub use tern_composer_view::catalog::CommandCatalog;
use tern_conversation_view::blank::{self, Blank};
use tern_conversation_view::changes as changes_card;
use tern_conversation_view::conversation::{self, Conversation, finding};
use tern_conversation_view::images::{self, ImageAsk, ImageHost, Images};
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
pub mod controls;
mod find;
mod limit_recovery;
mod menus;
mod pages;
pub(crate) mod perf;
mod queue;
mod requests;
mod rewind;
mod rows;
mod sending;
mod talk;
#[cfg(test)]
mod testing;

pub struct ThreadView {
    /// What the state gives it to draw, and which stream it follows.
    talk: talk::Given,
    /// The thread on screen. Stream items of any other thread are stale.
    open: Option<ThreadId>,
    /// Whether the view shows a side chat in the panel, which cannot start
    /// side chats of its own.
    side_pane: bool,
    /// The thread on screen as its stream builds it, with its rows and what
    /// is open in them.
    conversation: Conversation,
    /// What the user types and attaches.
    composer: Entity<Composer>,
    /// The images sent messages carry, as fetched.
    images: Images,
    /// The pages agents show in the conversation.
    pages: Entity<Pages>,
    /// Whether the thread's provider can rewind a conversation.
    rewind_supported: bool,
    /// Whether the server starts threads without a project.
    offers_no_project: bool,
    /// The question banner's focus, which a click on it takes from the
    /// composer so the digit keys pick its options.
    question_focus: FocusHandle,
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
    controls: controls::Given,
    /// Redraws the MCP notices when a sign-in moves on.
    _mcp_sign_ins: Subscription,
    /// Who hears what it asks.
    asks: Sends<PaneAsk>,
}

/// What a conversation asks of the window, by the pane that it is in.
pub enum PaneAsk {
    /// What the user asks of an image.
    Image(ImageAsk),
    /// To open the menu of a message over it, at this position.
    Menu(Entity<PopupMenu>, Point<Pixels>),
    /// To fetch the bytes of this stored attachment, for a sent image or an agent's page.
    LoadAttachment(String),
}

/// The widest the conversation and the composer grow, as the chat width
/// setting says, or `None` for the whole width.
pub(crate) fn column_width(cx: &App) -> Option<Pixels> {
    let prefs = prefs::get(cx);
    prefs.chat_width.max_width(prefs.text_size.pixels()).map(px)
}

/// What the view asks of the workspace.
pub enum ThreadViewEvent {
    /// What the user asks of the conversation, by the stream it was drawn for.
    Ask(StreamId, TalkAsk),
    /// The user edits the queued message that starts `run` in the composer, which `held` this.
    BeginEdit {
        stream: StreamId,
        run: RunId,
        held: Draft<Staged<attach::Preview>>,
    },
    /// They end the edit without saving it.
    CancelEdit(StreamId),
    /// The server's copies of these messages show now.
    Echoed(Vec<MessageId>),
    /// The project of the thread on screen, to point at the folder it was
    /// moved to.
    ChangeProjectFolder,
    /// The new thread on screen, without its project.
    StartWithoutProject,
    /// A stored file a message carries, by its id and name, to open in the
    /// file panel.
    OpenAttachment(String, String),
    /// A turn item to fetch whole, for what the stream left out.
    FetchItem(ThreadId, TurnItemId),
    /// A running command whose output to stream.
    FollowOutput(ThreadId, TurnItemId),
    /// A new thread to fork from a thread at the end of a run.
    Fork(ThreadId, RunId),
    /// A code block's shell command to run in a terminal of the thread on
    /// screen.
    RunInTerminal(String),
    /// The page of a thread's conversation before a cursor, to fetch.
    LoadOlder(ThreadId, String),
    /// The changes of a turn, by its turn count, to show beside the
    /// conversation.
    ShowChanges(u64),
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
        let field = self.composer.read(cx).field().clone();
        field.focus_handle(cx).focus(window, cx);
    }

    pub fn new(asks: Sends<PaneAsk>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let locale = text::locale(cx);
        let conversation = Conversation::new(locale, prefs::get(cx).muted_mcp_notices, cx);
        let composer = composer::new(window, cx);
        let home = composer.read(cx).field().focus_handle(cx);
        let (scroller, fetch) = (
            conversation.scroller().clone(),
            asks.with(PaneAsk::LoadAttachment),
        );
        let pages = cx.new(|_| Pages::new(scroller, fetch, home));
        // The rows draw them, so they are drawn again with them.
        cx.observe(&pages, |_, _, cx| cx.notify()).detach();
        // The scroller tells its observers of every scroll and of rows that
        // no longer fill it, which is the moment to see whether the top is
        // near or older rows are wanted to fill the view.
        let scrolling = cx.observe(conversation.scroller(), |this, _, cx| {
            conversation::load_older_near_top(this, cx);
            this.pages.update(cx, |pages, cx| pages.scrolled(cx));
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
            talk: talk::Given::nothing(),
            open: None,
            side_pane: false,
            rewind_supported: true,
            offers_no_project: false,
            conversation,
            composer,
            images: Images {
                asks: asks.with(PaneAsk::Image),
                sent: attach::SentImages::default(),
            },
            pages,
            question_focus: cx.focus_handle(),
            _scrolling: scrolling,
            column: column_of(prefs::get(cx)),
            show_message_rail: prefs::get(cx).show_message_rail,
            card_room: px(0.),
            above: px(0.),
            _prefs: prefs_changes,
            controls: controls::Given::default(),
            _mcp_sign_ins: mcp_sign_ins,
            asks,
        }
    }

    /// Makes the view the side chat pane's, which starts no side chats.
    pub fn set_side_pane(&mut self) {
        self.side_pane = true;
    }

    /// Goes on with what the window knows now of the thread and its server.
    pub fn show(&mut self, shown: &state::Conversation, cx: &mut Context<Self>) {
        let state::Conversation {
            can_rewind,
            offers_no_project,
        } = shown;
        self.set_rewind_supported(*can_rewind, cx);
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

    /// Shows tern's text in `locale`, rebuilding what was built in another.
    pub fn relocalize(&mut self, locale: Locale, window: &mut Window, cx: &mut Context<Self>) {
        self.conversation.locale = locale;
        self.conversation.relocalize_find(locale, window, cx);
        self.set_rows(cx);
        cx.notify();
    }

    /// The list of the open thread's rows.
    #[cfg(test)]
    pub fn scroller(&self) -> &Entity<tern_ui::scroller::ScrollerState> {
        self.conversation.scroller()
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

    /// Takes in that the project in the folder `old` is in `new` now.
    pub fn follow_folder(&mut self, old: &str, new: &str, cx: &mut Context<Self>) {
        if self
            .conversation
            .folder()
            .is_some_and(|folder| folder == old)
        {
            self.set_folder(Some(new.to_owned()), cx);
        }
        cx.notify();
    }

    /// Whether the server ended the open thread's stream.
    #[cfg(test)]
    pub(crate) fn is_closed(&self) -> bool {
        self.conversation.closed.is_some()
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
        self.dispatch(command::continue_restarted_run(thread, run), cx);
        self.set_rows(cx);
        cx.notify();
    }

    /// Shows what `talk` names, empty until its first snapshot lands.
    pub fn open(&mut self, talk: OpenTalk, cx: &mut Context<Self>) {
        // What the composer holds went before, as the state names another place.
        let OpenTalk {
            thread,
            stream,
            place: _,
        } = talk;
        self.talk.follow(stream);
        self.go(thread, cx);
    }

    /// Goes to `thread`, unless it is there.
    fn go(&mut self, thread: Option<ThreadId>, cx: &mut Context<Self>) {
        if self.open == thread {
            return;
        }
        self.conversation.queue_show_all = false;
        self.conversation.queue_open.clear();
        // Find belongs to the thread it was opened in.
        self.conversation.drop_find();
        self.open = thread;
        self.leave_sent_images();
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
        self.retry_sent_images();
        self.set_rows(cx);
        cx.notify();
    }

    /// The agent's newest task list in the open thread, for the thread panel.
    pub(crate) fn task_list(&self) -> Option<Vec<tern_protocol::thread::PlanStep>> {
        self.open.as_ref()?;
        self.conversation.thread.task_list().map(<[_]>::to_vec)
    }

    /// Takes in what the server sent of `thread`, and gives what the state has to hear of it
    /// before anything else comes in.
    pub fn apply(
        &mut self,
        thread: &ThreadId,
        item: ThreadStreamItem,
        cx: &mut Context<Self>,
    ) -> Option<TalkChange> {
        if self.open.as_ref() != Some(thread) {
            return None;
        }
        let _span = crate::perf::span("thread item");
        let snapshot = matches!(item, ThreadStreamItem::Snapshot { .. });
        let changes_facts = Facts::follow(&item);
        self.conversation.thread.apply(item);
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
        if changes_facts {
            let context = self.conversation.context_usage().cloned();
            self.talk
                .tell(Facts::of(&self.conversation.thread, context))
        } else {
            None
        }
    }

    /// Rebuilds the rows after the stream items that arrived together, and gives what the state
    /// has to hear of what was read with them, also where something had the rows read before.
    pub fn flush_rows(&mut self, cx: &mut Context<Self>) -> Option<TalkChange> {
        if self.conversation.stale {
            self.set_rows(cx);
        }
        self.tell_context()
    }

    /// What the state has to hear as the rows were read.
    fn tell_context(&mut self) -> Option<TalkChange> {
        self.talk.tell_context(self.conversation.context_usage())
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
        let width = column_width(cx);
        // A message just sent shows at once, before the thread has loaded
        // or, for a new thread, before it exists.
        let parent = match self.talk.starts() {
            // It is named after the thread it starts from.
            Some(Starts::Subagent(parent)) => parent.as_deref(),
            _ => None,
        };
        let parent = parent.map(|parent| shown_title(parent, cx));
        let blank = match self.talk.starts() {
            _ if !self.talk.sending().is_empty() => None,
            Some(Starts::InProject(project)) => Some(Blank::NewThread(project)),
            Some(Starts::WithoutProject) => Some(Blank::NewThreadWithoutProject),
            Some(Starts::Subagent(_)) => {
                Some(Blank::NewSubagent(parent.as_deref().unwrap_or_default()))
            }
            None => self.conversation.blank(),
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
                let painter = Pages::render_painter(&self.pages, cx);
                conversation::body(self, width, self.card_room, painter, cx)
            }
        };

        let texts = conversation::prepare_texts(self, cx);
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
                let composer = this.composer.clone();
                composer.update(cx, |composer, cx| composer.drop_files(paths, window, cx))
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
            .children(
                self.pages
                    .read(cx)
                    .viewer()
                    .map(|viewer| deferred(viewer).with_priority(viewer::PRIORITY)),
            )
    }
}
