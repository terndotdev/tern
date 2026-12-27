//! Questions a workflow puts to a person, kept in upstream's `workflow_waits` so a run waits for
//! its answer across restarts of the server, as upstream's `ask` does
//! (`workflows/workflowAgent.ts`, `WorkflowEngine.ts`'s `answer` and `withdraw`).
//!
//! - An ask step's question is written, with the step's attempt and the run's waiting status, in
//!   one transaction before the run lets go: a server that stops then finds it still open.
//! - Asking one is a [`Question`] with an id of its own, which an answer names. An answer to an
//!   asking that is no longer open is refused as stale, and a question that was decided says how.
//! - An answer, a withdrawal or an expiry completes the step and closes the question in one
//!   transaction, so of two answers at once only the first decides the next step, and a restart
//!   either finds the question open or finds its outcome in the step's checkpoint.
//! - Only a person whom the connection lets start the run's workflow answers, withdraws or
//!   cancels: an agent never answers a question meant for a person. The user's settings can
//!   confirm a pull request instead ([`super::autonomy`]), whose question then never opens.
//! - A withdrawn or expired question ends unanswered. Its outcome has no choice, so the run takes
//!   the path the plan gives an unanswered question and never one a choice takes.
//!
//! The ask step's output says how its question ended: `outcome` is `answered`, `withdrawn` or
//! `expired`; an answer has its `choice` and `reason`; an answer and a withdrawal say `by` whom,
//! with the session and the client's name, or with the setting that gave the answer and what it
//! was; and each says `at` what time. An answer that approves
//! something says what under `approves`, as it was when the question was asked. The engine checks
//! that it still is so before the answer counts.
//!
//! No template sets a deadline yet (#1174), so questions do not expire; one with a deadline ends
//! unanswered once it passes.

use std::fmt;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Row, Transaction, params};
use serde_json::{Value, json};

use super::agents::Agents;
use super::plan::{Ask, Choice, Source};
use super::store::{
    Json, StoreError, WorkflowStore, complete_step, count, cut, end_run, live, named, start_step,
};
use super::{Outcome, RunStatus, Step, StepKind, StepStatus, StepThread};

/// How long an answer's reason, or a withdrawal's, may be, in UTF-16 units as upstream counts.
const REASON_KEPT: usize = 2_000;

/// An open question, as a person answers it.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub run_id: String,
    /// The ask step's id.
    pub step: String,
    /// This asking of the question, which an answer names, so an answer to an earlier asking is
    /// refused. Not a credential: who may answer is checked on its own.
    pub id: String,
    pub workflow: String,
    pub run_title: String,
    pub title: String,
    pub text: Option<String>,
    pub choices: Vec<Choice>,
    pub references: Vec<Reference>,
    pub asked_at: String,
    /// When it expires unanswered; `None` while templates set no deadline.
    pub deadline: Option<String>,
}

/// A step whose work bears on a question: its result, and the thread it worked in if it had one.
#[derive(Debug, Clone, PartialEq)]
pub struct Reference {
    pub step: String,
    pub thread: Option<StepThread>,
}

/// Who acts on a question.
#[derive(Debug, Clone, PartialEq)]
pub enum Respondent {
    Person(Person),
    /// An agent, through a workflow tool. It never answers a question meant for a person.
    Agent {
        thread_id: String,
    },
}

/// A person, in a client session the connection authenticated.
#[derive(Debug, Clone, PartialEq)]
pub struct Person {
    pub session_id: String,
    /// The client's name, as others read who answered.
    pub label: String,
    /// Whether the session may start the run's workflow, as the connection's authorization says:
    /// whoever may start a run may answer its questions.
    pub may_start: bool,
}

/// What a person answers.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub choice: String,
    pub reason: Option<String>,
}

