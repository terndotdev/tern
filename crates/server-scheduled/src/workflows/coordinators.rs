//! Runs that the agent of a thread starts through tern's tools. That thread is the run's
//! coordinator.
//!
//! - An agent starts and resumes a run only within what its own thread may do, as that stands in
//!   the transaction that changes the run: no step works in a mode above the thread's. None sends
//!   something where others see it either, which is for a person to start, unless the user lets
//!   agents do that too ([`super::autonomy`]).
//! - It pauses, resumes and cancels only the runs its thread started. It goes on with none that a
//!   person paused, and never decides a question ([`super::questions`]).
//! - A run's coordinator is kept in upstream's `workflow_run_references`, as a thread the run leads
//!   to, in the transaction that starts the run. So it stays across a restart, and goes with the
//!   run when that is deleted.
//! - The coordinator is told, by a message of its own, when its run ends, asks a person something
//!   or is paused until someone resumes it: nothing has to ask how the run stands. What it was told
//!   is kept beside the link and the message has an id of its own, so a server that stops between
//!   the two tells nothing twice, and one that starts again tells what it still owes.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use rusqlite::{Transaction, params};
use serde_json::{Value, json};
use tern_protocol::server::WorkflowAutonomy;
use tern_server_mcp::ThreadCaller;
use tern_server_threads::threads::{Threads, watches};
use tern_server_threads::turns::intake::Limit;
use tokio::time::Instant;

use super::agent::{INTERACTION_MODE, RUNTIME_MODE};
use super::engine::{Engine, EngineError, PAUSED_BY_YOU, Start, TURNED_OFF};
use super::plan::{Plan, PlanStep};
use super::questions::open_questions;
use super::store::{self, StoreError, cut, named};
use super::{NewRun, Outcome, Run, RunStatus, StepKind, sentence};
use crate::agent::{Access, Barred};

/// The tools a coordinator reads its runs and acts on them with.
pub const READ_RUN: &str = "read_workflow_run";
pub const CONTROL_RUN: &str = "control_workflow_run";

const PAUSED_BY_COORDINATOR: &str =
    "Paused by the thread that started it. Resume the run to go on.";
const CANCELLED_BY_COORDINATOR: &str = "Cancelled by the thread that started it.";

/// What `workflow_run_references` says of a coordinator, beside upstream's `trigger` and `step`.
const ORIGIN: &str = "coordinator";
/// That the run ended, the last thing its coordinator is told.
const ENDED: &str = "ended";

/// How long until a coordinator that could not be told something is told it again.
const TELL_AGAIN: Duration = Duration::from_secs(30);
/// How often that is tried before it is given up, as for a thread that was archived.
const TRIES: u32 = 10;
/// How much of a title, a question or a reason a message repeats, in UTF-16 units.
const TOLD: usize = 500;

/// An agent, through tern's tools, in the thread it works in.
#[derive(Clone)]
pub struct Coordinator {
    thread_id: String,
    access: Access,
}

/// Why an agent may not do what it asked of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// Its thread has no turn under way any more.
    Gone,
    /// Another server's agent started its thread.
    Linked,
    /// A step works in a mode above its thread's: which of its modes, and the two of the step.
    Above {
        workflow: String,
        step: String,
        mode: &'static str,
        asked: String,
        limit: String,
    },
    /// The workflow sends something where others see it, which the user does not let agents start.
    Publishes {
        workflow: String,
    },
    /// Its thread did not start the run.
    NotItsRun {
        run_id: String,
    },
    PausedByPerson {
        run_id: String,
    },
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gone => f.write_str("The calling provider no longer owns an active thread run."),
            Self::Linked => {
                f.write_str("A linked caller cannot change this environment's workflows or runs.")
            }
            Self::Above {
                workflow,
                step,
                asked,
                limit,
                ..
            } => write!(
                f,
                "Step {step} of the {workflow} workflow works in {asked}, above this thread's \
                 {limit} limit. Ask the user to start it on the Workflows page."
            ),
            Self::Publishes { workflow } => write!(
                f,
                "The {workflow} workflow can send something where others see it, so only a person \
                 starts or resumes it. Ask the user to do it on the Workflows page. Only they can \
                 let agents do it too, in tern's settings."
            ),
            Self::NotItsRun { run_id } => write!(
                f,
                "This thread did not start workflow run {run_id}, so it cannot pause, resume or \
                 cancel it. Ask the user to do it on the Workflows page."
            ),
            Self::PausedByPerson { run_id } => write!(
                f,
                "A person paused workflow run {run_id}, so only a person resumes it. Ask the user \
                 whether it should go on."
            ),
        }
    }
}

