//! What a message becomes that the user sends, and the ones on their way. Each is known here
//! until its server has it or it is back where it was typed, whether it goes at once or waits
//! for the Claude Agent SDK.

use std::sync::Arc;

use jiff::Timestamp;
use tern_composer::command::send_message;
use tern_composer::composer_attachments::{ComposerAttachments, Kind, State as FileState};
use tern_composer::dispatch::{self, DispatchMode, FollowUp};
use tern_composer::drafts::Draft;
use tern_composer::{new_thread, side_chat as aside};
use tern_connections::servers::{ServerKey, ServerProject};
use tern_conversation::outbox::{Intent, LocalAttachment, Outbox, Sent};
use tern_conversation::side_chat::{Blocked, Fork, blocked_on_screen};
use tern_core::Instant;
use tern_core::command::{Attempt, new_id};
use tern_core::outgoing::Outgoing;
use tern_git::branches;
use tern_protocol::command::{
    Command, LaunchThread, started_subagent_message, started_subagent_thread,
};
use tern_protocol::ids::{CommandId, MessageId, ProjectId, RunId, ThreadId};
use tern_protocol::shell::ModelSelection;
use tern_providers::provider_settings::TurnSdk;
use tern_sidebar::awaited::Origin;

use super::answers::{AnswerAsk, File, QuestionKey, Step};
use super::claude_setup::{HeldMessage, ToSend, Unsent};
use super::drafts::{DraftPlace, EditAsk};
use super::pictures::PictureId;
use super::side_chats::{NoSideChat, Question};
use super::talk::{Pane, TalkFailure};
use super::{Effect, HeldBack, Out, PanelChange, Request, Server, ServerId, State, Target};

/// The user sends what a composer holds, as the key or the button was drawn.
pub struct SendAsk {
    pub place: DraftPlace,
    /// The question that showed, which this answers.
    pub question: Option<QuestionKey>,
    /// The run whose queued message the composer held to edit, which this saves.
    pub editing: Option<RunId>,
    pub held: Draft<File>,
    /// The text of that, where an input method still composes in it, which the question has
    /// not heard of.
    pub composed: Option<String>,
    /// What the user has a message do to a run under way, and whether they send this one the
    /// other way.
    pub follow_up: FollowUp,
    pub alternate: bool,
    pub time: Timestamp,
}

/// Why a message cannot go as it is. The composer keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CannotSend {
    NotConnected,
    /// The edit of a queued message, which stays in its thread.
    SideChatNotQueued,
    /// The same. Its text alone changes.
    EditTakesNoFiles,
    SideChatBlocked(Blocked),
    SideChatNotStarted(NoSideChat),
    /// A subagent starts from its text alone.
    SubagentTakesNoFiles,
    /// The server has no model to start a thread on.
    NoModel,
    /// The provider does not run in the mode that was picked.
    ModeNotAllowed,
    /// Nothing says where the worktree of a new thread starts from.
    NoBaseBranch,
}

impl CannotSend {
    pub fn attempt(self) -> Attempt {
        match self {
            Self::SideChatNotQueued | Self::EditTakesNoFiles => Attempt::Change,
            Self::NotConnected
            | Self::SideChatBlocked(_)
            | Self::SideChatNotStarted(_)
            | Self::SubagentTakesNoFiles
            | Self::NoModel
            | Self::ModeNotAllowed
            | Self::NoBaseBranch => Attempt::Message,
        }
    }
}

/// Something that went to a server which was paired again or removed since. Nobody hears how
/// that ended, so the thread is looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sought {
    Message(MessageId),
    /// The edit by `command`, which has the message that starts `run` say `text`.
    Edit {
        command: CommandId,
        run: RunId,
        text: String,
    },
}

/// The messages on their way, for as long as the window is open.
pub(super) struct Sending {
    sent: Vec<OnItsWay>,
    /// The number of the last one that left a composer. What comes back goes by it.
    last: u64,
}

