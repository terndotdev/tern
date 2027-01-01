//! Answering what the provider waits on: the approvals, and the questions one after the
//! other. Which question shows and what was given for each is
//! `tern_conversation::questions::Answering`. The composer holds the answer to the one that
//! shows, so the state is given it as the user moves on, and says what takes its place.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use tern_composer::composer_attachments::{ComposerAttachments, Staged, State as FileState};
use tern_composer::shown::Question;
pub use tern_composer::shown::Step;
use tern_conversation::PendingQuestions;
use tern_conversation::facts::Facts;
use tern_conversation::questions::{ActiveQuestion, Advance, Answering};
pub use tern_conversation::questions::{QuestionKey, ShownQuestion};
use tern_core::Instant;
use tern_core::command::{answer_questions, respond_to_approval};
use tern_protocol::command::Command;
use tern_protocol::ids::{CommandId, MessageId, RuntimeRequestId, ThreadId};
use tern_protocol::thread::ApprovalDecision;

use super::pictures::PictureId;
use super::{Compose, Effect, Out, Pane, Request, ServerId};

/// How long a single choice shows before the next question does, as upstream's.
const CHOICE_SHOWS: Duration = Duration::from_millis(200);

/// A file of a composer, with its preview by the number the window has that under.
pub type File = Staged<PictureId>;

/// What the user does about what the provider waits on.
#[derive(Clone)]
pub enum AnswerAsk {
    /// They answer an approval.
    Respond {
        request: RuntimeRequestId,
        decision: ApprovalDecision,
    },
    Fold(QuestionKey),
    /// They choose or unchoose this option.
    Pick {
        question: QuestionKey,
        value: String,
    },
    /// They typed this so far.
    Type {
        question: QuestionKey,
        text: String,
    },
    /// The composer holds this for it as its thread came again.
    Holds {
        question: QuestionKey,
        text: String,
    },
    Step {
        question: QuestionKey,
        step: Step,
        /// The text, where an input method still composes in it, which it does not tell of.
        composed: Option<String>,
        files: Vec<File>,
    },
    /// Their answer was refused, and the composer holds no files now, nor text if `text` says
    /// so.
    BringBack {
        text: bool,
    },
}

/// What is done about the requests that wait.
pub(super) struct Answers {
    /// What went for each and is not resolved yet. A second click sends no second answer.
    responses: HashMap<RuntimeRequestId, Response>,
    questions: Answering<File>,
    /// The question that a single choice was picked for, and when the next one shows.
    moves_on: Option<(Instant, QuestionKey)>,
    /// What was under way as the stream before ended or the user left the thread, by the
    /// request, until the thread is there again.
    carried: HashMap<RuntimeRequestId, Carried>,
}

/// What becomes of a question that waits still as its thread came again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carried {
    /// The composer holds its answer, which the user may have gone on with meanwhile.
    Typed,
    /// Its answer was on its way, and was refused meanwhile, or nobody hears how that went any
    /// more. The composer gets it back.
    Sent,
}

struct Response {
    /// The command that answers.
    command: CommandId,
    /// The message that it goes before.
    message: Option<MessageId>,
    /// Whether it is to questions, which have the composer.
    to_questions: bool,
}

impl Answers {
    pub(super) fn none() -> Self {
        Self {
            responses: HashMap::new(),
            questions: Answering::default(),
            moves_on: None,
            carried: HashMap::new(),
        }
    }

    /// Those of the next stream of the same thread, which may come over another connection.
    /// `facts` are those of this one.
    pub(super) fn carried_on(self, facts: &Facts) -> Self {
        let mut next = self.put_by(facts);
        next.lose_responses();
        next
    }

    /// Those for when the thread is there again. What was given for each question stays, as it
    /// may wait there still, and so does what is on its way. `facts` are those of now.
    pub(super) fn put_by(mut self, facts: &Facts) -> Self {
        // What it was picked for may be another one's by then.
        self.moves_on = None;
        if let Some(shown) = self.questions.active(&pending(facts))
            // An answer on its way is not in the composer any more.
            && !self.responses.contains_key(&shown.request)
        {
            self.carried.insert(shown.request, Carried::Typed);
        }
        self
    }

