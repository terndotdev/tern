//! One of the two places where a conversation shows, the main one and the one beside it in the
//! panel. It draws what the state gives it, puts together the conversation, its composer and the
//! pages in it, and asks the window for the rest ([`PaneAsk`]).

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_composer::composer_attachments::Staged;
use tern_composer::drafts::Draft;
use tern_composer_view::composer::Composer;
use tern_composer_view::text as composer_text;
use tern_conversation::facts::Facts;
use tern_git::changes::{self, TurnChanges};
use tern_l10n::Locale;
use tern_protocol::ids::{MessageId, RunId, ThreadId, TurnItemId};
use tern_protocol::thread::{CommandOutputFrame, ThreadHistoryPage, ThreadStreamItem, TurnItem};

use crate::prefs::{self, Prefs};
use crate::state::{OpenTalk, Sought, Starts, StreamId, TalkAsk, TalkChange};
use crate::workspace::shown_title;
use tern_connections_view::folder_change;
use tern_conversation_view::text::t;
use tern_preview_view::pages::Pages;
use tern_providers_view::content::{Changed, Content};
use tern_scheduled_view::content::{self as scheduled, Content as Tasks};
use tern_ui::Sends;
use tern_ui::scroller::ScrollerState;

pub use tern_composer_view::catalog::CommandCatalog;
use tern_conversation_view::LinkItems;
use tern_conversation_view::blank::{self, Blank};
use tern_conversation_view::conversation::{self, Conversation};
use tern_conversation_view::images::{self, ImageAsk, Images};
use tern_conversation_view::question_banner;
use tern_conversation_view::rows::Row;
pub(crate) use tern_conversation_view::rows::{GUTTER, in_lane};
use tern_conversation_view::viewer;

pub const COMPOSER_INPUT_CONTEXT: &str = "Composer > Input";

mod attach;
mod composer;
pub mod controls;
mod find;
mod limit_recovery;
mod pages;
pub(crate) mod perf;
mod queue;
mod requests;
mod rows;
mod sending;
mod talk;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;
mod uses;

pub struct PaneView {
    /// What the state gives it to draw, and which stream it follows.
    talk: talk::Given,
    /// The thread on screen as its stream builds it, with its rows and what
    /// is open in them.
    conversation: Entity<Conversation>,
    /// What the user types and attaches.
    composer: Entity<Composer>,
    /// The pages agents show in the conversation.
    pages: Entity<Pages>,
    /// The question banner's focus, which a click on it takes from the
    /// composer so the digit keys pick its options.
    question_focus: FocusHandle,
    /// What the window leaves it, which says so as it draws.
    pub room: Room,
    controls: controls::Given,
    /// Who hears what it asks.
    asks: Sends<PaneAsk>,
}

/// What lies over a conversation. Another draws the view again, as its place or its height is
/// another then too.
#[derive(Debug, Clone, Copy, Default)]
pub struct Room {
    /// How wide the thread panel's card is, pinned right of the view, which the conversation's
    /// list reaches under.
    pub card: Pixels,
    /// How far the pane goes on over the view, as under the window's top bar, which the message
    /// rail's middle counts.
    pub above: Pixels,
}

/// What a conversation asks of the window, by the pane that it is in.
pub enum PaneAsk {
    /// What the user asks of an image.
    Image(ImageAsk),
    /// To fetch the bytes of this stored attachment, for an agent's page.
    LoadAttachment(String),
    /// What the rows ask, by the stream that they were drawn for, once there is one.
    Conversation(Option<StreamId>, conversation::Ask),
    /// What the user asks of the conversation, by the stream it was drawn for.
    Talk(StreamId, TalkAsk),
    /// The user edits the queued message that starts `run` in the composer, which `held` this.
    BeginEdit {
        stream: StreamId,
        run: RunId,
        held: Draft<Staged<attach::Preview>>,
    },
    /// They end the edit without saving it.
    CancelEdit(StreamId),
    /// The project of the thread on screen, to point at the folder it was
    /// moved to.
    ChangeProjectFolder,
    /// The new thread on screen, without its project.
    StartWithoutProject,
}

/// The widest the conversation and the composer grow, as the chat width
/// setting says, or `None` for the whole width.
pub(crate) fn column_width(cx: &App) -> Option<Pixels> {
    let prefs = prefs::get(cx);
    prefs.chat_width.max_width(prefs.text_size.pixels()).map(px)
}