struct OnItsWay {
    order: u64,
    /// The composer that it was sent from, and where that was.
    pane: Pane,
    place: DraftPlace,
    server: ServerKey,
    /// The connection that it went by. `None` while it waits.
    went: Option<ServerId>,
    /// The command whose answer is its own, or `None` where it starts a thread by a launch.
    command: Option<CommandId>,
    sent: Arc<Sent>,
    /// The previews of its images by their ids.
    previews: Vec<(String, Option<PictureId>)>,
    /// What the composer held, until the server has the message.
    typed: Option<Draft<File>>,
}

/// A message as it leaves its composer.
struct Leaves {
    pane: Pane,
    place: DraftPlace,
    typed: Draft<File>,
    sent: Sent,
    /// The provider instance that takes it.
    instance: Option<String>,
    command: Option<CommandId>,
    send: ToSend,
}

impl Sending {
    pub(super) fn none() -> Self {
        Self {
            sent: Vec::new(),
            last: 0,
        }
    }

    /// The number of what leaves a composer now.
    fn next_order(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    pub(super) fn files(&self) -> impl Iterator<Item = &File> {
        let typed = self.sent.iter().filter_map(|sent| sent.typed.as_ref());
        typed.flat_map(|typed| &typed.attachments)
    }

    /// The messages that the conversation of `thread` in `pane` shows.
    pub(super) fn shown(&self, pane: Pane, thread: Option<&ThreadId>) -> Outbox {
        Outbox::new(self.to(pane, thread).map(|sent| sent.sent.clone()))
    }

    /// The previews of their images.
    pub(super) fn previews(
        &self,
        pane: Pane,
        thread: Option<&ThreadId>,
    ) -> Vec<(String, Option<PictureId>)> {
        let sent = self.to(pane, thread);
        sent.flat_map(|sent| sent.previews.clone()).collect()
    }

    fn to<'a>(
        &'a self,
        pane: Pane,
        thread: Option<&'a ThreadId>,
    ) -> impl Iterator<Item = &'a OnItsWay> {
        let sent = self.sent.iter();
        sent.filter(move |sent| sent.pane == pane && Some(&sent.sent.thread) == thread)
    }

    /// Whether a message that the conversation of `thread` in `pane` shows is about to start a
    /// run, or to join one.
    pub(super) fn is_about_to_run(&self, pane: Pane, thread: Option<&ThreadId>) -> bool {
        self.to(pane, thread).any(|sent| !sent.sent.waits())
    }

    /// Lets go of what the server has, unless its conversation shows it until the server's
    /// copy does. `shows` says which thread each shows.
    pub(super) fn let_go(&mut self, shows: impl Fn(Pane) -> Option<ThreadId>) {
        self.sent.retain(|sent| {
            sent.typed.is_some() || shows(sent.pane).as_ref() == Some(&sent.sent.thread)
        });
    }

    /// The server's copies of these show.
    pub(super) fn settle(&mut self, messages: &[MessageId]) {
        self.sent
            .retain(|sent| !messages.contains(&sent.sent.message));
    }

    /// The server took a command, so nothing of a message that went by it comes back.
    fn taken(&mut self, is_it: impl Fn(&OnItsWay) -> bool) {
        for sent in self.sent.iter_mut().filter(|sent| is_it(sent)) {
            sent.typed = None;
        }
    }

    /// A message that waited goes to `server` now.
    pub(super) fn went(&mut self, message: &MessageId, server: ServerId) {
        let mut sent = self.sent.iter_mut();
        if let Some(sent) = sent.find(|sent| sent.sent.message == *message) {
            sent.went = Some(server);
        }
    }
}

