//! The workflow records as clients read them (`tern_protocol::workflow`).
//!
//! - Each view is read in one transaction together with the records' revision, so its parts agree
//!   and a client can tell an older view from a newer one.
//! - A view holds what a person needs to follow a run. What only the server uses stays out: a
//!   run's inputs and the key it was started under, the turns of its agent steps, its checkpoints,
//!   the names of its pools, the patch a review read, and the session that decided a question,
//!   whose client a view names instead. A run's worktrees are shown with their folders, as a
//!   thread's is, for a person to find what is in them.
//! - A schedule's view also holds the inputs its runs start with, as a scheduled task's holds its
//!   prompt, since a person edits them.

use std::collections::HashMap;

use rusqlite::{Transaction, params};
use serde_json::{Map, Value};
use tern_protocol::ids::{
    ProjectId, ThreadId, WorkflowQuestionId, WorkflowRunId, WorkflowTriggerId,
};
use tern_protocol::scheduled_task::Schedule;
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WORKFLOW_HISTORY_PAGE, WorkflowAgentLock, WorkflowChoice, WorkflowDecision,
    WorkflowDecisionOutcome, WorkflowFanOut, WorkflowHistoryCursor, WorkflowHistoryPage,
    WorkflowPath, WorkflowPlan, WorkflowPlanQuestion, WorkflowPlanStep, WorkflowQuestion,
    WorkflowReference, WorkflowRun, WorkflowRunDetail, WorkflowRunStatus, WorkflowRunSubject,
    WorkflowRunsSnapshot, WorkflowSkipReason, WorkflowSkippedOccurrence, WorkflowStep,
    WorkflowStepAccess, WorkflowStepKind, WorkflowStepStatus, WorkflowThread, WorkflowTrigger,
    WorkflowTriggerRun, WorkflowTriggersSnapshot, WorkflowWait, WorkflowWorktree,
    WorkflowWorktreeState,
};
use tern_server_threads::turns::intake::model_selection;

use super::agent::RUNTIME_MODE;
use super::agents::{self, Agents, Lock};
use super::autonomy;
use super::definitions::{self, views::template};
use super::engine::{Engine, Template, Templates};
use super::plan::{Ask, Choice, Each, Plan, PlanStep, Target, Transition};
use super::questions::{self, Question};
use super::returns::RETURNS;
use super::store::{
    self, SUMMARY_COLUMNS, StoreError, history_revision, kept, read_summary, revision,
};
use super::triggers::{self, SkipReason, Skipped, Trigger};
use super::workspace::changes::PATCH;
use super::workspace::{Worktree, worktrees};
use super::{
    RunStatus, RunSummary, Step, StepKind, StepStatus, StepThread, Subject, WorktreeState,
};
use crate::schedule::iso;
use crate::zone_name;

impl Engine {
    /// Every run that has not ended, those that have and are pinned, the first page of the others
    /// that have, and the open questions.
    pub async fn overview(&self) -> Result<WorkflowRunsSnapshot, StoreError> {
        let read = self
            .store()
            .blocking(|store| {
                store.snapshot(|transaction| {
                    Ok::<_, StoreError>((
                        (revision(transaction)?, history_revision(transaction)?),
                        unfinished(transaction)?,
                        pinned(transaction)?,
                        ended(transaction, None)?,
                        questions::open_questions(transaction)?,
                        definitions::templates(transaction)?,
                    ))
                })
            })
            .await?;
        let (revisions, unfinished, pinned, (ended, history), questions, defined) = read;
        let (revision, history_revision) = revisions;
        let templates = self.templates();
        Ok(WorkflowRunsSnapshot {
            revision,
            workflows: templates
                .iter()
                .cloned()
                .chain(defined)
                .map(template)
                .collect(),
            runs: unfinished
                .into_iter()
                .chain(
                    pinned
                        .into_iter()
                        .chain(ended)
                        .map(|ended| (ended, Vec::new())),
                )
                .map(|(summary, steps)| run(summary, steps, templates))
                .collect(),
            history,
            history_revision,
            questions: questions.into_iter().map(question).collect(),
        })
    }

