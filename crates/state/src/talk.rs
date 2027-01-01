//! The two conversations, the one on screen and the one beside it in the panel: which each
//! is, what failed there last and what its composer suggests. What goes with its stream is in
//! [`OnStream`].

use std::collections::HashSet;
use std::sync::Arc;

use jiff::Timestamp;
use tern_composer::attachments::AttachError;
use tern_composer::command::send_queued_now;
use tern_composer::drafts::Draft;
use tern_composer::shown::Shown;
use tern_conversation::QueuedText;
use tern_conversation::context::ContextUsage;
use tern_conversation::facts::{Facts, Silence};
use tern_conversation::limit_recovery::{Recovery, recovery};
use tern_conversation::outbox::Outbox;
use tern_core::Instant;
use tern_core::command::{Attempt, stop_thread};
use tern_protocol::attachments::Attachment;
use tern_protocol::command::Command;
use tern_protocol::ids::{CommandId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId};
use tern_protocol::shell::ThreadShell;
use tern_protocol::thread::PromptSuggestion;
use tern_sidebar::awaited::Origin;

use super::answers::{AnswerAsk, Answers, File, QuestionKey, ShownQuestion, To};
use super::answers_left::AnswersLeft;
use super::beside::Beside;
use super::drafts::{DraftPlace, EditAsk, PicksFor, QueueNotice};
use super::on_stream::{OnStream, StreamId};
use super::pictures::PictureId;
use super::place::Place;
use super::sending::{CannotSend, SendAsk, Sought};
use super::{Effect, Out, Server, ServerId, State};

/// Which of the two conversations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pane {
    /// That of the thread or the new thread on screen.
    Main,
    /// The one beside it in the panel.
    Beside,
}

/// What a conversation is of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Of {
    Nothing,
    Thread(ThreadId),
    /// The new thread that is about to start in this project.
    New(ProjectId),
    /// The new subagent that is about to start from this thread.
    NewSubagent(ThreadId),
}

/// What lasts until a conversation is of something else.
pub(super) struct Talk {
    of: Of,
    /// What became of the last edit of a queued message.
    pub(super) queue_notice: Option<QueueNotice>,
    /// The thread that its first message is starting, which it shows as it will be.
    pub(super) launching: Option<ThreadId>,
    /// What failed there last, until the user goes on.
    pub(super) failure: Option<TalkFailure>,
    /// The provider's guess at the next prompt.
    suggestion: Option<PromptSuggestion>,
    /// The run whose suggestion the user put away.
    dismissed: Option<RunId>,
    limit: LimitNotice,
    on_stream: OnStream,
}

/// What the notice of a usage limit says, and when that reads differently.
struct LimitNotice {
    says: Option<Recovery>,
    changes: Option<Instant>,
}

/// What a conversation says above its composer that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TalkFailure {
    /// What it was meant to do, and why it failed.
    Of(Attempt, String),
    /// What its composer holds cannot go, so it holds that still.
    Cannot(CannotSend),
    /// A new thread did not start, as the folder of its project is not there.
    NoFolder(String),
}

