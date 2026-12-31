//! What a person decides about a run: the answers to the open one's
//! questions, and whether one goes on or ends.
//!
//! - What is written for a question stays while the question is open: while
//!   the run's steps load, across a lost connection, and when the person
//!   goes to read something else first.
//! - A question the run asked while it is on screen stays there once it is
//!   closed, and says how it was decided, also when someone else was first.
//! - A command that failed is told of once: beside the question it was to
//!   answer while that is on screen, and as the run's otherwise.

use std::borrow::Cow;

use serde_json::Value;
use tern_protocol::ids::{WorkflowQuestionId, WorkflowRunId};
use tern_protocol::workflow::{
    WorkflowAnswerInput, WorkflowCancelInput, WorkflowDecision, WorkflowQuestion,
    WorkflowQuestionRef, WorkflowRunRef, WorkflowRunStatus, WorkflowStep, WorkflowStepKind,
    WorkflowStepStatus, WorkflowThread,
};

use super::{OpenRun, Sent, Standing, Workflows};
use crate::workflows::{Command, has_ended, steps};

/// How much of a reason the server keeps, in UTF-16 units as it counts them.
pub const REASON_KEPT: usize = 2_000;

/// What a person has written for a question so far: the reason that one of
/// its choices needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    reason: String,
    /// The choice the reason is for.
    picked: Option<String>,
}

impl Draft {
    /// The reason as it was typed.
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// The choice that was picked and waits for the reason it needs. Once
    /// there is one, the user only has to send it.
    pub fn picked(&self) -> Option<&str> {
        self.picked.as_deref()
    }

    /// The choice that was picked while its reason is still missing.
    pub fn unexplained(&self) -> Option<&str> {
        self.picked().filter(|_| self.given().is_empty())
    }

    /// Whether the server would cut the reason short.
    pub fn is_too_long(&self) -> bool {
        self.given().encode_utf16().count() > REASON_KEPT
    }

    fn given(&self) -> &str {
        self.reason.trim()
    }
}

/// A question the open run asked while it is on screen.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Asked {
    question: WorkflowQuestion,
    /// How it was decided and whether that is what the user sent, once the
    /// answer to a command said so.
    decided: Option<(WorkflowDecision, bool)>,
}

/// Where a question of the open run stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stage<'a> {
    Open,
    /// The user decided and the server has not answered.
    Sent(&'a Command),
    Decided {
        decision: &'a WorkflowDecision,
        /// Whether it is what the user sent from here.
        own: bool,
    },
    /// The run ended with the question still open.
    RunEnded,
    /// It is no longer open, and the server has not sent yet what came of it.
    Closed,
}

/// A step whose work bears on a question, for a person to read first.
#[derive(Debug, Clone, PartialEq)]
pub struct Evidence<'a> {
    pub step: &'a str,
    /// The thread it worked in, which holds all of what it said.
    pub thread: Option<&'a WorkflowThread>,
    pub result: Finding<'a>,
}

/// What a step came to, as far as tern knows.
#[derive(Debug, Clone, PartialEq)]
pub enum Finding<'a> {
    /// The server has not sent the run's steps.
    Unread,
    /// The step left nothing to read.
    Nothing,
    /// In Markdown.
    Text(Cow<'a, str>),
}

impl Workflows {
    /// Whether the server can take a decision now, on what is on screen.
    pub fn can_decide(&self) -> bool {
        self.standing == Standing::Loaded
    }

    /// What the open run asked since it was opened: what is open first, the
    /// first asked first, then what is closed, the last asked first.
    pub fn asked(&self) -> Vec<(&WorkflowQuestion, Stage<'_>)> {
        let Some(run) = &self.open else {
            return Vec::new();
        };
        let staged = run.asked.iter().map(|asked| (asked, self.stage(asked)));
        let (open, mut closed): (Vec<_>, Vec<_>) =
            staged.partition(|(_, stage)| matches!(stage, Stage::Open | Stage::Sent(_)));
        closed.reverse();
        open.into_iter()
            .chain(closed)
            .map(|(asked, stage)| (&asked.question, stage))
            .collect()
    }

    fn stage<'a>(&'a self, asked: &'a Asked) -> Stage<'a> {
        let question = &asked.question;
        let id = &question.question_id;
        let sent = self
            .commands
            .iter()
            .find(|sent| sent.failure.is_none() && sent.command.question() == Some(id));
        if let Some(sent) = sent {
            return Stage::Sent(&sent.command);
        }
        if self.questions().any(|open| open.question_id == *id) {
            return Stage::Open;
        }
        if let Some((decision, own)) = &asked.decided {
            return Stage::Decided {
                decision,
                own: *own,
            };
        }
        let detail = self.open.as_ref().and_then(OpenRun::detail);
        let decision = detail
            .and_then(|detail| detail.steps.iter().find(|step| step.name == question.name))
            .and_then(|step| step.decision.as_ref());
        match decision {
            Some(decision) => Stage::Decided {
                decision,
                own: false,
            },
            None if self.run(&question.run_id).is_some_and(has_ended) => Stage::RunEnded,
            None => Stage::Closed,
        }
    }