    /// A page of the runs that have ended, from behind `before` on.
    pub async fn history(
        &self,
        before: Option<WorkflowHistoryCursor>,
    ) -> Result<WorkflowHistoryPage, StoreError> {
        let (revision, (runs, next)) = self
            .store()
            .blocking(move |store| {
                store.snapshot(|transaction| {
                    Ok::<_, StoreError>((
                        revision(transaction)?,
                        ended(transaction, before.as_ref())?,
                    ))
                })
            })
            .await?;
        Ok(WorkflowHistoryPage {
            revision,
            runs: runs
                .into_iter()
                .map(|summary| run(summary, Vec::new(), self.templates()))
                .collect(),
            next,
        })
    }

    /// The run with its plan, the steps it has come to and the worktrees it made.
    pub async fn detail(&self, run_id: &str) -> Result<WorkflowRunDetail, StoreError> {
        let id = run_id.to_owned();
        let (revision, found, steps, checkpoints, made, assigned) = self
            .store()
            .blocking(move |store| {
                store.snapshot(|transaction| {
                    let found = store::run(transaction, &id)?
                        .ok_or_else(|| StoreError::NoRun(id.clone()))?;
                    Ok::<_, StoreError>((
                        revision(transaction)?,
                        found,
                        store::steps(transaction, &id)?,
                        store::checkpoints(transaction, &id)?,
                        worktrees(transaction, &id)?,
                        agents::read(transaction, &id)?,
                    ))
                })
            })
            .await?;
        let mut outputs: HashMap<String, Value> = checkpoints
            .into_iter()
            .map(|(step, checkpoint)| (step, checkpoint.output))
            .collect();
        let plan = self.plan(&found).ok();
        let plan = plan.map(|plan| plan.unfolded(&mut outputs));
        let (mut summary, input) = (found.summary, found.input);
        let current = if summary.status.has_ended() {
            Vec::new()
        } else {
            steps
                .iter()
                .filter(|step| step.status != StepStatus::Completed)
                .map(|step| step.name.clone())
                .collect()
        };
        let result = summary.result.take().filter(|result| !result.is_null());
        let plan = plan.map(|plan| {
            let agents = Agents {
                plan: &plan,
                input: &input,
                outputs: &outputs,
                assigned: &assigned,
            };
            view_plan(agents, Some((summary.status, &steps)))
        });
        Ok(WorkflowRunDetail {
            revision,
            run: run(summary, current, self.templates()),
            plan,
            steps: steps
                .into_iter()
                .map(|record| step(record, &outputs))
                .collect(),
            worktrees: made.into_iter().map(worktree).collect(),
            result: result.map(shown),
        })
    }

    /// Every schedule that starts workflows, and the zone their times of day are in.
    pub async fn schedules(&self) -> Result<WorkflowTriggersSnapshot, StoreError> {
        let (revision, saved, defined, zone) = self
            .store()
            .blocking(|store| {
                let zone = zone_name(&store.time_zone());
                store.snapshot(|transaction| {
                    Ok::<_, StoreError>((
                        revision(transaction)?,
                        triggers::all(transaction)?,
                        definitions::templates(transaction)?,
                        zone,
                    ))
                })
            })
            .await?;
        let offered: Vec<Template> = self.templates().iter().cloned().chain(defined).collect();
        let shown = |saved| trigger(saved, &offered);
        Ok(WorkflowTriggersSnapshot {
            revision,
            triggers: saved.into_iter().map(shown).collect(),
            time_zone: zone,
        })
    }
}