/// Binds the keys of the conversation's own screens, such as the image
/// viewer.
pub fn init(cx: &mut App) {
    viewer::init(cx);
    tern_preview_view::frame::viewer::init(cx);
}

impl PaneView {
    pub(super) fn subagents<'a>(&self, cx: &'a App) -> &'a [tern_protocol::thread::Subagent] {
        let projection = self
            .conversation
            .read(cx)
            .reading
            .thread
            .projection
            .as_ref();
        projection.map_or(&[], |projection| projection.subagents.as_slice())
    }

    /// Puts the caret in the composer.
    pub fn focus_composer(&self, window: &mut Window, cx: &mut App) {
        let field = self.composer.read(cx).field().clone();
        field.focus_handle(cx).focus(window, cx);
    }

    /// `providers` has the accounts that a run a limit stopped could go on with, and `tasks`
    /// those that sent a message. `link_items` is what the window offers for a link.
    pub fn new(
        asks: Sends<PaneAsk>,
        providers: &Entity<Content>,
        tasks: &Entity<Tasks>,
        link_items: LinkItems,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = composer::new(window, cx);
        let home = composer.read(cx).field().focus_handle(cx);
        let scroller = cx.new(|cx| ScrollerState::new(0, cx));
        let (list, fetch) = (scroller.clone(), asks.with(PaneAsk::LoadAttachment));
        let pages = cx.new(|_| Pages::new(list, fetch, home.clone()));
        let setup = conversation::Setup {
            scroller: scroller.clone(),
            look: uses::look(cx),
            muted_notices: prefs::get(cx).muted_mcp_notices,
            uses: Arc::new(uses::uses(providers.clone(), tasks.clone(), link_items)),
            images: asks.with(PaneAsk::Image),
            home,
            on_read: pages::follow(&pages),
        };
        let conversation = cx.new(|cx| Conversation::new(setup, window, cx));
        // The view draws both, so it is drawn again with them.
        cx.observe(&conversation, |_, _, cx| cx.notify()).detach();
        cx.observe(&pages, |_, _, cx| cx.notify()).detach();
        cx.observe(&scroller, |this, _, cx| {
            this.pages.update(cx, |pages, cx| pages.scrolled(cx));
        })
        .detach();
        cx.observe_global::<Prefs>(|this, cx| {
            let (look, muted) = (uses::look(cx), prefs::get(cx).muted_mcp_notices);
            this.conversation.update(cx, |conversation, cx| {
                conversation.set_muted_notices(&muted, cx);
                conversation.set_look(look, cx);
            });
            // The keys that it says are among them too.
            cx.notify();
        })
        .detach();
        // The rows say which accounts there are to switch to, and which task sent a message.
        cx.subscribe(providers, |_, _, changed, cx| {
            if *changed == Changed::Accounts {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(tasks, |_, _, changed, cx| {
            if *changed == scheduled::Changed::Tasks {
                cx.notify();
            }
        })
        .detach();
        let mut view = Self {
            talk: talk::Given::nothing(),
            conversation,
            composer,
            pages,
            question_focus: cx.focus_handle(),
            room: Room::default(),
            controls: controls::Given::default(),
            asks,
        };
        view.ask_by(None, cx);
        view
    }

    /// Makes the view that of the panel beside the thread on screen.
    pub fn set_side_pane(&mut self, cx: &mut Context<Self>) {
        self.conversation
            .update(cx, |conversation, _| conversation.set_side(true));
    }

    /// Follows `stream`, which the conversation names in what it asks.
    fn ask_by(&mut self, stream: Option<StreamId>, cx: &mut Context<Self>) {
        let asks = self
            .asks
            .with(move |ask| PaneAsk::Conversation(stream, ask));
        self.conversation
            .update(cx, |conversation, _| conversation.ask_by(asks));
    }

    pub fn conversation(&self) -> &Entity<Conversation> {
        &self.conversation
    }

    /// What its images go by, which one that shows elsewhere goes by too.
    pub fn images<'a>(&self, cx: &'a App) -> &'a Images {
        self.conversation.read(cx).images()
    }

    /// The stream that it follows.
    pub fn stream(&self) -> Option<StreamId> {
        self.talk.stream()
    }

    /// The thread on screen, if any.
    pub fn open_thread(&self) -> Option<&ThreadId> {
        self.talk.thread()
    }

    /// The conversation on screen, once its stream has caught up.
    pub(super) fn conversation_for<'a>(
        &self,
        id: &ThreadId,
        cx: &'a App,
    ) -> Option<&'a tern_protocol::thread::ThreadProjection> {
        let Conversation {
            reading, closed, ..
        } = self.conversation.read(cx);
        let thread = &reading.thread;
        if self.talk.thread() != Some(id) || closed.is_some() || !thread.synchronized {
            return None;
        }
        thread.projection.as_ref().filter(|p| &p.thread.id == id)
    }

    /// Shows tern's text in `locale`, rebuilding what was built in another.
    pub fn relocalize(&mut self, locale: Locale, window: &mut Window, cx: &mut Context<Self>) {
        self.conversation.update(cx, |conversation, cx| {
            conversation.relocalize(locale, window, cx);
        });
    }

    /// The list of the open thread's rows.
    #[cfg(test)]
    pub fn scroller<'a>(&self, cx: &'a App) -> &'a Entity<ScrollerState> {
        self.conversation.read(cx).scroller()
    }

    /// What the open thread's turns changed, latest first.
    pub fn turn_changes(&self, cx: &App) -> Vec<TurnChanges> {
        let projection = self
            .conversation
            .read(cx)
            .reading
            .thread
            .projection
            .as_ref();
        let turns = projection.map(|projection| changes::turns(&projection.checkpoints));
        turns.unwrap_or_default()
    }

    /// A key that changes each time the agent may have changed the open
    /// thread's files.
    pub fn folder_change_key(&self, cx: &App) -> Option<String> {
        let projection = self
            .conversation
            .read(cx)
            .reading
            .thread
            .projection
            .as_ref();
        tern_conversation::folder_changes::key(projection?)
    }

    /// The provider's own id of the open thread's conversation, once known.
    pub fn provider_session_id(&self, cx: &App) -> Option<String> {
        let thread = &self.conversation.read(cx).reading.thread;
        thread.provider_session_id().map(str::to_owned)
    }

    /// Takes in that the project in the folder `old` is in `new` now.
    pub fn follow_folder(&mut self, old: &str, new: &str, cx: &mut Context<Self>) {
        let folder = self.conversation.read(cx).folder();
        if folder.is_some_and(|folder| folder == old) {
            self.set_folder(Some(new.to_owned()), cx);
        }
        cx.notify();
    }

    /// Whether the server ended the open thread's stream.
    #[cfg(test)]
    pub(crate) fn is_closed(&self, cx: &App) -> bool {
        self.conversation.read(cx).closed.is_some()
    }

    /// Shows what `talk` names, empty until its first snapshot lands.
    pub fn open(&mut self, talk: OpenTalk, cx: &mut Context<Self>) {
        // What the composer holds went before, as the state names another place.
        let OpenTalk {
            thread,
            stream,
            place: _,
        } = talk;
        self.follow(stream, cx);
        self.go(thread, cx);
    }

    /// Goes to `thread`, unless it is there.
    fn go(&mut self, thread: Option<ThreadId>, cx: &mut Context<Self>) {
        if self.talk.go(thread.as_ref()) {
            self.conversation
                .update(cx, |conversation, cx| conversation.go(thread, cx));
        }
    }

    /// Forgets what the thread held, as its conversation does.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.conversation
            .update(cx, |conversation, cx| conversation.reset(cx));
    }

    /// The agent's newest task list in the open thread, for the thread panel.
    pub(crate) fn task_list(&self, cx: &App) -> Option<Vec<tern_protocol::thread::PlanStep>> {
        self.talk.thread()?;
        let thread = &self.conversation.read(cx).reading.thread;
        thread.task_list().map(<[_]>::to_vec)
    }

    /// Takes in what the server sent of `thread`, and gives what the state has to hear of it
    /// before anything else comes in.
    pub fn apply(
        &mut self,
        thread: &ThreadId,
        item: ThreadStreamItem,
        cx: &mut Context<Self>,
    ) -> Option<TalkChange> {
        if self.talk.thread() != Some(thread) {
            return None;
        }
        let _span = crate::perf::span("thread item");
        let snapshot = matches!(item, ThreadStreamItem::Snapshot { .. });
        let changes_facts = Facts::follow(&item);
        self.conversation
            .update(cx, |conversation, cx| conversation.apply(item, cx));
        let conversation = self.conversation.read(cx);
        if snapshot {
            crate::perf::mark_with(|| {
                format!("thread snapshot, {} rows", conversation.rows().len())
            });
        }
        if changes_facts {
            let context = conversation.context_usage().cloned();
            self.talk
                .tell(Facts::of(&conversation.reading.thread, context))
        } else {
            None
        }
    }

    /// Rebuilds the rows after the stream items that arrived together, and gives what the state
    /// has to hear of what was read with them, also where something had the rows read before.
    pub fn flush_rows(&mut self, cx: &mut Context<Self>) -> Option<TalkChange> {
        if self.conversation.read(cx).stale {
            let _span = crate::perf::span("rows");
            self.conversation
                .update(cx, |conversation, cx| conversation.flush_rows(cx));
        }
        self.tell_context(cx)
    }

    /// What the state has to hear as the rows were read.
    fn tell_context(&mut self, cx: &App) -> Option<TalkChange> {
        let context = self.conversation.read(cx).context_usage();
        self.talk.tell_context(context)
    }

    pub fn close(&mut self, thread: &ThreadId, reason: String, cx: &mut Context<Self>) {
        if self.talk.thread() == Some(thread) {
            self.conversation
                .update(cx, |conversation, cx| conversation.close(reason, cx));
        }
    }
}