impl State {
    /// Does what sending comes to for what the composer of `pane` holds. The cases are in
    /// this order, as each goes before those under it.
    pub(super) fn send_held(&mut self, pane: Pane, ask: SendAsk, now: Instant) -> Out {
        let mut out = Out::nothing();
        // What was drawn for another place, question or edit does nothing here.
        let question = self.on_screen.talks().of(pane).question();
        if self.draft_place(pane).as_ref() != Some(&ask.place)
            || question != ask.question
            || self.editing(pane) != ask.editing.as_ref()
        {
            return out;
        }
        let refused = self.send_as(pane, ask, now, &mut out);
        if let Err(why) = refused {
            self.on_screen.talks_mut().of_mut(pane).failure = Some(TalkFailure::Cannot(why));
        }
        out
    }

    fn send_as(
        &mut self,
        pane: Pane,
        ask: SendAsk,
        now: Instant,
        out: &mut Out,
    ) -> Result<(), CannotSend> {
        let SendAsk {
            place,
            question,
            editing,
            held,
            composed,
            follow_up,
            alternate,
            time,
        } = ask;
        let is_ready = |file: &File| matches!(file.state, FileState::Ready(_));
        let mut files = held.attachments.iter();
        if files.clone().any(|file| file.state == FileState::Preparing) {
            return Ok(());
        }
        let aside = aside::parse(&held.text).map(str::to_owned);
        if editing.is_some() {
            if aside.is_some() {
                return Err(CannotSend::SideChatNotQueued);
            }
            if !held.attachments.is_empty() {
                return Err(CannotSend::EditTakesNoFiles);
            }
            let command = self.edit_queued(pane, EditAsk::Save(held.text), out);
            self.send_from(pane, command, now, out);
            return Ok(());
        }
        // Even while a question waits, which stays for the thread.
        if let Some(asked) = aside {
            return self.ask_aside(pane, place, held, asked, (now, time), out);
        }
        if let Some(question) = question {
            let answer = AnswerAsk::Step {
                question,
                step: Step::Next,
                composed,
                files: held.attachments,
            };
            let command = self.answer(pane, answer, now, out);
            self.send_from(pane, command, now, out);
            return Ok(());
        }
        let talk = self.on_screen.talks().of(pane);
        let under_way = talk.facts().under_way;
        let can_steer = under_way.is_none_or(|run| run.can_steer);
        let mode = dispatch::resolve(under_way.is_some(), alternate, follow_up, can_steer);
        if held.text.trim().is_empty() && !files.any(is_ready) {
            // With nothing typed, the keys that would steer send the first message of the
            // queue, as upstream's do.
            let steers = alternate && mode == DispatchMode::Steer;
            let next = steers.then(|| talk.sends_next()).flatten();
            self.send_from(pane, next, now, out);
            return Ok(());
        }
        if self.servers.active().is_none() {
            return Err(CannotSend::NotConnected);
        }
        let leaves = match place {
            DraftPlace::Thread(thread) => self.message(pane, thread, held, mode, time).map(Ok),
            DraftPlace::NewSubagent(parent) => Some(self.first_of_subagent(parent, held, time)),
            DraftPlace::New(project) => Some(self.first_of_thread(project, held, time)),
        };
        if let Some(leaves) = leaves {
            let leaves = leaves?;
            let talk = self.on_screen.talks_mut().of_mut(pane);
            talk.failure = None;
            let thread = &leaves.sent.thread;
            if !matches!(leaves.place, DraftPlace::Thread(_)) {
                talk.launching = Some(thread.clone());
            }
            if let DraftPlace::New(project) = &leaves.place {
                // What the new thread's panel holds goes with the thread.
                let starts = PanelChange::Starts {
                    project: project.id.clone(),
                    thread: thread.clone(),
                };
                self.change_panels(starts, now);
            }
            out.effects.push(Effect::clear(pane));
            self.set_off(leaves, out);
        }
        Ok(())
    }

    fn send_from(&mut self, pane: Pane, command: Option<Command>, now: Instant, out: &mut Out) {
        if let Some(command) = command {
            self.on_screen.talks_mut().of_mut(pane).failure = None;
            self.send(command, Origin::Conversation, now, out);
        }
    }