/// The runs that have not ended, newest first, each with the steps it is at.
fn unfinished(transaction: &Transaction<'_>) -> Result<Vec<(RunSummary, Vec<String>)>, StoreError> {
    let mut steps: HashMap<String, Vec<String>> = HashMap::new();
    let at: Vec<(String, String)> = transaction
        .prepare_cached(
            "SELECT s.run_id, s.name FROM workflow_runs r \
             JOIN workflow_steps s ON s.run_id = r.run_id \
             WHERE r.ended_at IS NULL AND s.status != 'completed' \
             ORDER BY s.started_at, s.rowid",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (run_id, step) in at {
        steps.entry(run_id).or_default().push(step);
    }
    let runs: Vec<RunSummary> = transaction
        .prepare_cached(&format!(
            "SELECT {SUMMARY_COLUMNS} FROM workflow_runs WHERE ended_at IS NULL \
             ORDER BY started_at DESC, rowid DESC"
        ))?
        .query_map([], read_summary)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(runs
        .into_iter()
        .map(|run| {
            let steps = steps.remove(&run.id).unwrap_or_default();
            (run, steps)
        })
        .collect())
}

/// The runs that have ended and are pinned, the last to end first.
fn pinned(transaction: &Transaction<'_>) -> Result<Vec<RunSummary>, StoreError> {
    Ok(transaction
        .prepare_cached(&format!(
            "SELECT {SUMMARY_COLUMNS} FROM workflow_runs \
             WHERE ended_at IS NOT NULL AND tern_pinned_at IS NOT NULL \
             ORDER BY ended_at DESC, run_id DESC"
        ))?
        .query_map([], read_summary)?
        .collect::<rusqlite::Result<_>>()?)
}

/// The page of runs that have ended behind `before`, the last to end first, and where the next
/// page goes on. Runs that end meanwhile are ahead of it, so the pages neither skip nor repeat one.
/// The pinned ones are in none of them, as [`pinned`] has them.
fn ended(
    transaction: &Transaction<'_>,
    before: Option<&WorkflowHistoryCursor>,
) -> Result<(Vec<RunSummary>, Option<WorkflowHistoryCursor>), StoreError> {
    let mut runs: Vec<RunSummary> = transaction
        .prepare_cached(&format!(
            "SELECT {SUMMARY_COLUMNS} FROM workflow_runs \
             WHERE ended_at IS NOT NULL AND tern_pinned_at IS NULL \
               AND (?1 IS NULL OR (ended_at, run_id) < (?1, ?2)) \
             ORDER BY ended_at DESC, run_id DESC LIMIT {}",
            // One more than the page, to know whether another follows it.
            WORKFLOW_HISTORY_PAGE + 1
        ))?
        .query_map(
            params![
                before.map(|before| &before.ended_at),
                before.map(|before| before.run_id.as_str()),
            ],
            read_summary,
        )?
        .collect::<rusqlite::Result<_>>()?;
    let more = runs.len() > WORKFLOW_HISTORY_PAGE;
    runs.truncate(WORKFLOW_HISTORY_PAGE);
    let next = runs.last().filter(|_| more).and_then(|last| {
        Some(WorkflowHistoryCursor {
            ended_at: last.ended_at.clone()?,
            run_id: WorkflowRunId(last.id.clone()),
        })
    });
    Ok((runs, next))
}

fn run(summary: RunSummary, current_steps: Vec<String>, templates: &Templates) -> WorkflowRun {
    // A waiting run's detail is a code for what it waits on, then the step or the pool.
    let waiting = summary.status == RunStatus::Waiting;
    let (detail, waits_on) = if waiting {
        let on = summary.detail.as_deref().unwrap_or_default();
        let on = match on.split(' ').next() {
            Some("question") => WorkflowWait::Question,
            Some("agent") => WorkflowWait::Agent,
            Some("queue") => WorkflowWait::Queue,
            Some("signal") => WorkflowWait::Signal,
            _ => WorkflowWait::Unknown,
        };
        (None, Some(on))
    } else {
        (summary.detail.clone(), None)
    };
    WorkflowRun {
        resumes_at: Engine::resumes_at(&summary).map(iso),
        retired: summary.definition_hash.is_none()
            && templates.find(&summary.workflow, summary.version).is_none(),
        definition_hash: summary.definition_hash,
        run_id: WorkflowRunId(summary.id),
        workflow: summary.workflow,
        version: summary.version,
        started_title: summary.renamed.is_some().then(|| summary.title.clone()),
        title: summary.renamed.unwrap_or(summary.title),
        pinned_at: summary.pinned_at,
        subject: summary.subject.map(subject),
        coordinator: summary.coordinator.map(|thread_id| WorkflowThread {
            thread_id: ThreadId(thread_id),
            environment_id: None,
        }),
        status: status(summary.status),
        detail,
        waits_on,
        current_steps,
        pauses: summary.pauses,
        started_at: summary.started_at,
        updated_at: summary.updated_at,
        ended_at: summary.ended_at,
    }
}

fn subject(subject: Subject) -> WorkflowRunSubject {
    WorkflowRunSubject {
        kind: subject.kind,
        key: subject.key,
        title: subject.title,
        url: subject.url,
    }
}

/// The schedule, on a server that has the templates `offered`.
pub(super) fn trigger(saved: Trigger, offered: &[Template]) -> WorkflowTrigger {
    let kept = saved.configuration;
    let has = |offered: &Template| {
        (&offered.workflow, offered.version) == (&kept.workflow, kept.template_version)
    };
    WorkflowTrigger {
        trigger_id: WorkflowTriggerId(saved.id),
        configuration_version: saved.version,
        retired: !offered.iter().any(has),
        workflow: kept.workflow,
        version: kept.template_version,
        title: kept.title,
        input: by_name(kept.input),
        subject: kept.subject.map(subject),
        schedule: serde_json::from_value(kept.schedule).unwrap_or(Schedule::Other),
        github: kept.github.map(|filter| {
            let filter = serde_json::to_value(filter).and_then(serde_json::from_value);
            filter.unwrap_or_default()
        }),
        enabled: kept.enabled,
        next_at: saved.next_at.map(iso),
        last_run: saved.last_run.map(|last| WorkflowTriggerRun {
            run_id: WorkflowRunId(last.run_id),
            due_at: last.due_at,
        }),
        skipped: saved.skipped.into_iter().rev().map(skipped).collect(),
        created_at: saved.created_at,
        updated_at: saved.updated_at,
    }
}

fn skipped(skipped: Skipped) -> WorkflowSkippedOccurrence {
    WorkflowSkippedOccurrence {
        due_at: skipped.due_at,
        reason: match skipped.reason {
            SkipReason::Missed => WorkflowSkipReason::Missed,
            SkipReason::Overlap => WorkflowSkipReason::Overlap,
            SkipReason::Refused => WorkflowSkipReason::Refused,
            SkipReason::Untrusted => WorkflowSkipReason::Untrusted,
            SkipReason::Unread => WorkflowSkipReason::Unread,
        },
        detail: skipped.detail,
        run_id: skipped.run_id.map(WorkflowRunId),
    }
}

/// The inputs a schedule keeps, which are saved as an object.
pub(super) fn by_name(input: Value) -> Map<String, Value> {
    match input {
        Value::Object(input) => input,
        _ => Map::new(),
    }
}

fn status(status: RunStatus) -> WorkflowRunStatus {
    match status {
        RunStatus::Running => WorkflowRunStatus::Running,
        RunStatus::Waiting => WorkflowRunStatus::Waiting,
        RunStatus::Paused => WorkflowRunStatus::Paused,
        RunStatus::Completed => WorkflowRunStatus::Completed,
        RunStatus::Stopped => WorkflowRunStatus::Stopped,
        RunStatus::Skipped => WorkflowRunStatus::Skipped,
        RunStatus::Cancelled => WorkflowRunStatus::Cancelled,
    }
}

fn kind(kind: StepKind) -> WorkflowStepKind {
    match kind {
        StepKind::Step => WorkflowStepKind::Step,
        StepKind::Wait => WorkflowStepKind::Wait,
        StepKind::Agent => WorkflowStepKind::Agent,
        StepKind::Ask => WorkflowStepKind::Ask,
        StepKind::Sleep => WorkflowStepKind::Sleep,
        StepKind::Queue => WorkflowStepKind::Queue,
    }
}

fn thread(thread: StepThread) -> WorkflowThread {
    WorkflowThread {
        thread_id: ThreadId(thread.thread_id),
        environment_id: thread.environment_id,
    }
}

/// The step as recorded, with what it produced from its whole output in `outputs`.
fn step(record: Step, outputs: &HashMap<String, Value>) -> WorkflowStep {
    let output = outputs.get(&record.name);
    let (result, decided) = match record.kind {
        StepKind::Ask => (None, output.and_then(decision)),
        // What it returned is in its answer too. The rest of an agent's output says where that
        // came from.
        StepKind::Agent => (
            output.and_then(|output| output.get(RETURNS).or_else(|| output.get("answer"))),
            None,
        ),
        _ => (output, None),
    };
    let mut result = result.cloned();
    // What an agent returned under that name is no patch of tern's.
    if let Some(Value::Object(fields)) = &mut result
        && record.kind != StepKind::Agent
    {
        fields.shift_remove(PATCH);
    }
    let result = result.map(shown);
    let notice = output.filter(|_| record.kind == StepKind::Agent);
    let notice = notice.and_then(|output| output["notice"].as_str());
    WorkflowStep {
        kind: kind(record.kind),
        status: match record.status {
            StepStatus::Queued => WorkflowStepStatus::Queued,
            StepStatus::Running => WorkflowStepStatus::Running,
            StepStatus::Completed => WorkflowStepStatus::Completed,
            StepStatus::Failed => WorkflowStepStatus::Failed,
            StepStatus::Interrupted => WorkflowStepStatus::Interrupted,
        },
        name: record.name,
        attempts: record.attempts,
        detail: record.detail.or_else(|| notice.map(str::to_owned)),
        ahead: record.queue.map(|queue| queue.ahead),
        thread: record.thread.map(thread),
        said: record
            .said
            .filter(|said| result.as_ref().and_then(Value::as_str) != Some(said)),
        result,
        decision: decided,
        started_at: record.started_at,
        ended_at: record.ended_at,
    }
}

pub(super) fn worktree(made: Worktree) -> WorkflowWorktree {
    WorkflowWorktree {
        key: made.key,
        state: match made.state {
            WorktreeState::Making => WorkflowWorktreeState::Making,
            WorktreeState::Kept => WorkflowWorktreeState::Kept,
            WorktreeState::Unfinished => WorkflowWorktreeState::Unfinished,
            WorktreeState::BranchKept => WorkflowWorktreeState::BranchKept,
            WorktreeState::Removed => WorkflowWorktreeState::Removed,
        },
        project_id: ProjectId(made.project_id),
        path: made.path,
        branch: made.branch,
        base_ref: made.base_ref,
        base_commit: made.base_commit,
        steps: made.steps,
    }
}

/// How a question ended, from its step's output.
pub(super) fn decision(output: &Value) -> Option<WorkflowDecision> {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    Some(WorkflowDecision {
        outcome: match output["outcome"].as_str()? {
            "answered" => WorkflowDecisionOutcome::Answered,
            "withdrawn" => WorkflowDecisionOutcome::Withdrawn,
            "expired" => WorkflowDecisionOutcome::Expired,
            _ => WorkflowDecisionOutcome::Unknown,
        },
        choice: text(&output["choice"]),
        reason: text(&output["reason"]),
        by: text(&output["by"]["label"]),
        automatic: autonomy::setting_of(output).is_some(),
        at: text(&output["at"])?,
    })
}

/// A value as clients read it: without the sessions in it, and when it is too long to show, the
/// start of its text.
fn shown(mut value: Value) -> Value {
    without_sessions(&mut value);
    if let Value::String(text) = &value {
        return Value::String(kept(text));
    }
    let whole = value.to_string();
    let start = kept(&whole);
    if start.len() == whole.len() {
        value
    } else {
        Value::String(start)
    }
}

/// Takes the session out of every decision in `value`, which a step or a run can pass on as what
/// it produced.
fn without_sessions(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            if let Some(Value::Object(by)) = fields.get_mut("by") {
                by.shift_remove("sessionId");
            }
            fields.values_mut().for_each(without_sessions);
        }
        Value::Array(items) => items.iter_mut().for_each(without_sessions),
        _ => {}
    }
}