impl From<Refused> for EngineError {
    fn from(refused: Refused) -> Self {
        Self::Refused(refused)
    }
}

/// The runtime and interaction modes `step` works in. One that only an earlier step's output tells
/// counts as the highest there is.
pub(super) fn modes(step: &PlanStep, input: &Value) -> (String, String) {
    let mode = |name: &str, highest: &str| {
        let from = step.inputs.iter().find(|input| input.name == name);
        let value = from.and_then(|has| has.from.resolve(input, &HashMap::new()).ok());
        let value = value.as_ref().and_then(Value::as_str);
        value.unwrap_or(highest).to_owned()
    };
    (
        mode(RUNTIME_MODE, "full-access"),
        mode(INTERACTION_MODE, "default"),
    )
}

/// Checks that an agent whose modes are `limit` may have a run of `plan` carried out, with what the
/// user lets agents do.
pub(super) fn within(
    plan: &Plan,
    workflow: &str,
    input: &Value,
    limit: &Limit,
    autonomy: WorkflowAutonomy,
) -> Result<(), Refused> {
    if plan.publishes() && !autonomy.agents_start {
        return Err(Refused::Publishes {
            workflow: workflow.to_owned(),
        });
    }
    let agents = plan
        .steps
        .iter()
        .filter(|step| step.kind == StepKind::Agent);
    for step in agents {
        let (runtime, interaction) = modes(step, input);
        if let Some(mode) = limit.exceeded(&runtime, &interaction) {
            return Err(Refused::Above {
                workflow: workflow.to_owned(),
                step: step.id.clone(),
                mode,
                asked: format!("{runtime}/{interaction}"),
                limit: format!("{}/{}", limit.runtime_mode, limit.interaction_mode),
            });
        }
    }
    Ok(())
}

impl Coordinator {
    pub fn new(caller: ThreadCaller, limit: Limit) -> Self {
        Self {
            thread_id: caller.thread_id.clone(),
            access: Access {
                caller: Some(caller),
                limit,
            },
        }
    }

    /// One whose thread is not looked at again, for tests without threads.
    #[cfg(test)]
    pub(super) fn unchecked(thread_id: &str, runtime_mode: &str, interaction_mode: &str) -> Self {
        Self {
            thread_id: thread_id.to_owned(),
            access: Access {
                caller: None,
                limit: Limit {
                    runtime_mode: runtime_mode.to_owned(),
                    interaction_mode: interaction_mode.to_owned(),
                },
            },
        }
    }

    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    /// What its thread may do as it stands in `transaction`.
    fn limit(&self, transaction: &Transaction<'_>) -> Result<Limit, EngineError> {
        let limit = self.access.live_limit(transaction, None);
        limit.map_err(|barred| match barred {
            Barred::Gone => Refused::Gone.into(),
            Barred::Linked => Refused::Linked.into(),
            Barred::Unread(error) => StoreError::Unreadable(format!(
                "the thread {}, which asked for this: {}",
                self.thread_id, error.message
            ))
            .into(),
        })
    }

    /// The run, when its thread started it, with what the thread may do.
    fn run(
        &self,
        transaction: &Transaction<'_>,
        run_id: &str,
    ) -> Result<(Run, Limit), EngineError> {
        let limit = self.limit(transaction)?;
        let run =
            store::run(transaction, run_id)?.ok_or_else(|| StoreError::NoRun(run_id.to_owned()))?;
        if run.summary.coordinator.as_deref() != Some(&self.thread_id) {
            return Err(Refused::NotItsRun {
                run_id: run_id.to_owned(),
            }
            .into());
        }
        Ok((run, limit))
    }
}

/// Keeps the thread as the coordinator of the run, which `transaction` starts.
fn link(
    transaction: &Transaction<'_>,
    run_id: &str,
    thread_id: &str,
    at: &str,
) -> Result<(), StoreError> {
    transaction
        .prepare_cached(
            "INSERT INTO workflow_run_references \
             (run_id, kind, key, address_json, title, steps_json, origin, noted_at) \
             VALUES (?1, 'thread', ?2, ?3, '', '[]', ?4, ?5)",
        )?
        .execute(params![
            run_id,
            thread_id,
            json!({ "threadId": thread_id }).to_string(),
            ORIGIN,
            at
        ])?;
    Ok(())
}