    /// Nobody hears any more how what is on its way went.
    pub(super) fn lose_responses(&mut self) {
        let sent = self.responses.drain();
        self.carried
            .extend(sent.map(|(request, _)| (request, Carried::Sent)));
    }

    /// Drops what was done about a request that no longer waits. Gives the question that shows
    /// if it did as the stream before ended.
    pub(super) fn hear(&mut self, facts: &Facts) -> Option<(QuestionKey, Carried)> {
        // A thread that is still on its way says nothing of what waits.
        if !facts.loaded {
            return None;
        }
        let approvals = facts.approvals.iter().map(|approval| &approval.request);
        let questions = facts.questions.iter().map(|questions| &questions.request);
        let waiting: HashSet<RuntimeRequestId> = approvals.chain(questions).cloned().collect();
        self.responses
            .retain(|request, _| waiting.contains(request));
        self.questions.retain(&waiting);
        let pending = pending(facts);
        self.questions.prepare(&pending, false);
        let mut carried = std::mem::take(&mut self.carried);
        let active = self.questions.active(&pending)?;
        let was = carried.remove(&active.request)?;
        Some((active.key(), was))
    }

    /// Whether the thread, which is not there yet, is still to say if a question waits of
    /// this, which has the composer.
    pub(super) fn has_carried(&self) -> bool {
        let mut on_their_way = self.responses.values();
        !self.carried.is_empty() || on_their_way.any(|response| response.to_questions)
    }

    /// Whether nothing was under way.
    pub(super) fn is_idle(&self) -> bool {
        self.carried.is_empty() && self.responses.is_empty()
    }

    pub(super) fn responding(&self) -> HashSet<RuntimeRequestId> {
        self.responses.keys().cloned().collect()
    }

    pub(super) fn moves_on(&self) -> Option<Instant> {
        self.moves_on.as_ref().map(|(at, _)| *at)
    }

    /// Whether the user goes on by now from the question that still shows.
    pub(super) fn end_choice(&mut self, facts: &Facts, now: Instant) -> bool {
        let over = self.moves_on.take_if(|(at, _)| *at <= now);
        over.is_some_and(|(_, question)| self.shows(facts, &question).is_some())
    }

    /// The question that shows, if it is this one.
    fn shows(&self, facts: &Facts, question: &QuestionKey) -> Option<ActiveQuestion> {
        let active = self.questions.active(&pending(facts))?;
        (active.key() == *question).then_some(active)
    }

    pub(super) fn shown(&self, facts: &Facts) -> Option<ShownQuestion> {
        let pending = pending(facts);
        let active = self.questions.active(&pending)?;
        Some(ShownQuestion {
            folded: self.questions.is_folded(&active),
            draft: self.questions.draft(&active).cloned(),
            responding: self.responses.contains_key(&active.request),
            active,
        })
    }

    /// The same question, as the composer that its answer waits in goes by it.
    pub(super) fn asked(&self, facts: &Facts) -> Option<Question> {
        let pending = pending(facts);
        let active = self.questions.active(&pending)?;
        let responding = self.responses.contains_key(&active.request);
        let is_open = active.can_respond && !responding;
        let is_last = active.index + 1 == active.count;
        let can = is_open && !(is_last && self.reads_files(&active));
        Some(Question {
            key: active.key(),
            has_previous: active.index > 0,
            takes_files: is_open && active.question.allow_custom_answer != Some(false),
            responding,
            moves_on: can && self.questions.moves_on(&pending, false),
            moves_on_with_files: can && self.questions.moves_on(&pending, true),
        })
    }