    /// What bears on `question`, in the order its workflow names it.
    pub fn evidence<'a>(&'a self, question: &'a WorkflowQuestion) -> Vec<Evidence<'a>> {
        let detail = self
            .open
            .as_ref()
            .and_then(OpenRun::detail)
            .filter(|detail| detail.run.run_id == question.run_id);
        let references = question.references.iter();
        references
            .map(|reference| {
                let step = detail.map(|detail| {
                    let mut steps = detail.steps.iter();
                    steps.find(|step| step.name == reference.step)
                });
                let taken = step.flatten();
                Evidence {
                    step: &reference.step,
                    thread: reference.thread.as_ref().or_else(|| taken?.thread.as_ref()),
                    result: match step {
                        None => Finding::Unread,
                        Some(step) => step
                            .and_then(finding)
                            .map_or(Finding::Nothing, Finding::Text),
                    },
                }
            })
            .collect()
    }

    /// What the user has written for `question`. `None` until they start.
    pub fn draft(&self, question: &WorkflowQuestionId) -> Option<&Draft> {
        self.drafts.get(question)
    }

    /// Keeps `reason` as what the user has written for `question`.
    pub fn write_reason(&mut self, question: &WorkflowQuestionId, reason: String) {
        if self.is_asked(question) {
            self.drafts.entry(question.clone()).or_default().reason = reason;
        }
    }

    /// The reason that is written for `question`, if it was for `choice`.
    fn reason_for(&self, question: &WorkflowQuestionId, choice: &str) -> Option<&str> {
        let draft = self.draft(question);
        let draft = draft.filter(|draft| draft.picked() == Some(choice))?;
        Some(draft.given()).filter(|given| !given.is_empty())
    }

    /// Whether [`Self::answer`] has the user write a reason first.
    pub fn needs_reason(&self, question: &WorkflowQuestionId, choice: &str) -> bool {
        let mut asked = self.questions();
        let asked = asked.find(|asked| asked.question_id == *question);
        let mut choices = asked.iter().flat_map(|asked| &asked.choices);
        let needs = choices.any(|offered| offered.value == choice && offered.require_reason);
        needs && !self.is_deciding(question) && self.reason_for(question, choice).is_none()
    }

    /// The command that answers `question` with `choice`, and with the reason
    /// written for it when it needs one. `None` when the question is not open,
    /// and when the choice needs a reason and none was written for it: its
    /// draft is then of that choice, also when it was of another before.
    pub fn answer(&mut self, question: &WorkflowQuestionId, choice: &str) -> Option<Command> {
        let asked = self
            .questions()
            .find(|asked| asked.question_id == *question)?;
        let needs_reason = asked.choices.iter().find(|it| it.value == choice)?;
        let needs_reason = needs_reason.require_reason;
        let reason = self.reason_for(question, choice).filter(|_| needs_reason);
        if needs_reason && reason.is_none() {
            let draft = self.drafts.entry(question.clone()).or_default();
            draft.picked = Some(choice.to_owned());
            return None;
        }
        Some(Command::Answer(WorkflowAnswerInput {
            run_id: asked.run_id.clone(),
            name: asked.name.clone(),
            question_id: question.clone(),
            choice: choice.to_owned(),
            reason: reason.map(str::to_owned),
        }))
    }

    /// The command that ends `run`. With a question open on it, the server
    /// takes it only while that question still is, so a run that went on with
    /// someone else's answer meanwhile does not end unseen.
    pub fn cancel(&self, run: &WorkflowRunId) -> Option<Command> {
        let run = self.run(run).filter(|run| !has_ended(run))?;
        let asked = self.questions().find(|asked| asked.run_id == run.run_id);
        Some(Command::Cancel(WorkflowCancelInput {
            run_id: run.run_id.clone(),
            question: asked.map(|asked| WorkflowQuestionRef {
                name: asked.name.clone(),
                question_id: asked.question_id.clone(),
            }),
        }))
    }

    /// The command that has `run` go on. `None` unless it is paused and its
    /// server still has its workflow.
    pub fn resume(&self, run: &WorkflowRunId) -> Option<Command> {
        self.run(run)
            .filter(|run| run.status == WorkflowRunStatus::Paused && !run.retired)
            .map(|run| {
                Command::Resume(WorkflowRunRef {
                    run_id: run.run_id.clone(),
                })
            })
    }