    /// The message to `thread` with what the composer of `pane` held. It goes after the
    /// approvals that wait there are declined.
    fn message(
        &mut self,
        pane: Pane,
        thread: ThreadId,
        typed: Draft<File>,
        mode: DispatchMode,
        time: Timestamp,
    ) -> Option<Leaves> {
        let (text, attachments) = outgoing(&typed, &typed.text);
        self.message_of(pane, thread, typed, (text, attachments), mode, time)
    }

    fn message_of(
        &mut self,
        pane: Pane,
        thread: ThreadId,
        typed: Draft<File>,
        (text, attachments): (String, Vec<Outgoing>),
        mode: DispatchMode,
        time: Timestamp,
    ) -> Option<Leaves> {
        let command = send_message(thread.clone(), &text, !attachments.is_empty(), mode)?;
        let Command::MessageDispatch { message_id, .. } = &command else {
            unreachable!("a message goes as a message dispatch");
        };
        let intent = match mode {
            DispatchMode::Auto => Intent::Turn,
            DispatchMode::Steer => Intent::Steer,
            DispatchMode::Queue => Intent::Queue,
        };
        let sent = (thread.clone(), message_id.clone(), text);
        let sent = sent_message(sent, &typed, &attachments, intent, time);
        let settings = self.settings_for(&Target::Thread(thread.clone()));
        let before = self.on_screen.talks_mut().decline(&thread, &sent.message);
        Some(Leaves {
            pane,
            place: DraftPlace::Thread(thread),
            typed,
            sent,
            instance: settings.and_then(|(model, ..)| instance_of(&model)),
            command: Some(command.id().clone()),
            send: ToSend::Message {
                command: Box::new(command),
                attachments,
                before,
            },
        })
    }

    /// The message that starts a subagent of `parent`, whose tab becomes the subagent's.
    fn first_of_subagent(
        &mut self,
        parent: ThreadId,
        typed: Draft<File>,
        time: Timestamp,
    ) -> Result<Leaves, CannotSend> {
        if !typed.attachments.is_empty() {
            return Err(CannotSend::SubagentTakesNoFiles);
        }
        // Chips left of files no longer attached go as their names, as in any message.
        let (text, _) = outgoing(&typed, &typed.text);
        let command = new_id();
        let start = self.subagent_start(&parent, command.clone(), &text)?;
        let Command::SubagentStart {
            model_selection, ..
        } = &start
        else {
            unreachable!("a subagent starts by its own command, not {start:?}");
        };
        let instance = instance_of(model_selection);
        self.await_subagent(parent.clone(), &command);
        let sent = (
            started_subagent_thread(&command),
            started_subagent_message(&command),
            text,
        );
        let sent = sent_message(sent, &typed, &[], Intent::Turn, time);
        Ok(Leaves {
            pane: Pane::Beside,
            place: DraftPlace::NewSubagent(parent),
            typed,
            sent,
            instance,
            command: Some(command),
            send: ToSend::Message {
                command: Box::new(start),
                attachments: Vec::new(),
                before: Vec::new(),
            },
        })
    }

    /// The message that starts a thread in `project`. It has its ids here, so that it shows
    /// before the server starts the thread.
    fn first_of_thread(
        &self,
        project: ServerProject,
        typed: Draft<File>,
        time: Timestamp,
    ) -> Result<Leaves, CannotSend> {
        let (text, attachments) = outgoing(&typed, &typed.text);
        let launch = self.launch(project.id.clone(), &text, !attachments.is_empty())?;
        let sent = (
            launch.thread_id.clone(),
            launch.initial_message.message_id.clone(),
            text,
        );
        let sent = sent_message(sent, &typed, &attachments, Intent::Turn, time);
        Ok(Leaves {
            pane: Pane::Main,
            place: DraftPlace::New(project),
            typed,
            sent,
            instance: instance_of(&launch.model_selection),
            command: None,
            send: ToSend::Launch {
                launch: Box::new(launch),
                attachments,
            },
        })
    }

