//! The two conversations, the one on screen and the one beside it in the panel: which each
//! is, what failed there last and what its composer suggests. What goes with its stream is in
//! [`OnStream`].

use std::time::Instant;

use jiff::Timestamp;
use tern_conversation::facts::Facts;
use tern_conversation::limit_recovery::{Recovery, recovery};
use tern_core::command::{Attempt, stop_thread};
use tern_protocol::command::Command;
use tern_protocol::ids::{ProjectId, RunId, ThreadId};
use tern_protocol::shell::ThreadShell;
use tern_protocol::thread::PromptSuggestion;
use tern_sidebar::awaited::Origin;

use super::beside::Beside;
use super::on_stream::{OnStream, StreamId};
use super::place::Place;
use super::{Out, State};

/// Which of the two conversations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    /// That of the thread or the new thread on screen.
    Main,
    /// The one beside it in the panel.
    Beside,
}

/// What a conversation is of.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Of {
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
    /// What failed there last, until the user goes on.
    failure: Option<TalkFailure>,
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
    /// A new thread did not start, as the folder of its project is not there.
    NoFolder(String),
}

/// What becomes of a conversation.
pub enum TalkChange {
    /// It says this of itself, which is something else than it said last.
    Told { stream: StreamId, facts: Facts },
    /// The user asks this of it, as it was drawn. It is dropped once its stream started over.
    Asked { stream: StreamId, ask: TalkAsk },
    /// The provider of the thread on screen guesses this next prompt, or no more any.
    Suggested {
        thread: ThreadId,
        suggestion: Option<PromptSuggestion>,
    },
    /// The conversation says that this failed.
    Failed { pane: Pane, failure: TalkFailure },
    /// The server on screen refused a command for this thread.
    Refused(ThreadId),
}

/// What the user asks of a conversation.
#[derive(Clone)]
pub enum TalkAsk {
    /// To stop its thread.
    Stop,
    /// To send this, which was made from its items.
    Send(Box<Command>),
    /// They sent something else from it, so what failed before is over.
    GoOn,
    /// The same as they attach files, which leaves that the folder is not there.
    Attach,
    /// To put away what is suggested after this run.
    Dismiss(RunId),
    /// It cannot do this, and says why.
    Fail(Attempt, String),
}

/// What a conversation draws of that, besides the items of its thread.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownTalk {
    /// Its thread as the server lists it, which says when its usage limit resets.
    pub row: Option<ThreadShell>,
    pub failure: Option<TalkFailure>,
    /// The next prompt to offer.
    pub suggestion: Option<PromptSuggestion>,
    /// Whether a stop went out and the run has not ended yet.
    pub stopping: bool,
}

impl ShownTalk {
    /// That of a conversation of nothing.
    pub fn nothing() -> Self {
        Self {
            row: None,
            failure: None,
            suggestion: None,
            stopping: false,
        }
    }
}

/// The conversation that a view has to show: another stream has it start over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenTalk {
    pub thread: Option<ThreadId>,
    pub stream: StreamId,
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
            on_stream: OnStream::new(),
        }
    }

    fn turn_to(&mut self, of: Of) {
        if self.of != of {
            *self = Self::new(of);
        }
    }

    pub(super) fn thread(&self) -> Option<&ThreadId> {
        match &self.of {
            Of::Thread(thread) => Some(thread),
            Of::Nothing | Of::New(_) | Of::NewSubagent(_) => None,
        }
    }

    /// The suggestion, while it is for the latest run and that waits for the next prompt.
    fn offered(&self) -> Option<&PromptSuggestion> {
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

impl Talks {
    pub(super) fn none() -> Self {
        Self {
            main: Talk::new(Of::Nothing),
            beside: Talk::new(Of::Nothing),
        }
    }

    pub(super) fn of(&self, pane: Pane) -> &Talk {
        match pane {
            Pane::Main => &self.main,
            Pane::Beside => &self.beside,
        }
    }

    fn of_mut(&mut self, pane: Pane) -> &mut Talk {
        match pane {
            Pane::Main => &mut self.main,
            Pane::Beside => &mut self.beside,
        }
    }

    fn on(&mut self, stream: StreamId) -> Option<&mut Talk> {
        let mut talks = [&mut self.main, &mut self.beside].into_iter();
        talks.find(|talk| talk.on_stream.id() == stream)
    }

    /// The window is at `place`. A new thread keeps its conversation while the window is
    /// nowhere, as it is for a moment as the same one is begun again.
    pub(super) fn go(&mut self, place: &Place) {
        let of = match place {
            Place::Nothing if matches!(self.main.of, Of::New(_)) => return,
            Place::Nothing => Of::Nothing,
            Place::Thread(on) => Of::Thread(on.id().clone()),
            Place::Draft(draft) => Of::New(draft.project().clone()),
        };
        self.main.turn_to(of);
    }

    pub(super) fn show_beside(&mut self, shows: &Beside) {
        self.beside.turn_to(match shows {
            Beside::Nothing => Of::Nothing,
            Beside::Thread(thread) => Of::Thread(thread.clone()),
            Beside::NewSubagent(parent) => Of::NewSubagent(parent.clone()),
        });
    }

    /// The next connection sends the threads anew, from a snapshot.
    pub(super) fn start_over(&mut self) {
        self.main.on_stream = OnStream::new();
        self.beside.on_stream = OnStream::new();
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
    pub(super) fn change_talk(&mut self, change: TalkChange, now: Instant) -> Out {
        let mut out = Out::nothing();
        let talks = self.on_screen.talks_mut();
        match change {
            TalkChange::Told { stream, facts } => {
                if let Some(talk) = talks.on(stream) {
                    talk.on_stream.hear(facts);
                }
            }
            TalkChange::Asked { stream, ask } => {
                if let Some(talk) = talks.on(stream)
                    && let Some(command) = talk.ask(ask)
                {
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
            TalkChange::Refused(thread) => {
                for pane in [Pane::Main, Pane::Beside] {
                    let talk = talks.of_mut(pane);
                    if talk.thread() == Some(&thread) {
                        talk.on_stream.refused();
                    }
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
        }
    }

    /// What each conversation draws, the main one first.
    pub(super) fn shown_talks(&self) -> [ShownTalk; 2] {
        [Pane::Main, Pane::Beside].map(|pane| {
            let talk = self.on_screen.talks().of(pane);
            ShownTalk {
                row: talk.thread().and_then(|thread| self.row(thread)).cloned(),
                failure: talk.failure.clone(),
                suggestion: talk.offered().cloned(),
                stopping: talk.on_stream.stopping(),
            }
        })
    }
}

impl Talk {
    /// Does what the user asks, and gives the command that calls for.
    fn ask(&mut self, ask: TalkAsk) -> Option<Command> {
        match ask {
            TalkAsk::Stop => {
                let thread = self.thread()?.clone();
                if !self.on_stream.stop() {
                    return None;
                }
                self.failure = None;
                Some(stop_thread(thread))
            }
            TalkAsk::Send(command) => {
                self.failure = None;
                Some(*command)
            }
            TalkAsk::GoOn => {
                self.failure = None;
                None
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
        }
    }
}