    /// Whether a file kept with an answer to the same request is still read.
    fn reads_files(&self, active: &ActiveQuestion) -> bool {
        let mut kept = self.questions.attached_to(&active.request);
        kept.any(|file| file.state == FileState::Preparing)
    }

    /// The file `id` that is kept with an answer, to finish it.
    pub(super) fn file_mut(&mut self, id: &str) -> Option<&mut File> {
        self.questions.attached_mut().find(|file| file.id == id)
    }

    pub(super) fn files(&self) -> impl Iterator<Item = &File> {
        self.questions.attached_files()
    }

    /// Declines the approvals that wait and can be answered, as `message` goes in their
    /// place.
    pub(super) fn decline(
        &mut self,
        facts: &Facts,
        thread: &ThreadId,
        message: &MessageId,
    ) -> Vec<Command> {
        let mut declines = Vec::new();
        // One the provider can no longer answer has nothing to decline.
        for approval in facts
            .approvals
            .iter()
            .filter(|approval| approval.can_respond)
        {
            if self.responses.contains_key(&approval.request) {
                continue;
            }
            let decision = ApprovalDecision::Decline;
            let decline = respond_to_approval(thread.clone(), approval.request.clone(), decision);
            let response = Response {
                command: decline.id().clone(),
                message: Some(message.clone()),
                to_questions: false,
            };
            self.responses.insert(approval.request.clone(), response);
            declines.push(decline);
        }
        declines
    }

    /// The approvals that were to be declined before this message wait for an answer again.
    pub(super) fn message_refused(&mut self, message: &MessageId) {
        self.responses
            .retain(|_, response| response.message.as_ref() != Some(message));
    }

    /// The server refused `command`. Tells whether it was the answer to questions, which the
    /// user can give again. Where the thread is not there, they can once it is.
    pub(super) fn refused(&mut self, facts: &Facts, command: &CommandId) -> bool {
        let mut refused = self
            .responses
            .extract_if(|_, response| response.command == *command);
        let Some((request, _)) = refused.next() else {
            return false;
        };
        if !facts.loaded {
            self.carried.insert(request, Carried::Sent);
            return false;
        }
        facts
            .questions
            .iter()
            .any(|questions| questions.request == request)
    }

    /// Does what the user asks about what waits, and gives the command that answers an
    /// approval. What was asked of something that no longer shows comes to nothing.
    pub(super) fn ask(
        &mut self,
        ask: AnswerAsk,
        facts: &Facts,
        to: To<'_>,
        now: Instant,
        out: &mut Out,
    ) -> Option<Command> {
        let pending = pending(facts);
        match ask {
            AnswerAsk::Respond { request, decision } => {
                let mut approvals = facts.approvals.iter();
                let waits = approvals.find(|approval| approval.request == request)?;
                if !waits.can_respond || self.responses.contains_key(&request) {
                    return None;
                }
                let answer = respond_to_approval(to.thread.clone(), request.clone(), decision);
                self.note(request, &answer, false);
                return Some(answer);
            }
            AnswerAsk::Fold(question) => self.questions.toggle_fold(question),
            AnswerAsk::Pick { question, value } => {
                let active = self.open(facts, &question)?;
                self.questions.pick(&active, &value);
                out.effects.push(to.compose(Some(String::new()), None));
                if active.question.multi_select != Some(true) {
                    self.moves_on = Some((now + CHOICE_SHOWS, question));
                }
            }
            AnswerAsk::Type { question, text } => {
                self.shows(facts, &question)?;
                self.questions.type_answer(&pending, &text);
            }
            AnswerAsk::Holds { question, text } => {
                let active = self.shows(facts, &question)?;
                let typed = self.questions.draft(&active);
                let typed = typed.and_then(|draft| draft.custom.as_deref());
                // To type what is typed already can take away an option that was picked.
                let is_known = typed.unwrap_or_default() == text;
                // The answer that a question suggests is not in the composer.
                let is_suggested = typed == active.question.initial_answer.as_deref();
                if !is_known && !(text.is_empty() && is_suggested) {
                    self.questions.type_answer(&pending, &text);
                }
            }
            AnswerAsk::Step {
                question,
                step,
                composed,
                files,
            } => {
                let active = match step {
                    Step::Next => self.open(facts, &question)?,
                    Step::Previous => self.shows(facts, &question)?,
                };
                if let Some(text) = composed {
                    self.questions.type_answer(&pending, &text);
                }
                let files = ComposerAttachments::from_items(files);
                self.questions.set_attached(&pending, files.any_ready());
                let index = match step {
                    Step::Previous => {
                        self.moves_on = None;
                        active.index.checked_sub(1)?
                    }
                    // Its answer waits for the files, as a message does.
                    Step::Next if files.preparing() => return None,
                    Step::Next => match self.questions.advance(&pending) {
                        Advance::Stay => return None,
                        Advance::Next(index) => index,
                        Advance::Submit => {
                            self.submit(&active, &pending, files, to, out);
                            return None;
                        }
                    },
                };
                let mut files = files.into_items();
                let typed = self.questions.show(&pending, index, &mut files)?;
                out.effects.push(to.compose(Some(typed), Some(files)));
            }
            AnswerAsk::BringBack { text } => {
                let active = self.questions.active(&pending)?;
                let files = self.questions.bring_back(&active);
                let typed = Some(self.questions.typed(&active));
                let typed = typed.filter(|typed| text && !typed.is_empty());
                out.effects.push(to.compose(typed, Some(files)));
            }
        }
        None
    }