    /// What starts a thread in `project` with `text`, as the new thread on screen is set.
    fn launch(
        &self,
        project: ProjectId,
        text: &str,
        has_files: bool,
    ) -> Result<LaunchThread, CannotSend> {
        let server = self.servers.active().ok_or(CannotSend::NotConnected)?;
        let new = self.new_thread();
        let workspace =
            branches::strategy(new.choice(), new.refs()).ok_or(CannotSend::NoBaseBranch)?;
        let settings = self.settings_for(&Target::Draft(project.clone()));
        let (model, runtime, interaction) = settings.ok_or(CannotSend::NoModel)?;
        let providers = server.config().map_or(&[][..], |config| &config.providers);
        if !new_thread::permits_launch(&model, &runtime, providers) {
            return Err(CannotSend::ModeNotAllowed);
        }
        let settings = (model, runtime, interaction);
        // It says something, or it would not have come here.
        new_thread::launch(project, settings, workspace, text, has_files).ok_or(CannotSend::NoModel)
    }

    /// Has a message go, or wait where the server has no SDK for its provider yet.
    fn set_off(&mut self, leaves: Leaves, out: &mut Out) {
        let on_screen = self.servers.active_key().zip(self.servers.active());
        let Some((key, server)) = on_screen.map(|(key, server)| (key.clone(), server.id())) else {
            unreachable!("a message was made for the server on screen");
        };
        let Leaves {
            pane,
            place,
            typed,
            sent,
            instance,
            command,
            send,
        } = leaves;
        let images = typed.attachments.iter();
        let images = images.filter(|file| file.kind == Kind::Image);
        let (message, thread) = (sent.message.clone(), sent.thread.clone());
        let waits = instance.map(|instance| (self.turn_sdk(&key, &instance), instance));
        let waits = waits.filter(|(sdk, _)| *sdk != TurnSdk::Ready);
        let sending = self.window.sending_mut();
        let order = sending.next_order();
        sending.sent.push(OnItsWay {
            order,
            pane,
            place,
            server: key.clone(),
            went: waits.is_none().then_some(server),
            command,
            sent: Arc::new(sent),
            previews: images.map(|file| (file.id.clone(), file.preview)).collect(),
            typed: Some(typed),
        });
        let Some((sdk, instance)) = waits else {
            out.requests.push(Request::Send { server, send });
            return;
        };
        let held = HeldMessage {
            message,
            thread,
            send,
        };
        let waiting = self.window.held_messages_mut();
        waiting.hold(key.clone(), instance.clone(), sdk, held);
        if sdk == TurnSdk::Missing {
            let server = key;
            out.effects.push(Effect::AskForSdk { server, instance });
        }
    }

    /// Asks `asked`, what followed `/side` or `/btw`, in a new side chat beside the thread on
    /// screen.
    fn ask_aside(
        &mut self,
        pane: Pane,
        place: DraftPlace,
        typed: Draft<File>,
        asked: String,
        at: (Instant, Timestamp),
        out: &mut Out,
    ) -> Result<(), CannotSend> {
        let thread = match &place {
            DraftPlace::Thread(thread) => Some(thread.clone()),
            DraftPlace::New(_) | DraftPlace::NewSubagent(_) => None,
        };
        let row = thread.as_ref().and_then(|thread| self.row(thread));
        let supported = self.servers.active().and_then(Server::forks_side_chats);
        let blocked = blocked_on_screen(thread.as_ref(), row, pane == Pane::Beside, supported);
        let (Some(parent), None) = (thread, blocked) else {
            let why = blocked.unwrap_or(Blocked::NotStarted);
            return Err(CannotSend::SideChatBlocked(why));
        };
        self.start_side_chat(Fork::of(parent), at.0, out)
            .map_err(CannotSend::SideChatNotStarted)?;
        let order = self.window.sending_mut().next_order();
        self.on_screen.side_chats_mut().asks(Question {
            order,
            place,
            typed,
            asked,
            at,
        });
        self.on_screen.talks_mut().of_mut(pane).failure = None;
        out.effects.push(Effect::clear(pane));
        Ok(())
    }