/// What becomes of a conversation.
pub enum TalkChange {
    /// It says this of itself, which is something else than it said last.
    Told { stream: StreamId, facts: Facts },
    /// The user asks this of it, as it was drawn. It is dropped once its stream started over.
    Asked { stream: StreamId, ask: TalkAsk },
    /// The same about a queued message in its composer.
    Edit { stream: StreamId, ask: EditAsk },
    /// The provider of the thread on screen guesses this next prompt, or no more any.
    Suggested {
        thread: ThreadId,
        suggestion: Option<PromptSuggestion>,
    },
    /// The conversation says that this failed.
    Failed { pane: Pane, failure: TalkFailure },
    /// The user sends what a composer holds.
    Send { pane: Pane, ask: Box<SendAsk> },
    /// The server's copies of these messages show.
    Echoed(Vec<MessageId>),
    /// The conversation looked for these ([`Effect::LookFor`]), and says of each whether it
    /// has it.
    LookedFor(Vec<(Sought, bool)>),
    /// The composer goes `from` where it was, with what it `held` there, to where the
    /// conversation is now. It gets what is kept for that
    /// ([`Reply::Draft`](super::Reply::Draft)).
    Turned {
        pane: Pane,
        from: Option<DraftPlace>,
        held: Draft<File>,
    },
    /// The composer of `pane`, which holds `text` and the files of these ids, takes what came
    /// back to it ([`Effect::DraftBack`]). [`Reply::Returned`](super::Reply::Returned) says
    /// where that goes.
    BringBack {
        pane: Pane,
        text: String,
        files: Vec<String>,
    },
    /// The composer of `pane` holds this text of an edit whose message left the queue
    /// ([`Effect::EditOvertaken`]).
    EditOvertaken { pane: Pane, text: String },
    /// The user picked files of these names, in the dialog that asked for them
    /// ([`State::picks_for`]). [`Reply::Picked`](super::Reply::Picked) says what takes them.
    Picked { picks: PicksFor, names: Vec<String> },
    /// A file that left its composer as it was still read is read to its end.
    FileRead {
        file: String,
        result: Result<Arc<Attachment>, AttachError>,
        preview: Option<PictureId>,
    },
}

/// What a composer is to hold now.
#[derive(Debug)]
pub struct Compose {
    pub pane: Pane,
    /// The text in place of the one there, or `None` to leave that.
    pub text: Option<String>,
    /// The same for the files.
    pub files: Option<Vec<File>>,
}

/// What the user asks of a conversation.
#[derive(Clone)]
pub enum TalkAsk {
    /// To stop its thread.
    Stop,
    /// To send this, which was made from its items.
    Send(Box<Command>),
    /// To send the queued message that starts this run now.
    SendQueued(RunId),
    /// The same of the first one in the queue.
    SendNext,
    /// They attach files, so what failed before is over, but that the folder is not there.
    Attach,
    /// To put away what is suggested after this run.
    Dismiss(RunId),
    /// It cannot do this, and says why.
    Fail(Attempt, String),
    /// Something about the approvals and the questions that wait there.
    Answer(AnswerAsk),
}

/// What the first message of an empty conversation starts.
#[derive(Debug, Clone, PartialEq)]
pub enum Starts {
    /// A thread in the project of this title. Whether it can start without one says `or_none`.
    InProject {
        title: String,
        or_none: bool,
    },
    WithoutProject,
    /// A subagent of this thread, while the server lists it.
    Subagent(Option<Box<ThreadShell>>),
}

/// What a conversation draws of that, besides the items of its thread.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownTalk {
    /// Its thread as the server lists it, which says when its usage limit resets.
    pub row: Option<ThreadShell>,
    pub failure: Option<TalkFailure>,
    /// The agent of its run by the name the user gave it, while it does not answer.
    pub silence: Option<Silence>,
    /// What its composer goes by.
    pub composer: Shown,
    /// The question that waits for its answer in the composer.
    pub question: Option<ShownQuestion>,
    /// The requests whose answers are on their way.
    pub responding: HashSet<RuntimeRequestId>,
    /// What became of the last edit, where its message left the queue.
    pub queue_notice: Option<QueueNotice>,
    /// What its first message starts, where there is no thread yet.
    pub starts: Option<Starts>,
    /// While its thread is at work, another number each second, as it says for how long.
    pub seconds: Option<u64>,
    /// While a usage limit holds its thread, when the notice of it reads differently, and
    /// another number each half minute, as the day that the notice names can be over.
    pub limit: Option<(Option<Instant>, u64)>,
    /// Whether the user can go back to an earlier message.
    pub can_rewind: bool,
    /// The messages on their way that show in it.
    pub sending: Outbox,
    /// The previews of their images, by the ids they have there.
    pub previews: Vec<(String, Option<PictureId>)>,
}