/// What a coordinator is to be told of its run.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Notice {
    pub run_id: String,
    pub thread_id: String,
    title: String,
    /// Names what is told among all its run tells: that it `ended`, or the question or the pause.
    pub key: String,
    pub what: What,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum What {
    Ended(RunStatus, Option<String>),
    /// The question's title.
    Asks(String),
    Paused(String),
}

impl Notice {
    /// The id its message is sent under: the same however often it is sent.
    fn id(&self) -> String {
        format!("workflow-notice:{}:{}", self.run_id, self.key)
    }

    /// What the conversation shows in its place, which tern's app says in the user's language
    /// (`tern_conversation::timeline`), and what the agent reads.
    pub fn words(&self) -> (Value, String) {
        let title = cut(&self.title, TOLD);
        let (outcome, summary, happened, next) = match &self.what {
            What::Ended(status, detail) => {
                let (outcome, ended) = match status {
                    RunStatus::Completed => ("completed", "completed"),
                    RunStatus::Skipped => ("completed", "skipped"),
                    RunStatus::Cancelled => ("cancelled", "cancelled"),
                    _ => ("completed", "stopped"),
                };
                let detail = detail.as_deref().map(|detail| said(" It says: ", detail));
                (
                    outcome,
                    format!("Workflow run {ended}"),
                    format!("has ended: it {ended}.{}", detail.unwrap_or_default()),
                    format!(
                        "Read it with {READ_RUN} for its result and its steps, then go on with \
                         what you started it for."
                    ),
                )
            }
            What::Asks(question) => (
                "updated",
                "Workflow run needs a decision".to_owned(),
                format!("waits for a person to decide{}", said(": ", question)),
                format!(
                    "Only a person can decide, on the Workflows page. Read it with {READ_RUN}, \
                     and tell the user what is asked and what bears on it. You are told when the \
                     run ends."
                ),
            ),
            What::Paused(why) => (
                "failed",
                "Workflow run paused".to_owned(),
                format!(
                    "is paused until someone resumes or cancels it.{}",
                    said(" It says: ", why)
                ),
                format!(
                    "Read it with {READ_RUN}. Resume or cancel it with {CONTROL_RUN} when that is \
                     yours to decide, and ask the user when it is not."
                ),
            ),
        };
        let notification = json!({
            "source": { "kind": "background_task", "workflowRunId": self.run_id },
            "outcome": outcome,
            "summary": format!("{summary}: {title}"),
        });
        let text = format!(
            "The workflow run {title:?} ({}), which this thread started, {happened} {next}",
            self.run_id
        );
        (notification, text)
    }
}

/// `text` as a run gave it, quoted and as a sentence, after `before`.
fn said(before: &str, text: &str) -> String {
    let text = cut(text.trim(), TOLD);
    sentence(&format!("{before}{text:?}"))
}