/// The choice as clients read it, with the model `named` gives for the step it goes by.
fn choice(choice: &Choice, named: impl FnOnce(&str) -> Option<String>) -> WorkflowChoice {
    WorkflowChoice {
        value: choice.value.clone(),
        description: choice.described(named),
        require_reason: choice.require_reason,
    }
}

fn question(question: Question) -> WorkflowQuestion {
    WorkflowQuestion {
        run_id: WorkflowRunId(question.run_id),
        name: question.step,
        question_id: WorkflowQuestionId(question.id),
        title: question.title,
        text: question.text,
        // An open question has the models in its words already.
        choices: question
            .choices
            .iter()
            .map(|has| choice(has, |_| None))
            .collect(),
        references: question
            .references
            .into_iter()
            .map(|reference| WorkflowReference {
                step: reference.step,
                thread: reference.thread.map(thread),
            })
            .collect(),
        asked_at: question.asked_at,
        deadline: question.deadline,
    }
}

/// The plan's graph, with what its steps read filled in as far as the run's inputs, the agents a
/// person gave its steps and the outputs of its completed steps say. A run that follows it has its
/// status and the records of its steps in `run`. A step that works through a list is shown until
/// the list is there, and its workers from then on.
pub(super) fn view_plan(agents: Agents<'_>, run: Option<(RunStatus, &[Step])>) -> WorkflowPlan {
    let lock = |step: &PlanStep| {
        let (status, records) = run.filter(|_| agents::has_agent(step))?;
        let record = records.iter().find(|record| record.name == step.id);
        Some(agents::lock(status, record))
    };
    let step = |step: &PlanStep| WorkflowPlanStep {
        name: step.id.clone(),
        kind: kind(step.kind),
        model_selection: model(step, agents),
        access: (step.kind != StepKind::Ask).then(|| access(step, agents)),
        agent_editable: lock(step) == Some(None),
        agent_lock: lock(step).flatten().map(|lock| match lock {
            Lock::Running => WorkflowAgentLock::Running,
            Lock::Completed => WorkflowAgentLock::Completed,
            Lock::Retrying => WorkflowAgentLock::Retrying,
            Lock::Failed => WorkflowAgentLock::Failed,
            Lock::Ended => WorkflowAgentLock::Ended,
        }),
        question: step.ask.as_ref().map(|ask| plan_question(ask, agents)),
        fan_out: fan_out(step, agents.plan),
        next: match &step.next {
            Transition::To(target) => vec![path(None, target, agents.plan)],
            Transition::Branch {
                cases, otherwise, ..
            } => cases
                .iter()
                .map(|(value, target)| {
                    let value = value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned);
                    path(Some(value), target, agents.plan)
                })
                .chain([path(None, otherwise, agents.plan)])
                .collect(),
        },
    };
    let stood_for = |step: &&PlanStep| {
        step.each
            .as_ref()
            .is_some_and(|each| each.workers.is_some())
    };
    let steps = agents.plan.steps.iter().filter(|step| !stood_for(step));
    WorkflowPlan {
        start: agents.plan.leads(&agents.plan.start),
        steps: steps.map(step).collect(),
    }
}