impl ShownTalk {
    /// That of a conversation of nothing.
    pub fn nothing() -> Self {
        Self {
            row: None,
            failure: None,
            silence: None,
            composer: Shown::nothing(),
            question: None,
            responding: HashSet::new(),
            queue_notice: None,
            starts: None,
            seconds: None,
            limit: None,
            can_rewind: true,
            sending: Outbox::default(),
            previews: Vec::new(),
        }
    }
}

/// The conversation that a view has to show: another stream has it start over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenTalk {
    pub thread: Option<ThreadId>,
    pub stream: StreamId,
    /// Where what its composer holds belongs.
    pub place: Option<DraftPlace>,
}

impl Talk {
    fn new(of: Of) -> Self {
        Self {
            of,
            failure: None,
            suggestion: None,
            dismissed: None,
            limit: LimitNotice {
                says: None,
                changes: None,
            },
            queue_notice: None,
            launching: None,
            on_stream: OnStream::new(),
        }
    }

    pub(super) fn of(&self) -> &Of {
        &self.of
    }

    pub(super) fn facts(&self) -> &Facts {
        self.on_stream.facts()
    }

    pub(super) fn answers(&self) -> &Answers {
        self.on_stream.answers()
    }

    /// Whether a stop went out and the run has not ended yet.
    pub(super) fn is_stopping(&self) -> bool {
        self.on_stream.stopping()
    }

    /// The question that shows.
    pub(super) fn question(&self) -> Option<QuestionKey> {
        let shown = self.on_stream.answers().shown(self.facts())?;
        Some(shown.active.key())
    }

    /// Whether one shows that can still be answered, also while its answer is on its way.
    pub(super) fn takes_answer(&self) -> bool {
        let shown = self.on_stream.answers().shown(self.facts());
        shown.is_some_and(|shown| shown.active.can_respond)
    }

    /// Whether something showed or was answered as the stream before ended, and the thread is
    /// not there again to say what waits.
    pub(super) fn has_carried(&self) -> bool {
        self.on_stream.answers().has_carried()
    }

    /// The thread whose messages it shows.
    pub(super) fn shows(&self) -> Option<&ThreadId> {
        self.thread().or(self.launching.as_ref())
    }

    pub(super) fn thread(&self) -> Option<&ThreadId> {
        match &self.of {
            Of::Thread(thread) => Some(thread),
            Of::Nothing | Of::New(_) | Of::NewSubagent(_) => None,
        }
    }

    /// What sends `message`, which waits in the queue, now, if it can go.
    fn sends_now(&self, message: &QueuedText) -> Option<Command> {
        send_queued_now(self.thread()?.clone(), message)
    }

    /// The same of the first one that waits.
    pub(super) fn sends_next(&self) -> Option<Command> {
        self.sends_now(self.facts().queued.first()?)
    }

    /// The suggestion, while it is for the latest run and that waits for the next prompt.
    pub(super) fn offered(&self) -> Option<&PromptSuggestion> {
        self.suggestion.as_ref().filter(|suggestion| {
            let run = Some(&suggestion.run_id);
            run == self.on_stream.facts().completed.as_ref()
                && run != self.dismissed.as_ref()
                && !suggestion.text.trim().is_empty()
        })
    }
}

/// Both of them.
pub(super) struct Talks {
    main: Talk,
    beside: Talk,
}

/// What keeps the answers of a thread that a conversation is no longer of, which was of
/// `server`.
pub(super) struct Keeps<'a> {
    pub(super) left: &'a mut AnswersLeft,
    pub(super) server: Option<ServerId>,
}

impl Talks {
    pub(super) fn none() -> Self {
        Self {
            main: Talk::new(Of::Nothing),
            beside: Talk::new(Of::Nothing),
        }
    }

