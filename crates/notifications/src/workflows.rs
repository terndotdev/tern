//! Which changes in a server's workflow runs tell the user that one needs
//! them: a new question, and a run that is paused until they resume it. What
//! the agents of its steps ask is told apart from it ([`steps`]).
//!
//! - Each asking of a question tells once, whatever comes in between: a
//!   reconnect, an older read of the runs, or an answer that failed.
//! - A pause that ends by itself needs no one, so it tells nothing.
//! - What the runs need when tern first sees them is not news, as with
//!   threads. What came up while the connection was lost is.
//! - An alert names the project, never the run: a run's title can be the
//!   prompt it was started with, and a question's can quote what an agent
//!   answered. Neither belongs in a preview others can read.

pub mod steps;

use std::collections::HashSet;

use tern_protocol::ids::{WorkflowQuestionId, WorkflowRunId};
use tern_protocol::workflow::{WorkflowQuestion, WorkflowRun, WorkflowRunStatus};

use crate::{About, Alert, AlertKind};

/// What a run needs the user for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Need {
    /// An answer to this asking of a question.
    Answer(WorkflowQuestionId),
    /// To be resumed from the pause that began then.
    Resume(String),
}

impl Need {
    /// Tells it apart from what else the run needs, in an alert's key.
    pub fn key(&self) -> String {
        match self {
            Self::Answer(question) => format!("question:{question}"),
            Self::Resume(since) => format!("paused:{since}"),
        }
    }
}

/// A run that needs the user.
#[derive(Debug)]
pub struct Waiting {
    run: WorkflowRunId,
    /// What it is about, as an alert names it.
    subject: String,
    needs: Vec<(Need, AlertKind)>,
}

impl Waiting {
    /// `questions` are those open on `run`.
    pub fn new(run: &WorkflowRun, questions: &[&WorkflowQuestion]) -> Self {
        Self {
            run: run.run_id.clone(),
            subject: subject(run).to_owned(),
            needs: needs(run, questions),
        }
    }
}

/// What changed for the user since the runs were seen last.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct News {
    /// What no longer needs them, whose alerts go before new ones show.
    pub settled: Vec<About>,
    pub alerts: Vec<Alert>,
}

/// Remembers what one server's runs need, to tell when one needs more.
#[derive(Debug, Default)]
pub struct WorkflowNotifier {
    /// What they needed when they were seen last. `None` before the server
    /// said.
    open: Option<Vec<(WorkflowRunId, Need)>>,
    /// All they ever needed, a few short names for each question of a day.
    seen: HashSet<(WorkflowRunId, Need)>,
    steps: steps::Steps,
}

impl WorkflowNotifier {
    /// Takes in every run that needs the user now, or `None` while the
    /// server has not said, as when another one took its place.
    pub fn observe(&mut self, waiting: Option<Vec<Waiting>>) -> News {
        let mut news = News::default();
        let Some(waiting) = waiting else {
            self.seen.clear();
            news.settled = settled(self.open.take(), |_| false);
            return news;
        };
        let first = self.open.is_none();
        let mut open = Vec::new();
        for waiting in waiting {
            for (need, kind) in waiting.needs {
                let need = (waiting.run.clone(), need);
                if self.seen.insert(need.clone()) && !first {
                    news.alerts.push(Alert {
                        about: About::Run(need.0.clone(), need.1.clone()),
                        kind,
                        body: waiting.subject.clone(),
                    });
                }
                open.push(need);
            }
        }
        news.settled = settled(self.open.take(), |need| open.contains(need));
        self.open = Some(open);
        news
    }
}

fn settled(
    before: Option<Vec<(WorkflowRunId, Need)>>,
    is_open: impl Fn(&(WorkflowRunId, Need)) -> bool,
) -> Vec<About> {
    before
        .into_iter()
        .flatten()
        .filter(|need| !is_open(need))
        .map(|(run, need)| About::Run(run, need))
        .collect()
}

fn needs(run: &WorkflowRun, questions: &[&WorkflowQuestion]) -> Vec<(Need, AlertKind)> {
    let paused = run.status == WorkflowRunStatus::Paused && run.resumes_at.is_none();
    questions
        .iter()
        .map(|asked| {
            let need = Need::Answer(asked.question_id.clone());
            (need, AlertKind::WorkflowQuestion)
        })
        .chain(paused.then(|| {
            // A paused run changes only to go on or to end.
            let need = Need::Resume(run.updated_at.clone());
            (need, AlertKind::WorkflowPaused)
        }))
        .collect()
}

/// What the run is about, or its workflow's name when the server knows no
/// more.
fn subject(run: &WorkflowRun) -> &str {
    run.subject
        .as_ref()
        .map(|subject| subject.title.trim())
        .filter(|title| !title.is_empty())
        .unwrap_or(&run.workflow)
}

#[cfg(test)]
mod tests;