/// Why a question was not answered, withdrawn or cancelled.
#[derive(Debug)]
pub enum QuestionError {
    Store(StoreError),
    /// The run never asked it.
    NotAsked {
        run_id: String,
        step: String,
    },
    /// It was decided already; `decided` is the step's output, which says how.
    Decided {
        run_id: String,
        step: String,
        decided: Option<Value>,
    },
    /// The asking named is not the one open now.
    Stale {
        run_id: String,
        step: String,
    },
    /// An agent tried to act on a person's question.
    AgentRefused,
    /// The session may not start the run's workflow.
    NotPermitted,
    InvalidChoice {
        choice: String,
        choices: Vec<String>,
    },
    ReasonRequired {
        choice: String,
    },
    /// What the choice approves is not as it was when the question was asked, or tern cannot tell,
    /// and why.
    Outdated(String),
}

impl fmt::Display for QuestionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => error.fmt(f),
            Self::NotAsked { run_id, step } => {
                write!(
                    f,
                    "Workflow run {run_id} has not asked the question {step}."
                )
            }
            Self::Decided { run_id, step, .. } => write!(
                f,
                "The question {step} of workflow run {run_id} was already decided, so nothing \
                 changed. Reload the run to see what was decided."
            ),
            Self::Stale { run_id, step } => write!(
                f,
                "The question {step} of workflow run {run_id} was asked again since this one was \
                 read, so nothing changed. Reload the run and answer the open question."
            ),
            Self::AgentRefused => f.write_str(
                "Only a person can decide a workflow's question. An agent cannot answer, \
                 withdraw or cancel it.",
            ),
            Self::NotPermitted => f.write_str(
                "This session may not start workflow runs, so it cannot decide their questions \
                 either. Decide from a session that may start them.",
            ),
            Self::InvalidChoice { choice, choices } => write!(
                f,
                "{choice:?} is not one of the question's choices. Pick one of {}.",
                choices
                    .iter()
                    .map(|choice| format!("{choice:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::ReasonRequired { choice } => {
                write!(f, "{choice:?} needs a reason. Send one with the answer.")
            }
            Self::Outdated(why) => {
                write!(f, "Nothing was decided: {why} The question is still open.")
            }
        }
    }
}

impl std::error::Error for QuestionError {}

impl From<StoreError> for QuestionError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<rusqlite::Error> for QuestionError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.into())
    }
}

/// The person acting, when they may act on the run's questions.
pub fn person(who: &Respondent) -> Result<&Person, QuestionError> {
    match who {
        Respondent::Agent { .. } => Err(QuestionError::AgentRefused),
        Respondent::Person(person) if !person.may_start => Err(QuestionError::NotPermitted),
        Respondent::Person(person) => Ok(person),
    }
}

/// The question an ask step puts, as it is kept: read from the run's input and the outputs of the
/// steps before it, with the models of the `agents` its choices name and the threads of the steps
/// it refers to. `Err` says what is missing.
pub(super) fn request(ask: &Ask, agents: Agents<'_>, steps: &[Step]) -> Result<Value, String> {
    let (run_input, outputs) = (agents.input, agents.outputs);
    let text_of = |what: &str, source: &Source| match source.resolve(run_input, outputs)? {
        Value::String(text) if !text.trim().is_empty() => Ok(text),
        _ => Err(format!("its {what} is not text")),
    };
    let title = text_of("title", &ask.title)?;
    let text = ask
        .text
        .as_ref()
        .map(|text| text_of("text", text))
        .transpose()?;
    let choices = ask
        .choices
        .iter()
        .map(|choice| {
            let mut kept = json!({
                "value": choice.value,
                "description": choice.described(|step| agents.model(step)),
                "requireReason": choice.require_reason,
            });
            if let Some(approved) = &choice.approves {
                kept["approves"] = approved.resolve(run_input, outputs)?;
            }
            Ok(kept)
        })
        .collect::<Result<Vec<Value>, String>>()?;
    let references: Vec<Value> = ask
        .references
        .iter()
        .map(|reference| {
            let thread = steps
                .iter()
                .find(|record| &record.name == reference)
                .and_then(|record| record.thread.as_ref());
            json!({
                "step": reference,
                "threadId": thread.map(|thread| &thread.thread_id),
                "environmentId": thread.and_then(|thread| thread.environment_id.as_ref()),
            })
        })
        .collect();
    Ok(json!({
        "title": title,
        "text": text,
        "choices": choices,
        "references": references,
    }))
}