/// The way to start a new thread without the project it is for.
fn start_without_project(cx: &mut Context<PaneView>) -> AnyElement {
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
        .on_click(cx.listener(|view, _, _, cx| view.asks.send(PaneAsk::StartWithoutProject, cx)))
        .into_any_element()
}

impl Render for PaneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let conversation = self.conversation.read(cx);
        let look = conversation.look();
        let width = look.width;
        let (gutter, side) = (conversation.gutter(), conversation.is_side());
        let closed = conversation.closed.clone();
        let parent = match self.talk.starts() {
            // It is named after the thread it starts from.
            Some(Starts::Subagent(parent)) => parent.as_deref(),
            _ => None,
        };
        let parent = parent.map(|parent| shown_title(parent, cx));
        let blank = match self.talk.starts() {
            // A message just sent shows at once, before the thread has loaded
            // or, for a new thread, before it exists.
            _ if conversation.is_sending() => None,
            Some(Starts::InProject { title, .. }) => Some(Blank::NewThread(title)),
            Some(Starts::WithoutProject) => Some(Blank::NewThreadWithoutProject),
            Some(Starts::Subagent(_)) => {
                Some(Blank::NewSubagent(parent.as_deref().unwrap_or_default()))
            }
            None => conversation.blank(),
        };
        let conversation = self.conversation.clone();
        let rail = (blank.is_none() && look.rail).then(|| {
            conversation.update(cx, |_, cx| {
                Conversation::message_rail(self.room.above, cx).into_any_element()
            })
        });
        let body = match blank {
            Some(blank) => {
                let starts = self.talk.starts();
                let or_none = matches!(starts, Some(Starts::InProject { or_none: true, .. }));
                let offer = or_none.then(|| start_without_project(cx));
                blank::blank(blank, offer, cx)
            }
            None => {
                let parts = conversation::Parts {
                    beside: self.room.card,
                    over: Pages::render_painter(&self.pages, cx),
                    page: pages::drawn_by(&self.pages),
                };
                conversation.update(cx, |this, cx| this.body(parts, cx))
            }
        };
        let texts = conversation.read(cx).prepare_texts();
        v_flex()
            .id("pane")
            .group(tern_composer_view::attachments::drop_group())
            .relative()
            .size_full()
            .min_h_0()
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Escape, window, cx| {
                    if this.conversation.read(cx).find_open() {
                        this.conversation
                            .update(cx, |this, cx| this.close_find(window, cx));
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
            .children(closed.map(|reason| {
                let line = blank::closed_line(reason, width, cx);
                if side { line } else { line.px(GUTTER) }
            }))
            // The composer keeps the room the conversation's rows have at
            // their sides, so its edges line up with theirs.
            .child(
                div()
                    .flex_none()
                    .px(gutter)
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