    /// The question that shows, if it is this one and still takes an answer.
    fn open(&self, facts: &Facts, question: &QuestionKey) -> Option<ActiveQuestion> {
        let active = self.shows(facts, question)?;
        let is_open = active.can_respond && !self.responses.contains_key(&active.request);
        is_open.then_some(active)
    }

    fn note(&mut self, request: RuntimeRequestId, answer: &Command, to_questions: bool) {
        let response = Response {
            command: answer.id().clone(),
            message: None,
            to_questions,
        };
        self.responses.insert(request, response);
    }

    /// Sends the answers to the request of `active`. The composer's `files` leave it with
    /// them, and come back should they fail.
    fn submit(
        &mut self,
        active: &ActiveQuestion,
        pending: &[PendingQuestions<'_>],
        files: ComposerAttachments<PictureId>,
        to: To<'_>,
        out: &mut Out,
    ) {
        if self.reads_files(active) {
            return;
        }
        let request = &active.request;
        let Some(answers) = self.questions.answers(pending, request) else {
            return;
        };
        self.questions.put_away(active, files.into_items());
        // The files attached to each answer go with it, as upstream's
        // `attachmentsByQuestionId`.
        let attached = answers.keys().filter_map(|question| {
            let files = self.questions.attached(request, question).to_vec();
            let (_, files) = ComposerAttachments::from_items(files).outgoing("");
            (!files.is_empty()).then(|| (question.clone(), files))
        });
        let attached = attached.collect();
        let answer = answer_questions(to.thread.clone(), request.clone(), answers);
        self.note(request.clone(), &answer, true);
        out.effects
            .push(to.compose(Some(String::new()), Some(Vec::new())));
        out.requests.push(Request::Answer {
            server: to.server,
            command: Box::new(answer),
            attached,
        });
    }
}

/// Whom the answers go to, and the conversation they are given in.
#[derive(Clone, Copy)]
pub(super) struct To<'a> {
    pub(super) pane: Pane,
    pub(super) server: ServerId,
    pub(super) thread: &'a ThreadId,
}

impl To<'_> {
    fn compose(&self, text: Option<String>, files: Option<Vec<File>>) -> Effect {
        Effect::Compose(Compose {
            pane: self.pane,
            text,
            files,
        })
    }
}

fn pending(facts: &Facts) -> Vec<PendingQuestions<'_>> {
    let questions = facts.questions.iter();
    questions.map(|questions| questions.as_pending()).collect()
}