/// What an answer looks like, as JSON Schema, for the wait's `schema_json`.
fn answer_schema(request: &Value) -> Value {
    let values: Vec<&Value> = request["choices"]
        .as_array()
        .map(|choices| choices.iter().map(|choice| &choice["value"]).collect())
        .unwrap_or_default();
    json!({
        "type": "object",
        "required": ["choice"],
        "properties": {
            "choice": { "enum": values },
            "reason": { "type": "string" },
        },
    })
}

fn read_question(row: &Row<'_>) -> rusqlite::Result<Question> {
    let Json(request) = row.get(3)?;
    let unreadable = || {
        rusqlite::Error::FromSqlConversionFailure(
            3,
            rusqlite::types::Type::Text,
            "a workflow question lacks its title or choices".into(),
        )
    };
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let choices = request["choices"]
        .as_array()
        .ok_or_else(unreadable)?
        .iter()
        .map(|choice| {
            Ok(Choice {
                value: text(&choice["value"]).ok_or_else(unreadable)?,
                description: text(&choice["description"]),
                by: None,
                require_reason: choice["requireReason"].as_bool().unwrap_or(false),
                approves: choice.get("approves").cloned().map(Source::Value),
            })
        })
        .collect::<rusqlite::Result<_>>()?;
    let references = request["references"]
        .as_array()
        .map(|references| {
            references
                .iter()
                .filter_map(|reference| {
                    Some(Reference {
                        step: text(&reference["step"])?,
                        thread: text(&reference["threadId"]).map(|thread_id| StepThread {
                            thread_id,
                            environment_id: text(&reference["environmentId"]),
                            turn_id: None,
                        }),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Question {
        run_id: row.get(0)?,
        step: row.get(1)?,
        id: row.get(2)?,
        title: text(&request["title"]).ok_or_else(unreadable)?,
        text: text(&request["text"]),
        choices,
        references,
        asked_at: row.get(4)?,
        deadline: row.get(5)?,
        workflow: row.get(6)?,
        run_title: row.get(7)?,
    })
}

const QUESTION_COLUMNS: &str = "w.run_id, w.name, w.token, w.request_json, w.opened_at, \
     w.deadline, r.workflow, r.title";

/// The open question of the run's step, in `transaction`.
fn open_question(
    transaction: &Transaction<'_>,
    run_id: &str,
    step: &str,
) -> Result<Option<Question>, StoreError> {
    Ok(transaction
        .prepare_cached(&format!(
            "SELECT {QUESTION_COLUMNS} FROM workflow_waits w \
             JOIN workflow_runs r ON r.run_id = w.run_id \
             WHERE w.run_id = ?1 AND w.name = ?2 AND w.request_json IS NOT NULL \
               AND w.signalled_at IS NULL"
        ))?
        .query_row([run_id, step], read_question)
        .optional()?)
}

/// Every open question of a run that has not ended; see [`WorkflowStore::questions`].
pub(super) fn open_questions(transaction: &Transaction<'_>) -> Result<Vec<Question>, StoreError> {
    Ok(transaction
        .prepare_cached(&format!(
            "SELECT {QUESTION_COLUMNS} FROM workflow_waits w \
             JOIN workflow_runs r ON r.run_id = w.run_id \
             WHERE w.request_json IS NOT NULL AND w.signalled_at IS NULL \
               AND r.ended_at IS NULL \
             ORDER BY w.opened_at, w.rowid"
        ))?
        .query_map([], read_question)?
        .collect::<rusqlite::Result<_>>()?)
}

/// How a question ended, as its step's output holds it, for whoever asks about it after.
fn decided(
    transaction: &Transaction<'_>,
    run_id: &str,
    step: &str,
) -> Result<Option<(StepStatus, Option<Value>)>, StoreError> {
    Ok(transaction
        .prepare_cached(
            "SELECT status, tern_checkpoint_json FROM workflow_steps \
             WHERE run_id = ?1 AND name = ?2 AND kind = 'ask'",
        )?
        .query_row([run_id, step], |row| {
            let checkpoint: Option<Json> = row.get(1)?;
            Ok((
                named(row, 0, StepStatus::parse)?,
                checkpoint.map(|Json(mut kept)| kept["output"].take()),
            ))
        })
        .optional()?)
}

/// The open question of the run's step, the asking `id` when one is named, or why there is none to
/// act on.
fn asked(
    transaction: &Transaction<'_>,
    run_id: &str,
    step: &str,
    id: Option<&str>,
) -> Result<Question, QuestionError> {
    // The answer to a run's last question ends the run, and whoever comes second is told what was
    // decided all the same.
    let ended = match live(transaction, run_id) {
        Ok(_) => None,
        Err(ended @ StoreError::Ended { .. }) => Some(ended),
        Err(error) => return Err(error.into()),
    };
    let open = match ended {
        None => open_question(transaction, run_id, step)?,
        Some(_) => None,
    };
    let (run, name) = (run_id.to_owned(), step.to_owned());
    match open {
        Some(question) if id.is_none_or(|id| id == question.id) => Ok(question),
        Some(_) => Err(QuestionError::Stale {
            run_id: run,
            step: name,
        }),
        None => Err(match (decided(transaction, run_id, step)?, ended) {
            (Some((StepStatus::Completed, decided)), _) => QuestionError::Decided {
                run_id: run,
                step: name,
                decided,
            },
            (_, Some(ended)) => ended.into(),
            (_, None) => QuestionError::NotAsked {
                run_id: run,
                step: name,
            },
        }),
    }
}

pub(super) fn by(person: &Person) -> Value {
    json!({ "sessionId": person.session_id, "label": person.label })
}

/// A reason as kept: trimmed, cut to [`REASON_KEPT`], and `None` when it says nothing.
fn reason(reason: Option<&str>) -> Option<String> {
    reason
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .map(|reason| cut(reason, REASON_KEPT).to_owned())
}

impl WorkflowStore {
    /// Opens the question of the run's ask step, unless it is open already, and says the run waits
    /// for it. `false` while the run is paused, when nothing is asked.
    pub fn question_asked(
        &self,
        run_id: &str,
        step: &str,
        request: &Value,
    ) -> Result<bool, StoreError> {
        let at = self.stamp();
        self.write(|transaction| {
            if live(transaction, run_id)? == RunStatus::Paused {
                return Ok(false);
            }
            let open = open_question(transaction, run_id, step)?;
            let running = decided(transaction, run_id, step)?
                .is_some_and(|(status, _)| status == StepStatus::Running);
            if open.is_none() || !running {
                start_step(transaction, run_id, step, StepKind::Ask, &at)?;
                transaction
                    .prepare_cached("DELETE FROM workflow_waits WHERE run_id = ?1 AND name = ?2")?
                    .execute([run_id, step])?;
                transaction
                    .prepare_cached(
                        "INSERT INTO workflow_waits (run_id, name, workflow, token, schema_json, \
                         request_json, opened_at) \
                         SELECT run_id, ?2, workflow, ?3, ?4, ?5, ?6 FROM workflow_runs \
                         WHERE run_id = ?1",
                    )?
                    .execute(params![
                        run_id,
                        step,
                        uuid::Uuid::new_v4().to_string(),
                        answer_schema(request).to_string(),
                        request.to_string(),
                        at,
                    ])?;
            }
            Ok(true)
        })
    }

    /// Completes the run's ask step with the `answer` that the user's settings give, without its
    /// question having been open. `false` while the run is paused, when nothing is decided.
    pub(super) fn question_settled(
        &self,
        run_id: &str,
        step: &str,
        mut answer: Value,
    ) -> Result<bool, StoreError> {
        let at = self.stamp();
        answer["at"] = json!(at);
        self.write(|transaction| {
            if live(transaction, run_id)? == RunStatus::Paused {
                return Ok(false);
            }
            start_step(transaction, run_id, step, StepKind::Ask, &at)?;
            complete_step(transaction, run_id, step, &answer, None, &at)?;
            Ok(true)
        })
    }

    /// Takes back the answer that the user's settings gave to the question of the run's ask step,
    /// so that the run comes to it again and asks a person. An attempt of `after`, the step that
    /// goes on from it, is one no longer. `false` while the run is paused, when nothing changes.
    pub(super) fn question_reopened(
        &self,
        run_id: &str,
        step: &str,
        after: &str,
    ) -> Result<bool, StoreError> {
        let at = self.stamp();
        self.write(|transaction| {
            if live(transaction, run_id)? == RunStatus::Paused {
                return Ok(false);
            }
            transaction
                .prepare_cached(
                    "UPDATE workflow_steps SET status = 'interrupted', ended_at = ?4, \
                     detail = NULL, result_json = NULL, tern_checkpoint_json = NULL \
                     WHERE run_id = ?1 \
                       AND (name = ?2 OR (name = ?3 AND status = 'running'))",
                )?
                .execute([run_id, step, after, &at])?;
            Ok(true)
        })
    }

    /// Every open question of a run that has not ended, oldest first.
    pub fn questions(&self) -> Result<Vec<Question>, StoreError> {
        self.snapshot(open_questions)
    }

    /// The run's step's question while it is open.
    pub fn question(&self, run_id: &str, step: &str) -> Result<Option<Question>, StoreError> {
        self.snapshot(|transaction| open_question(transaction, run_id, step))
    }

    /// Records `who`'s answer to the asking `id` of the run's step's question, completing the step
    /// and closing the question in one transaction. Returns the step's output.
    pub fn question_answered(
        &self,
        run_id: &str,
        step: &str,
        id: &str,
        answer: &Answer,
        who: &Respondent,
    ) -> Result<Value, QuestionError> {
        let person = person(who)?;
        let at = self.stamp();
        self.decide(run_id, step, Some(id), |question| {
            let Some(choice) = question
                .choices
                .iter()
                .find(|choice| choice.value == answer.choice)
            else {
                return Err(QuestionError::InvalidChoice {
                    choice: answer.choice.clone(),
                    choices: question
                        .choices
                        .iter()
                        .map(|choice| choice.value.clone())
                        .collect(),
                });
            };
            let reason = reason(answer.reason.as_deref());
            if choice.require_reason && reason.is_none() {
                return Err(QuestionError::ReasonRequired {
                    choice: choice.value.clone(),
                });
            }
            let mut answered = json!({
                "outcome": "answered",
                "choice": choice.value,
                "reason": reason,
                "by": by(person),
                "at": at,
            });
            if let Some(Source::Value(approved)) = &choice.approves {
                answered["approves"] = approved.clone();
            }
            Ok(answered)
        })
    }

    /// What `choice` of the asking `id` of the run's step's question approves, if anything.
    pub(super) fn approved(
        &self,
        run_id: &str,
        step: &str,
        id: &str,
        choice: &str,
    ) -> Result<Option<Value>, QuestionError> {
        let question = self.snapshot(|transaction| asked(transaction, run_id, step, Some(id)))?;
        let picked = question.choices.into_iter().find(|has| has.value == choice);
        Ok(match picked.and_then(|choice| choice.approves) {
            Some(Source::Value(approved)) => Some(approved),
            _ => None,
        })
    }

    /// Withdraws the asking `id` of the run's step's question: it ends unanswered, and the run
    /// takes the plan's path for that. Returns the step's output.
    pub fn question_withdrawn(
        &self,
        run_id: &str,
        step: &str,
        id: &str,
        why: Option<&str>,
        who: &Respondent,
    ) -> Result<Value, QuestionError> {
        let person = person(who)?;
        let at = self.stamp();
        self.decide(run_id, step, Some(id), |_| {
            Ok(json!({
                "outcome": "withdrawn",
                "reason": reason(why),
                "by": by(person),
                "at": at,
            }))
        })
    }

    /// Ends the run that asked the asking `id` of its step's question as cancelled, saying
    /// `detail`, unless the question was decided or asked again since. Returns the threads of the
    /// steps it stopped, as [`run_ended`](Self::run_ended) does.
    pub fn question_cancelled(
        &self,
        run_id: &str,
        step: &str,
        id: &str,
        detail: &str,
        who: &Respondent,
    ) -> Result<Vec<StepThread>, QuestionError> {
        person(who)?;
        let at = self.stamp();
        self.write(|transaction| {
            asked(transaction, run_id, step, Some(id))?;
            Ok(end_run(
                transaction,
                run_id,
                Outcome::Cancelled,
                Some(detail),
                &Value::Null,
                &at,
            )?)
        })
    }

    /// Expires every open question whose deadline has passed, and returns their runs.
    pub fn questions_expired(&self) -> Result<Vec<String>, StoreError> {
        let now = self.now();
        let at = self.stamp();
        // Times are compared as times: the same instant can be written more than one way.
        let due = |deadline: &Option<String>| {
            deadline
                .as_deref()
                .and_then(|deadline| deadline.parse::<Timestamp>().ok())
                .is_some_and(|deadline| deadline <= now)
        };
        let open: Vec<(String, String, Option<String>)> = self.snapshot(|transaction| {
            transaction
                .prepare_cached(
                    "SELECT run_id, name, deadline FROM workflow_waits \
                     WHERE request_json IS NOT NULL AND signalled_at IS NULL \
                       AND deadline IS NOT NULL",
                )?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<_>>()
        })?;
        let mut expired = Vec::new();
        for (run_id, step, _) in open.into_iter().filter(|(_, _, deadline)| due(deadline)) {
            let outcome = self.decide(&run_id, &step, None, |question| {
                // Answered or given a later deadline since it was found.
                if due(&question.deadline) {
                    Ok(json!({ "outcome": "expired", "at": at }))
                } else {
                    Err(QuestionError::Stale {
                        run_id: run_id.clone(),
                        step: step.clone(),
                    })
                }
            });
            match outcome {
                Ok(_) => expired.push(run_id),
                Err(QuestionError::Store(error @ StoreError::Sqlite(_))) => return Err(error),
                // Decided, given a later deadline, or ended meanwhile.
                Err(
                    QuestionError::Decided { .. }
                    | QuestionError::NotAsked { .. }
                    | QuestionError::Stale { .. }
                    | QuestionError::Store(StoreError::Ended { .. } | StoreError::NoRun(_)),
                ) => {}
                // One question this tern cannot read does not keep the others from expiring.
                Err(error) => {
                    tracing::warn!(run = run_id, step, %error, "a workflow question could not expire");
                }
            }
        }
        Ok(expired)
    }

    /// Decides the open question of the run's step, the asking `id` when one is named: `outcome`
    /// gives the step's output from the question, and the step completes with it as the question
    /// closes.
    fn decide(
        &self,
        run_id: &str,
        step: &str,
        id: Option<&str>,
        outcome: impl FnOnce(&Question) -> Result<Value, QuestionError>,
    ) -> Result<Value, QuestionError> {
        let at = self.stamp();
        self.write(|transaction| {
            let question = asked(transaction, run_id, step, id)?;
            let output = outcome(&question)?;
            let running: Option<(StepStatus, u32)> = transaction
                .prepare_cached(
                    "SELECT status, attempts FROM workflow_steps WHERE run_id = ?1 AND name = ?2",
                )?
                .query_row([run_id, step], |row| {
                    Ok((named(row, 0, StepStatus::parse)?, count(row, 1)?))
                })
                .optional()?;
            if !matches!(running, Some((StepStatus::Running, _))) {
                // A question is only open while its step runs; one left without it is not this
                // run's to decide.
                return Err(QuestionError::NotAsked {
                    run_id: run_id.to_owned(),
                    step: step.to_owned(),
                });
            }
            complete_step(transaction, run_id, step, &output, None, &at)?;
            transaction
                .prepare_cached("DELETE FROM workflow_waits WHERE run_id = ?1 AND name = ?2")?
                .execute([run_id, step])?;
            Ok(output)
        })
    }
}