    /// Why the user's last answer to `question` was not taken, or may not
    /// have been.
    pub fn failed_answer(&self, question: &WorkflowQuestionId) -> Option<&Sent> {
        self.commands.iter().find(|sent| {
            sent.failure.is_some()
                && sent.command.is_answer()
                && sent.command.question() == Some(question)
        })
    }

    /// The commands on the open run that failed, without those that what they
    /// were about tells of on screen: a question, or the agent of a step.
    pub fn failures(&self) -> Vec<&Sent> {
        let Some(open) = &self.open else {
            return Vec::new();
        };
        self.commands_on(&open.id)
            .filter(|sent| sent.failure.is_some() && !open.tells_of(sent))
            .collect()
    }

    /// Whether the server has `question` as open, for all this client knows.
    fn is_asked(&self, question: &WorkflowQuestionId) -> bool {
        let mut asked = self.runs.iter().flat_map(|runs| &runs.questions);
        asked.any(|asked| asked.question_id == *question)
    }

    /// Puts what the open run asks on screen, in place of an earlier asking
    /// of the same question, and lets go of what was written for questions
    /// that are gone.
    pub(super) fn follow_questions(&mut self) {
        let new: Vec<WorkflowQuestion> = self
            .questions()
            .filter(|asked| {
                self.open
                    .as_ref()
                    .is_some_and(|open| open.id == asked.run_id && !open.shows(&asked.question_id))
            })
            .cloned()
            .collect();
        if let Some(open) = &mut self.open {
            for question in new {
                open.asked
                    .retain(|asked| asked.question.name != question.name);
                open.asked.push(Asked {
                    question,
                    decided: None,
                });
            }
        }
        let mut drafts = std::mem::take(&mut self.drafts);
        drafts.retain(|question, _| self.is_asked(question));
        self.drafts = drafts;
    }

    /// Keeps how the question `command` was about was decided, for as long as
    /// it is on screen, and lets go of what was written for it.
    pub(super) fn record(&mut self, command: &Command, decision: &WorkflowDecision, own: bool) {
        let Some(question) = command.question() else {
            return;
        };
        self.drafts.remove(question);
        let asked = self.open.iter_mut().flat_map(|open| &mut open.asked);
        for asked in asked.filter(|asked| asked.question.question_id == *question) {
            asked.decided = Some((decision.clone(), own));
        }
    }

    /// Puts away the failed answers whose questions said on screen how they
    /// were decided, and a failed change of the agent the user was picking, as
    /// the open run leaves it.
    pub(super) fn put_told_away(&mut self) {
        self.forget_failed_change();
        let told: Vec<_> = self
            .asked()
            .into_iter()
            .filter(|(_, stage)| matches!(stage, Stage::Decided { .. } | Stage::RunEnded))
            .filter_map(|(question, _)| self.failed_answer(&question.question_id))
            .map(Sent::id)
            .collect();
        self.commands.retain(|sent| !told.contains(&sent.id));
    }
}

impl OpenRun {
    fn shows(&self, question: &WorkflowQuestionId) -> bool {
        self.asked
            .iter()
            .any(|asked| asked.question.question_id == *question)
    }

    /// Whether what `sent` was about is on screen and says why it failed: the
    /// question it was to answer, or the step it was to give another agent.
    fn tells_of(&self, sent: &Sent) -> bool {
        let answers = sent.command.is_answer()
            && sent
                .command
                .question()
                .is_some_and(|question| self.shows(question));
        answers || self.picks_what(sent)
    }

    /// The agent steps at work, whose turns end with the run. `None` while
    /// tern does not know which are.
    pub fn working_agents(&self) -> Option<Vec<&WorkflowStep>> {
        self.steps_that(|step| {
            step.kind == WorkflowStepKind::Agent && step.status == WorkflowStepStatus::Running
        })
    }

    /// The steps a paused run starts again when it goes on. `None` while tern
    /// does not know which.
    pub fn steps_to_rerun(&self) -> Option<Vec<&WorkflowStep>> {
        self.steps_that(|step| {
            matches!(
                step.status,
                WorkflowStepStatus::Failed | WorkflowStepStatus::Interrupted
            )
        })
    }

    fn steps_that(&self, which: impl Fn(&WorkflowStep) -> bool) -> Option<Vec<&WorkflowStep>> {
        let detail = self.detail.as_ref().filter(|_| self.fresh)?;
        Some(detail.steps.iter().filter(|step| which(step)).collect())
    }
}

/// What `step` put into words, or else what it produced, as code.
fn finding(step: &WorkflowStep) -> Option<Cow<'_, str>> {
    let text = match (steps::words(step), &step.result) {
        (Some(words), _) => Cow::Borrowed(words),
        (None, None | Some(Value::Null)) => return None,
        (None, Some(data)) => Cow::Owned(format!("```json\n{data:#}\n```")),
    };
    (!text.trim().is_empty()).then_some(text)
}

#[cfg(test)]
mod tests;