    /// Has the conversation in `pane` be of this, with what was given there before.
    fn turn(&mut self, pane: Pane, of: Of, keeps: Keeps<'_>) {
        let Keeps { left, server } = keeps;
        let talk = self.of_mut(pane);
        if talk.of == of {
            return;
        }
        let before = std::mem::replace(talk, Talk::new(of));
        if let Of::Thread(thread) = before.of
            && let Some(answers) = before.on_stream.leave()
        {
            left.keep(pane, thread, answers, server);
        }
        let back = talk.thread().and_then(|thread| left.take(pane, thread));
        if let Some(answers) = back {
            talk.on_stream = OnStream::come_back(answers);
        }
    }

    pub(super) fn of(&self, pane: Pane) -> &Talk {
        match pane {
            Pane::Main => &self.main,
            Pane::Beside => &self.beside,
        }
    }

    pub(super) fn of_mut(&mut self, pane: Pane) -> &mut Talk {
        match pane {
            Pane::Main => &mut self.main,
            Pane::Beside => &mut self.beside,
        }
    }

    fn both_mut(&mut self) -> [(Pane, &mut Talk); 2] {
        [
            (Pane::Main, &mut self.main),
            (Pane::Beside, &mut self.beside),
        ]
    }

    fn on(&mut self, stream: StreamId) -> Option<(Pane, &mut Talk)> {
        let mut talks = self.both_mut().into_iter();
        talks.find(|(_, talk)| talk.on_stream.id() == stream)
    }

    /// The server refused `command`. The composer whose answer that was gets it back.
    pub(super) fn refused(&mut self, command: &CommandId, out: &mut Out) {
        for (pane, talk) in self.both_mut() {
            if talk.on_stream.refused(command) {
                out.effects.push(Effect::AnswerRefused(pane));
            }
        }
    }

    /// Declines the approvals that wait in `thread` and can be answered, as `message` goes to
    /// it in their place.
    pub(super) fn decline(&mut self, thread: &ThreadId, message: &MessageId) -> Vec<Command> {
        let mut talks = self.both_mut().into_iter().map(|(_, talk)| talk);
        let talk = talks.find(|talk| talk.thread() == Some(thread));
        talk.map_or_else(Vec::new, |talk| {
            let (answers, facts) = talk.on_stream.answers_mut();
            answers.decline(facts, thread, message)
        })
    }

    pub(super) fn message_refused(&mut self, message: &MessageId) {
        for (_, talk) in self.both_mut() {
            talk.on_stream.answers_mut().0.message_refused(message);
        }
    }

    /// When a composer goes on from the question that a single choice was picked for.
    pub(super) fn choice_ends(&self) -> Option<Instant> {
        let ends = [&self.main, &self.beside].map(|talk| talk.on_stream.answers().moves_on());
        ends.into_iter().flatten().min()
    }

    pub(super) fn end_choices(&mut self, now: Instant, out: &mut Out) {
        for (pane, talk) in self.both_mut() {
            let (answers, facts) = talk.on_stream.answers_mut();
            if answers.end_choice(facts, now) {
                out.effects.push(Effect::AnswerOn(pane));
            }
        }
    }

    /// The files they keep off the screen.
    pub(super) fn files(&self) -> impl Iterator<Item = &File> {
        let talks = [&self.main, &self.beside].into_iter();
        talks.flat_map(|talk| talk.on_stream.answers().files())
    }

    fn file_mut(&mut self, id: &str) -> Option<&mut File> {
        let talks = [&mut self.main, &mut self.beside].into_iter();
        let mut answers = talks.map(|talk| talk.on_stream.answers_mut().0);
        answers.find_map(|answers| answers.file_mut(id))
    }

    /// The window is at `place`. A new thread keeps its conversation while the window is
    /// nowhere, as it is for a moment as the same one is begun again.
    pub(super) fn go(&mut self, place: &Place, keeps: Keeps<'_>) {
        let of = match place {
            Place::Nothing if matches!(self.main.of, Of::New(_)) => return,
            Place::Nothing => Of::Nothing,
            Place::Thread(on) => Of::Thread(on.id().clone()),
            Place::Draft(draft) => Of::New(draft.project().clone()),
        };
        self.turn(Pane::Main, of, keeps);
    }