/// The list the step works through, or the part of it that it does as a worker.
fn fan_out(step: &PlanStep, plan: &Plan) -> Option<WorkflowFanOut> {
    let shown = |of: &PlanStep, each: &Each, worker| WorkflowFanOut {
        step: of.id.clone(),
        worker,
        most: each.most,
        at_once: each.at_once,
    };
    if let Some(each) = &step.each {
        return Some(shown(step, each, None));
    }
    let worker = step.worker.as_ref()?;
    let of = plan.step(&worker.of)?;
    Some(shown(of, of.each.as_ref()?, Some(worker.number)))
}

/// What an agent step runs on, once that is known.
fn model(step: &PlanStep, agents: Agents<'_>) -> Option<ModelSelection> {
    let selection = agents.of(step)?;
    model_selection(Some(&selection)).ok().map(ModelSelection)
}

/// What the step may do.
fn access(step: &PlanStep, agents: Agents<'_>) -> WorkflowStepAccess {
    let mode = step.inputs.iter().find(|input| input.name == RUNTIME_MODE);
    let mode = mode.and_then(|mode| mode.from.resolve(agents.input, agents.outputs).ok());
    WorkflowStepAccess {
        runtime_mode: mode.and_then(|mode| mode.as_str().map(str::to_owned)),
        worktree: step.worktree.clone().or_else(|| {
            let own = step.each.as_ref().filter(|each| each.own_worktrees);
            own.map(|_| step.id.clone())
        }),
        publishes: step.publishes,
    }
}

fn plan_question(ask: &Ask, agents: Agents<'_>) -> WorkflowPlanQuestion {
    let title = ask.title.resolve(agents.input, agents.outputs).ok();
    let choices = ask.choices.iter();
    WorkflowPlanQuestion {
        title: title.and_then(|title| title.as_str().map(str::to_owned)),
        choices: choices
            .map(|has| choice(has, |step| agents.model(step)))
            .collect(),
    }
}

fn path(when: Option<String>, target: &Target, plan: &Plan) -> WorkflowPath {
    WorkflowPath {
        when,
        steps: plan.leads(target),
        ends: match target {
            Target::End(end) => Some(status(end.ending.status())),
            Target::Step(_) | Target::Fork(_) => None,
        },
    }
}