    /// Sends the question of the side chat `side`, which is open, as its own first message.
    /// One that the server refuses goes back to the side chat's composer. `/side` alone opens
    /// it empty.
    pub(super) fn say_aside(
        &mut self,
        side: ThreadId,
        question: Question,
        now: Instant,
        out: &mut Out,
    ) {
        let Question {
            order: _,
            place: _,
            typed,
            asked,
            at: (asked_at, time),
        } = question;
        let since = now.saturating_duration_since(asked_at);
        let time = time.checked_add(since).unwrap_or(time);
        let message = outgoing(&typed, &asked);
        let typed = Draft {
            text: asked,
            attachments: typed.attachments,
        };
        let mode = DispatchMode::Auto;
        if let Some(leaves) = self.message_of(Pane::Beside, side, typed, message, mode, time) {
            self.set_off(leaves, out);
        }
    }

    /// `message` did not go, for whichever reason, so what it held goes back to where it was
    /// typed. Gives the conversation to say so in: that of its composer, where that is still
    /// there. `None` for one that no composer sent.
    pub(super) fn take_back(&mut self, message: &MessageId) -> Option<Option<Pane>> {
        let sent = &mut self.window.sending_mut().sent;
        let at = sent.iter().position(|sent| sent.sent.message == *message)?;
        let OnItsWay {
            order,
            pane,
            place,
            sent,
            typed,
            ..
        } = sent.remove(at);
        let talk = self.on_screen.talks_mut().of_mut(pane);
        talk.launching.take_if(|thread| *thread == sent.thread);
        let shows = self.draft_place(pane).as_ref() == Some(&place);
        if let Some(typed) = typed {
            self.give_draft_back(pane, place, (order, typed));
        }
        Some(shows.then_some(pane))
    }

    /// The server has the message that `command` sent.
    pub(super) fn message_taken(&mut self, command: &CommandId) {
        let sending = self.window.sending_mut();
        sending.taken(|sent| sent.command.as_ref() == Some(command));
        self.let_sent_go();
    }

    /// The server has started `thread` with its first message.
    pub(super) fn thread_launched(&mut self, thread: &ThreadId) {
        let sending = self.window.sending_mut();
        sending.taken(|sent| sent.command.is_none() && sent.sent.thread == *thread);
        self.let_sent_go();
    }

    /// Lets go of the messages that servers have and that no conversation shows.
    pub(super) fn let_sent_go(&mut self) {
        let talks = self.on_screen.talks();
        let shows = |pane| talks.of(pane).shows().cloned();
        self.window.sending_mut().let_go(shows);
    }

    /// Has the conversation in `pane`, whose thread just came, look for what went to it by a
    /// connection that is no more.
    pub(super) fn look_for_lost(&self, pane: Pane, out: &mut Out) {
        let Some(thread) = self.on_screen.talks().of(pane).thread() else {
            return;
        };
        let sent = self.window.sending().sent.iter();
        let lost = sent.filter(|sent| {
            sent.sent.thread == *thread && sent.typed.is_some() && self.is_lost(sent.went)
        });
        let messages = lost.map(|sent| Sought::Message(sent.sent.message.clone()));
        let is_lost = |went| self.is_lost(went);
        let edits = self.window.composers().lost_edits(thread, is_lost);
        let sought: Vec<Sought> = messages.chain(edits).collect();
        if !sought.is_empty() {
            out.effects.push(Effect::LookFor(pane, sought));
        }
    }