    pub(super) fn show_beside(&mut self, shows: &Beside, keeps: Keeps<'_>) {
        let of = match shows {
            Beside::Nothing => Of::Nothing,
            Beside::Thread(thread) => Of::Thread(thread.clone()),
            Beside::NewSubagent(parent) => Of::NewSubagent(parent.clone()),
        };
        self.turn(Pane::Beside, of, keeps);
    }

    /// The next connection sends the threads anew, from a snapshot.
    pub(super) fn start_over(&mut self) {
        self.main.on_stream.start_over();
        self.beside.on_stream.start_over();
    }

    /// A project is no longer in the folder `old`, so nothing did not start for want of it.
    pub(super) fn folder_changed(&mut self, old: &str) {
        for talk in [&mut self.main, &mut self.beside] {
            let is_of = |failure: &mut TalkFailure| matches!(failure, TalkFailure::NoFolder(folder) if folder == old);
            talk.failure.take_if(is_of);
        }
    }

    /// When the notice of a usage limit reads differently.
    pub(super) fn limit_changes(&self) -> Option<Instant> {
        let changes = [&self.main, &self.beside].map(|talk| talk.limit.changes);
        changes.into_iter().flatten().min()
    }

    /// Looks for the next time after `time`, which is `now`, where one is over.
    pub(super) fn end_limits(&mut self, now: Instant, time: Timestamp) {
        for talk in [&mut self.main, &mut self.beside] {
            if talk.limit.changes.is_some_and(|at| at <= now) {
                talk.limit.changes = next_change(talk.limit.says.as_ref(), now, time);
            }
        }
    }
}

fn next_change(says: Option<&Recovery>, now: Instant, time: Timestamp) -> Option<Instant> {
    let at = says?.next_change(time)?;
    Some(now + at.duration_since(time).unsigned_abs())
}

impl State {
    /// The pictures that the window has to hold.
    pub fn pictures(&self) -> HashSet<PictureId> {
        let files = self.on_screen.talks().files();
        let files = files.chain(self.window.answers_left().files());
        let files = files.chain(self.window.composers().files());
        let files = files.chain(self.window.sending().files());
        let files = files.chain(self.on_screen.side_chats().files());
        files.filter_map(|file| file.preview).collect()
    }

    pub(super) fn change_talk(&mut self, change: TalkChange, now: Instant) -> Out {
        let mut out = Out::nothing();
        let talks = self.on_screen.talks_mut();
        match change {
            TalkChange::Told { stream, facts } => {
                if let Some((pane, talk)) = talks.on(stream) {
                    let came = facts.loaded && !talk.facts().loaded;
                    let carried = talk.on_stream.hear(facts);
                    let carried =
                        carried.map(|(question, was)| Effect::AnswerCarried(pane, question, was));
                    out.effects.extend(carried);
                    self.look_at_edit(pane, &mut out);
                    if came {
                        self.look_for_lost(pane, &mut out);
                    }
                }
            }
            TalkChange::Asked { stream, ask } => {
                let server = self.servers.active().map(Server::id);
                if let Some((pane, talk)) = talks.on(stream)
                    && let Some(command) = talk.ask(ask, pane, server, now, &mut out)
                {
                    self.send(command, Origin::Conversation, now, &mut out);
                }
            }
            TalkChange::Edit { stream, ask } => {
                if let Some((pane, _)) = talks.on(stream)
                    && let Some(command) = self.edit_queued(pane, ask, &mut out)
                {
                    self.on_screen.talks_mut().of_mut(pane).failure = None;
                    self.send(command, Origin::Conversation, now, &mut out);
                }
            }
            TalkChange::Suggested { thread, suggestion } => {
                let main = talks.of_mut(Pane::Main);
                if main.thread() == Some(&thread) {
                    main.suggestion = suggestion;
                }
            }
            TalkChange::Failed { pane, failure } => talks.of_mut(pane).failure = Some(failure),
            TalkChange::Send { pane, ask } => return self.send_held(pane, *ask, now),
            TalkChange::Echoed(messages) => self.window.sending_mut().settle(&messages),
            TalkChange::LookedFor(looked) => return self.looked_for(looked),
            TalkChange::Turned { pane, from, held } => return self.turn_composer(pane, from, held),
            TalkChange::BringBack { pane, text, files } => {
                return self.bring_draft_back(pane, &text, files);
            }
            TalkChange::Picked { picks, names } => return self.take_picked(picks, &names),
            TalkChange::EditOvertaken { pane, text } => return self.end_overtaken(pane, &text),
            TalkChange::FileRead {
                file,
                result,
                preview,
            } => {
                let (composers, left) = self.window.holds_files();
                let kept = composers.file_mut(&file).or_else(|| left.file_mut(&file));
                if let Some(file) = kept.or_else(|| talks.file_mut(&file)) {
                    file.complete(result, preview);
                }
            }
        }
        out
    }