/// Everything the coordinators of runs were not told yet, the first started first.
pub(super) fn owed(transaction: &Transaction<'_>) -> Result<Vec<Notice>, StoreError> {
    type Row = (String, String, Option<String>, String);
    type Stands = (RunStatus, bool, Option<String>, String);
    let runs: Vec<(Row, Stands)> = transaction
        .prepare_cached(
            "SELECT r.run_id, c.key, c.state, r.title, r.status, r.held, r.detail, r.updated_at \
             FROM workflow_run_references c JOIN workflow_runs r ON r.run_id = c.run_id \
             WHERE c.origin = ?1 AND c.state IS NOT ?2 ORDER BY c.noted_at, c.rowid",
        )?
        .query_map([ORIGIN, &kept_as([ENDED])], |row| {
            Ok((
                (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?),
                (
                    named(row, 4, RunStatus::parse)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ),
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if runs.is_empty() {
        return Ok(Vec::new());
    }
    let questions = open_questions(transaction)?;
    let mut owed = Vec::new();
    for ((run_id, thread_id, kept, title), (status, held, detail, updated_at)) in runs {
        let mut stands = Vec::new();
        if status.has_ended() {
            stands.push((ENDED.to_owned(), What::Ended(status, detail)));
        } else {
            let asked = questions.iter().filter(|asked| asked.run_id == run_id);
            stands.extend(asked.map(|asked| {
                let title = asked.title.clone();
                (format!("question:{}", asked.id), What::Asks(title))
            }));
            // What a person or the coordinator itself did is no news to either.
            let chosen = [PAUSED_BY_YOU, PAUSED_BY_COORDINATOR, TURNED_OFF];
            let why = detail.filter(|why| held && !chosen.contains(&why.as_str()));
            if let Some(why) = why.filter(|_| status == RunStatus::Paused) {
                stands.push((format!("paused:{updated_at}"), What::Paused(why)));
            }
        }
        let told = told_before(kept.as_deref());
        let news = stands.into_iter().filter(|(key, _)| !told.contains(key));
        owed.extend(news.map(|(key, what)| Notice {
            run_id: run_id.clone(),
            thread_id: thread_id.clone(),
            title: title.clone(),
            key,
            what,
        }));
    }
    Ok(owed)
}

/// The keys of what a coordinator was told, as its link keeps them.
fn kept_as<'a>(keys: impl IntoIterator<Item = &'a str>) -> String {
    Value::from_iter(keys).to_string()
}

fn told_before(kept: Option<&str>) -> Vec<String> {
    let kept = kept.and_then(|kept| serde_json::from_str(kept).ok());
    kept.unwrap_or_default()
}

/// Keeps that the coordinator of the run was told `key`. Nothing follows the run's end, so that
/// alone is kept then.
pub(super) fn told(
    transaction: &Transaction<'_>,
    run_id: &str,
    key: &str,
) -> Result<(), StoreError> {
    let kept: Vec<Option<String>> = transaction
        .prepare_cached(
            "SELECT state FROM workflow_run_references WHERE run_id = ?1 AND origin = ?2",
        )?
        .query_map([run_id, ORIGIN], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let before = told_before(kept.first().and_then(Option::as_deref));
    if before.iter().any(|told| told == key || told == ENDED) {
        return Ok(());
    }
    let before = before.iter().filter(|_| key != ENDED).map(String::as_str);
    transaction
        .prepare_cached(
            "UPDATE workflow_run_references SET state = ?3 WHERE run_id = ?1 AND origin = ?2",
        )?
        .execute([run_id, ORIGIN, &kept_as(before.chain([key]))])?;
    Ok(())
}

impl Engine {
    /// Starts a run for `by`, which is told how it goes, as [`start`](Self::start) does for a
    /// person. Checked in the transaction that starts it, since what the thread and agents at all may
    /// do can change while this waits.
    pub async fn start_for(
        self: &Arc<Self>,
        run: NewRun,
        by: Coordinator,
    ) -> Result<(Run, bool), EngineError> {
        if !self.enabled() {
            return Err(EngineError::Off);
        }
        let template = self.template(&run.workflow, run.version).await?;
        template.startable(Start::Manual)?;
        let plan = template.plan(&run.input)?;
        let engine = self.clone();
        let start = move |transaction: &Transaction<'_>, at: &str| {
            let limit = by.limit(transaction)?;
            within(&plan, &run.workflow, &run.input, &limit, engine.autonomy())?;
            let (mut run, started) = store::start_run(transaction, &run, at)?;
            if started {
                link(transaction, &run.summary.id, by.thread_id(), at)?;
                run.summary.coordinator = Some(by.thread_id);
            }
            Ok((run, started))
        };
        let (run, started) = self.changed(start).await?;
        if started {
            self.drive(run.summary.id.clone());
        }
        Ok((run, started))
    }

    /// Pauses the run for `by`, whose thread started it: the step under way finishes. `false` when
    /// it already was paused.
    pub async fn pause_for(
        self: &Arc<Self>,
        run_id: &str,
        by: Coordinator,
    ) -> Result<bool, EngineError> {
        let id = run_id.to_owned();
        let pause = move |transaction: &Transaction<'_>, at: &str| {
            by.run(transaction, &id)?;
            let detail = PAUSED_BY_COORDINATOR;
            Ok(store::pause(transaction, &id, detail, true, at)?)
        };
        let paused = self.changed(pause).await?;
        self.hand_out(Vec::new()).await;
        Ok(paused)
    }

    /// Resumes the run for `by`, whose thread started it, within what the thread may do now.
    /// `false` when it was not paused.
    pub async fn resume_for(
        self: &Arc<Self>,
        run_id: &str,
        by: Coordinator,
    ) -> Result<bool, EngineError> {
        if !self.enabled() {
            return Err(EngineError::Off);
        }
        let (id, engine) = (run_id.to_owned(), self.clone());
        let resume = move |transaction: &Transaction<'_>, at: &str| {
            let (run, limit) = by.run(transaction, &id)?;
            // One that has ended says so, whatever its plan asks.
            store::live(transaction, &id)?;
            if run.summary.detail.as_deref() == Some(PAUSED_BY_YOU) {
                return Err(Refused::PausedByPerson { run_id: id }.into());
            }
            let plan = engine.plan(&run)?;
            let workflow = &run.summary.workflow;
            within(&plan, workflow, &run.input, &limit, engine.autonomy())?;
            Ok(store::resume(transaction, &id, None, at)?)
        };
        let resumed = self.changed(resume).await?;
        if resumed {
            self.drive(run_id.to_owned());
        }
        Ok(resumed)
    }

    /// Ends the run as cancelled for `by`, whose thread started it and is not told so again.
    pub async fn cancel_for(
        self: &Arc<Self>,
        run_id: &str,
        by: Coordinator,
    ) -> Result<(), EngineError> {
        let id = run_id.to_owned();
        let cancel = move |transaction: &Transaction<'_>, at: &str| {
            by.run(transaction, &id)?;
            let (outcome, detail) = (Outcome::Cancelled, Some(CANCELLED_BY_COORDINATOR));
            let stopped = store::end_run(transaction, &id, outcome, detail, &Value::Null, at)?;
            told(transaction, &id, ENDED)?;
            Ok(stopped)
        };
        let stopped = self.changed(cancel).await?;
        self.stopped(run_id, stopped).await;
        Ok(())
    }

    /// Makes `change` in one transaction of the records, which is given the time it is made at.
    async fn changed<T: Send + 'static>(
        &self,
        change: impl FnOnce(&Transaction<'_>, &str) -> Result<T, EngineError> + Send + 'static,
    ) -> Result<T, EngineError> {
        let store = self.store();
        let made = store.blocking_with(move |store| {
            let at = store.stamp();
            store.write(|transaction| change(transaction, &at))
        });
        made.await
    }

    /// Tells the coordinators of runs what they are owed, from now on whenever a run changes, for
    /// as long as the engine lives. What workflows being off kept back is told once they are on.
    pub fn tell_coordinators(self: &Arc<Self>, threads: Arc<Threads>) {
        let (mut changes, mut switched) = (self.store().changes(), self.switched());
        let engine = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut failed = HashMap::new();
            loop {
                changes.borrow_and_update();
                switched.borrow_and_update();
                let Some(live) = engine.upgrade() else { return };
                let again = live.tell_owed(&threads, &mut failed).await;
                drop(live);
                tokio::select! {
                    changed = changes.changed() => if changed.is_err() { return },
                    changed = switched.changed() => if changed.is_err() { return },
                    () = tokio::time::sleep(TELL_AGAIN), if again => {}
                }
            }
        });
    }

    /// Tells what is owed now. `true` when something is still owed, to try again later. `failed`
    /// has how often each notice could not be told, and when last.
    async fn tell_owed(
        &self,
        threads: &Arc<Threads>,
        failed: &mut HashMap<String, (u32, Instant)>,
    ) -> bool {
        if !self.enabled() {
            return false;
        }
        let notices = match self.store().blocking(|store| store.snapshot(owed)).await {
            Ok(notices) => notices,
            Err(error) => {
                tracing::warn!(%error, "could not read what the threads that started workflow runs are to be told");
                return true;
            }
        };
        let mut again = false;
        for notice in notices {
            let id = notice.id();
            let (tries, last) = failed.get(&id).copied().unzip();
            if last.is_some_and(|last: Instant| last.elapsed() < TELL_AGAIN) {
                again = true;
                continue;
            }
            let (notification, text) = notice.words();
            let message = watches::notice(format!("message:{id}"), text, notification);
            let command = format!("command:{id}");
            let sent = threads.tell(command, &notice.thread_id, message).await;
            if let Err(error) = sent {
                let tries = tries.unwrap_or(0) + 1;
                tracing::warn!(
                    run = notice.run_id,
                    thread = notice.thread_id,
                    tries,
                    error,
                    "the thread that started a workflow run could not be told how it goes"
                );
                if tries < TRIES {
                    failed.insert(id, (tries, Instant::now()));
                    again = true;
                    continue;
                }
            }
            failed.remove(&id);
            let Notice { run_id, key, .. } = notice;
            let kept = self
                .store()
                .blocking(move |store| store.write(|transaction| told(transaction, &run_id, &key)));
            if let Err(error) = kept.await {
                // It is sent again under the same id then, which its thread takes only once.
                tracing::warn!(%error, "could not keep what a workflow run's coordinator was told");
                again = true;
            }
        }
        again
    }
}