    /// The conversation looked for these, each of which it `has` or not.
    pub(super) fn looked_for(&mut self, looked: Vec<(Sought, bool)>) -> Out {
        let mut out = Out::nothing();
        for (sought, has) in looked {
            match sought {
                Sought::Message(message) if has => {
                    self.window
                        .sending_mut()
                        .taken(|sent| sent.sent.message == message);
                }
                Sought::Message(message) => {
                    self.tell_lost(|sent| sent.sent.message == message, &mut out);
                }
                Sought::Edit { command, .. } => self.edit_answered(&command, has, &mut out),
            }
        }
        self.let_sent_go();
        out
    }

    /// Looks for the threads that were to start on the server at `key` by a connection that is
    /// no more, once that lists all it has.
    pub(super) fn look_for_started(&mut self, key: &ServerKey, out: &mut Out) {
        let Some(server) = self.servers.get(key) else {
            return;
        };
        let shell = server.shell();
        if !shell.synchronized {
            return;
        }
        let sent = self.window.sending().sent.iter();
        let lost = sent.filter(|sent| {
            let starts = !matches!(sent.place, DraftPlace::Thread(_));
            starts && sent.server == *key && sent.typed.is_some() && self.is_lost(sent.went)
        });
        let lists = |thread: &ThreadId| shell.threads.iter().any(|row| row.id == *thread);
        let (started, missing): (Vec<_>, Vec<_>) = lost
            .map(|sent| (sent.sent.message.clone(), lists(&sent.sent.thread)))
            .partition(|(_, is_listed)| *is_listed);
        let is_in = |messages: &[(MessageId, bool)], sent: &OnItsWay| {
            messages
                .iter()
                .any(|(message, _)| *message == sent.sent.message)
        };
        self.window
            .sending_mut()
            .taken(|sent| is_in(&started, sent));
        self.let_sent_go();
        self.tell_lost(|sent| is_in(&missing, sent), out);
    }

    /// Whether nobody hears any more how what `went` by a connection ended, as the window does
    /// not follow that now. One that it follows still answers, also while another server is on
    /// screen, or the same one by another address.
    fn is_lost(&self, went: Option<ServerId>) -> bool {
        went.is_some_and(|went| self.key_of(went).is_none())
    }

    /// Has the window say that these messages did not go, which has them come back.
    fn tell_lost(&self, is_it: impl Fn(&OnItsWay) -> bool, out: &mut Out) {
        let sent = self.window.sending().sent.iter();
        out.effects
            .extend(sent.filter(|sent| is_it(sent)).map(|sent| {
                Effect::HeldBack(HeldBack {
                    server: sent.server.clone(),
                    messages: vec![(sent.sent.message.clone(), sent.sent.thread.clone())],
                    why: Unsent::Disconnected,
                })
            }));
    }
}

/// What goes with `text` of what a composer held, and the text as it goes.
fn outgoing(typed: &Draft<File>, text: &str) -> (String, Vec<Outgoing>) {
    ComposerAttachments::from_items(typed.attachments.clone()).outgoing(text)
}

fn sent_message(
    (thread, message, text): (ThreadId, MessageId, String),
    typed: &Draft<File>,
    outgoing: &[Outgoing],
    intent: Intent,
    time: Timestamp,
) -> Sent {
    let files = typed.attachments.iter();
    // The chips go in the order of the ready attachments.
    let ready: Vec<&File> = files
        .filter(|file| matches!(file.state, FileState::Ready(_)))
        .collect();
    let chips = outgoing.iter().map(|outgoing| outgoing.chip.clone());
    let context = ready.iter().zip(chips);
    let context = context.filter_map(|(file, chip)| Some(chip?.record(file.id.clone())));
    let attachments = ready.iter().map(|file| LocalAttachment {
        id: file.id.clone(),
        name: file.name.clone(),
        image: file.kind == Kind::Image,
    });
    let attachments = attachments.collect();
    Sent::new(thread, message, text, attachments, intent, time.to_string())
        .with_context(context.collect())
}

/// The provider instance a model selection names.
fn instance_of(model: &ModelSelection) -> Option<String> {
    model.0.get("instanceId")?.as_str().map(str::to_owned)
}