    /// Whether the notice of a usage limit is another since the last update of the window, so
    /// that [`Input::UpdateEnded`](super::Input::UpdateEnded) is to come.
    pub(super) fn limits_lag(&self) -> bool {
        let lags = |pane| self.limit_of(pane) != self.on_screen.talks().of(pane).limit.says;
        lags(Pane::Main) || lags(Pane::Beside)
    }

    fn limit_of(&self, pane: Pane) -> Option<Recovery> {
        recovery(self.row(self.on_screen.talks().of(pane).thread()?)?)
    }

    /// Notes when the notice of a usage limit reads differently, which goes by the computer's
    /// clock.
    pub(super) fn follow_limit_notices(&mut self, now: Instant, time: Timestamp) {
        for pane in [Pane::Main, Pane::Beside] {
            let says = self.limit_of(pane);
            let limit = &mut self.on_screen.talks_mut().of_mut(pane).limit;
            if limit.says != says {
                limit.changes = next_change(says.as_ref(), now, time);
                limit.says = says;
            }
        }
    }

    fn starts(&self, of: &Of) -> Option<Starts> {
        match of {
            Of::Nothing | Of::Thread(_) => None,
            Of::New(project) => {
                let server = self.servers.active()?;
                let mut projects = server.shell().projects.iter();
                let row = projects.find(|row| row.id == *project)?;
                Some(if server.is_no_project(row) {
                    Starts::WithoutProject
                } else {
                    Starts::InProject {
                        title: row.title.clone(),
                        or_none: server.offers_no_project(),
                    }
                })
            }
            Of::NewSubagent(parent) => {
                let row = self.row(parent).cloned().map(Box::new);
                Some(Starts::Subagent(row))
            }
        }
    }

    /// The conversation that has `thread` open, if one does.
    pub fn pane_of(&self, thread: &ThreadId) -> Option<Pane> {
        let talks = self.on_screen.talks();
        let mut panes = [Pane::Beside, Pane::Main].into_iter();
        panes.find(|pane| talks.of(*pane).thread() == Some(thread))
    }

    /// How full the model's context is, as the main conversation says.
    pub fn context_usage(&self) -> Option<&ContextUsage> {
        self.on_screen
            .talks()
            .of(Pane::Main)
            .facts()
            .context
            .as_ref()
    }

    /// Whether a conversation says for how long its thread has been at work.
    pub(super) fn says_it_works(&self) -> bool {
        let mut panes = [Pane::Main, Pane::Beside].into_iter();
        panes.any(|pane| self.is_working(pane))
    }

    /// Does what the user asks about what waits in `pane`, and gives the command that answers
    /// an approval.
    pub(super) fn answer(
        &mut self,
        pane: Pane,
        ask: AnswerAsk,
        now: Instant,
        out: &mut Out,
    ) -> Option<Command> {
        let server = self.servers.active().map(Server::id);
        let talk = self.on_screen.talks_mut().of_mut(pane);
        talk.ask(TalkAsk::Answer(ask), pane, server, now, out)
    }

    /// The conversations there have to be, the main one first.
    pub(super) fn open_talks(&self) -> [OpenTalk; 2] {
        [Pane::Main, Pane::Beside].map(|pane| self.talk(pane))
    }

    /// What `pane` has to show.
    pub fn talk(&self, pane: Pane) -> OpenTalk {
        let talk = self.on_screen.talks().of(pane);
        OpenTalk {
            thread: talk.thread().cloned(),
            stream: talk.on_stream.id(),
            place: self.draft_place(pane),
        }
    }

    fn silence(&self, talk: &Talk) -> Option<Silence> {
        let mut silence = talk.facts().silence.clone()?;
        let models = self.servers.active().and_then(Server::models);
        if let Some(name) = models.and_then(|models| models.provider_name(&silence.agent)) {
            silence.agent = name.to_owned();
        }
        Some(silence)
    }

    /// What each conversation draws, the main one first, which work in these `folders`.
    pub(super) fn shown_talks(&self, folders: [Option<&str>; 2]) -> [ShownTalk; 2] {
        let [main, beside] = folders;
        [(Pane::Main, main), (Pane::Beside, beside)].map(|(pane, folder)| {
            let (talk, clock) = (self.on_screen.talks().of(pane), self.window.clock());
            let limit = talk.limit.says.as_ref();
            ShownTalk {
                row: talk.thread().and_then(|thread| self.row(thread)).cloned(),
                failure: talk.failure.clone(),
                silence: self.silence(talk),
                composer: self.shown_composer(pane, folder),
                question: talk.on_stream.answers().shown(talk.on_stream.facts()),
                responding: talk.on_stream.answers().responding(),
                queue_notice: talk.queue_notice,
                starts: self.starts(talk.of()),
                seconds: self.is_working(pane).then(|| clock.seconds()),
                can_rewind: self.can_rewind(pane),
                limit: limit.map(|_| (talk.limit.changes, clock.half_minutes())),
                sending: self.window.sending().shown(pane, talk.shows()),
                previews: self.window.sending().previews(pane, talk.shows()),
            }
        })
    }
}

impl Talk {
    /// Does what the user asks, and gives the command that calls for.
    fn ask(
        &mut self,
        ask: TalkAsk,
        pane: Pane,
        server: Option<ServerId>,
        now: Instant,
        out: &mut Out,
    ) -> Option<Command> {
        match ask {
            TalkAsk::Stop => {
                if self.on_stream.stopping() {
                    return None;
                }
                let stop = stop_thread(self.thread()?.clone());
                self.on_stream.stop(stop.id().clone());
                self.failure = None;
                Some(stop)
            }
            TalkAsk::Send(command) => {
                self.failure = None;
                Some(*command)
            }
            TalkAsk::SendQueued(run) => {
                let mut queued = self.facts().queued.iter();
                let send = self.sends_now(queued.find(|message| message.run == run)?)?;
                self.failure = None;
                Some(send)
            }
            TalkAsk::SendNext => {
                let send = self.sends_next()?;
                self.failure = None;
                Some(send)
            }
            TalkAsk::Attach => {
                self.failure
                    .take_if(|failure| matches!(failure, TalkFailure::Of(..)));
                None
            }
            TalkAsk::Dismiss(run) => {
                self.dismissed = Some(run);
                None
            }
            TalkAsk::Fail(attempt, reason) => {
                self.failure = Some(TalkFailure::Of(attempt, reason));
                None
            }
            TalkAsk::Answer(ask) => {
                let thread = self.thread()?.clone();
                let to = To {
                    pane,
                    server: server?,
                    thread: &thread,
                };
                let (answers, facts) = self.on_stream.answers_mut();
                let answer = answers.ask(ask, facts, to, now, out);
                if answer.is_some() || !out.requests.is_empty() {
                    self.failure = None;
                }
                answer
            }
        }
    }
}
