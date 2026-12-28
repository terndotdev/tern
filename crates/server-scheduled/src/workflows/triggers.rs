//! Schedules that start a workflow's runs by themselves, as the schedule triggers of upstream's
//! `workflows/WorkflowEngine.ts` (`fireSchedules`) do.
//!
//! - A [`Trigger`] is a template's version with the inputs its runs start with, and an interval
//!   or a time of day. A person saves it, and every save that changes something gives it its next
//!   version. An edit names the version it was made from, so one made from an older version is
//!   refused instead of undoing what was saved since.
//! - Times are in the server's own time zone, as a scheduled task's ([`crate::schedule`]), and the
//!   zone is recorded with the next occurrence. When the server moves to another zone, a time of
//!   day is worked out again there; an interval counts elapsed time wherever the server is.
//! - An occurrence is named by its trigger and the time it was due, which is its run's idempotency
//!   key. The run starts in the transaction that saves the next occurrence, so neither a restart
//!   nor two sweeps at once start one twice or lose it.
//! - What fell due while no server carried workflows out is not caught up. An interval starts one
//!   run and counts on from it. A time of day missed by more than ten minutes is skipped.
//! - Runs of one trigger never overlap: an occurrence due while the run before it has not ended,
//!   such as one that waits for a person, is skipped.
//! - A skipped occurrence is recorded with why ([`Skipped`]).
//! - A definition says whether a schedule may start it at all ([`Start::Schedule`]).
//! - [`github`] has the triggers that look for issues and pull requests on GitHub instead.
//! - A plan that publishes something ([`super::plan::Plan::publishes`]) is not scheduled, since a
//!   person confirms each start of one, unless the user lets triggers start those too
//!   ([`super::autonomy`]). When they no longer do, its occurrences are skipped.
//!
//! The record is a row of upstream's `workflow_triggers` with a column of tern's own beside the
//! next occurrence. A row without that column is one of T3 Code's and is left alone.

mod github;

use std::fmt;
use std::sync::Arc;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rusqlite::{OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_protocol::workflow::MAX_WORKFLOW_INTERVAL_MS;
use tern_server_workflow_model::github::{Filter, Watch};

use super::engine::{Engine, EngineError, Start, Template};
use super::store::{self, Json, StoreError, TITLE_KEPT, WorkflowStore, cut};
use super::{NewRun, RunStatus, RunSummary, Subject};
use crate::schedule::{
    decode_upsert, is_missed_fixed_time_run, is_same_schedule, iso, next_scheduled_run_at,
};
use crate::zone_name;

/// The record format of a schedule.
const TRIGGER_FORMAT: u64 = 1;
/// The format of a trigger that looks at GitHub, which a tern that knows nothing of its filter
/// would start on every interval.
const GITHUB_FORMAT: u64 = 2;

/// How many skipped occurrences a trigger keeps, the latest ones.
const SKIPS_KEPT: usize = 20;

const MISSED: &str = "tern was not running workflows at this time, and once it was, the run would \
     have been more than ten minutes late.";

/// What a person saves: what a run starts with, and when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Configuration {
    /// The template's name.
    pub workflow: String,
    /// The template's version, which its runs keep starting with until a person picks another.
    pub template_version: u32,
    /// What its runs are called; empty for the template's name. A save cuts it as a run's is.
    pub title: String,
    /// The template's parameters.
    pub input: Value,
    pub subject: Option<Subject>,
    /// An `interval` or a `fixed_time`, as a scheduled task's schedule is written.
    pub schedule: Value,
    /// What on GitHub starts its runs, which it then looks for on its schedule.
    pub github: Option<Filter>,
    pub enabled: bool,
}

impl Configuration {
    /// Whether it runs at a time of day, rather than every so often.
    fn at_time_of_day(&self) -> bool {
        self.schedule["type"] == "fixed_time"
    }

    /// The first occurrence after `after` on the wall clock of `zone`; `None` while it is off.
    fn next_after(&self, after: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        if !self.enabled {
            return None;
        }
        next_scheduled_run_at(&self.schedule, &after.to_zoned_datetime(zone.clone()))
    }
}

/// A saved configuration of a template, and where its schedule is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Trigger {
    #[serde(skip)]
    pub id: String,
    /// Goes up each time a person changes the configuration.
    pub version: u32,
    pub configuration: Configuration,
    /// The server's zone when the next occurrence was worked out.
    pub time_zone: String,
    /// `None` while it is off.
    #[serde(skip)]
    pub next_at: Option<Timestamp>,
    /// The run it started last.
    pub last_run: Option<LastRun>,
    /// How far it has read GitHub, when it looks there.
    pub watch: Option<Watch>,
    /// The latest occurrences that started no run, oldest first.
    pub skipped: Vec<Skipped>,
    pub created_at: String,
    /// When a person last changed the configuration.
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRun {
    pub run_id: String,
    /// The occurrence it was started for.
    pub due_at: String,
}

/// An occurrence that started no run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Skipped {
    pub due_at: String,
    pub reason: SkipReason,
    /// Why, for a person to read, with what to do about it.
    pub detail: String,
    /// The run it would have overlapped.
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SkipReason {
    /// Workflows were not carried out at that time, and it was too late once they were.
    Missed,
    /// The run before it had not ended.
    Overlap,
    /// What it starts cannot start, such as a template this tern lacks or a deleted project.
    Refused,
    /// Nobody who is trusted stands behind what it found on GitHub.
    Untrusted,
    /// GitHub could not be read.
    Unread,
}

impl Trigger {
    /// The occurrence that is due by `now`.
    fn due(&self, now: Timestamp) -> Option<Timestamp> {
        self.next_at.filter(|at| *at <= now)
    }

    /// Whether a sweep has something to do for it: an occurrence is due, or the server moved to
    /// another zone. One that looks at GitHub has a loop of its own.
    fn waits_for_sweep(&self, now: Timestamp, zone: &str) -> bool {
        self.configuration.enabled
            && self.configuration.github.is_none()
            && (self.due(now).is_some() || self.time_zone != zone)
    }

    /// Takes what a person changed. The next occurrence stays unless the schedule or the switch
    /// changed, so a new title neither postpones a run nor brings one back. `false` when nothing
    /// changed.
    fn reconfigure(
        &mut self,
        configuration: Configuration,
        now: Timestamp,
        zone: &TimeZone,
    ) -> bool {
        if self.configuration == configuration {
            return false;
        }
        let watched = self.configuration.enabled == configuration.enabled
            && self.configuration.github == configuration.github;
        let kept =
            watched && is_same_schedule(&self.configuration.schedule, &configuration.schedule);
        let before = std::mem::replace(&mut self.configuration, configuration);
        if !watched {
            self.watch_from(now, before.github.as_ref());
        }
        self.version += 1;
        self.updated_at = iso(now);
        if !kept {
            self.count_from(now, zone);
        }
        true
    }

    /// Works out the next occurrence after `now`, on the wall clock of `zone`.
    fn count_from(&mut self, now: Timestamp, zone: &TimeZone) {
        self.time_zone = zone_name(zone);
        self.next_at = self.configuration.next_after(now, zone);
    }

    fn skip(&mut self, due: Timestamp, why: Skip) {
        let over = (self.skipped.len() + 1).saturating_sub(SKIPS_KEPT);
        self.skipped.drain(..over);
        self.skipped.push(Skipped {
            due_at: iso(due),
            reason: why.reason,
            detail: why.detail,
            run_id: why.run_id,
        });
    }
}

/// The schedule as it is kept, when a workflow can run on it.
pub(super) fn schedule_of(value: &Value) -> Option<Value> {
    decode_upsert(value).filter(|schedule| match schedule["type"].as_str() {
        Some("interval") => schedule["everyMs"].as_u64() <= Some(MAX_WORKFLOW_INTERVAL_MS),
        Some("fixed_time") => true,
        _ => false,
    })
}

/// Why an occurrence starts no run.
struct Skip {
    reason: SkipReason,
    detail: String,
    run_id: Option<String>,
}

impl Skip {
    fn new(reason: SkipReason, detail: String) -> Self {
        Self {
            reason,
            detail,
            run_id: None,
        }
    }

    /// `run`, which the trigger started before, has not ended.
    fn overlap(run: RunSummary) -> Self {
        let asks = run
            .detail
            .as_deref()
            .is_some_and(|detail| detail.starts_with("question "));
        let detail = match run.status {
            RunStatus::Paused => {
                "The run before it is paused. Resume or cancel that run, so the next one can start."
            }
            RunStatus::Waiting if asks => {
                "The run before it still waits for a decision. Decide it or cancel that run, so \
                 the next one can start."
            }
            _ => "The run before it had not ended yet.",
        };
        Self {
            run_id: Some(run.id),
            ..Self::new(SkipReason::Overlap, detail.to_owned())
        }
    }
}

/// Why a schedule was not saved or changed.
#[derive(Debug)]
pub enum TriggerError {
    /// The template does not take it, or the records could not be read or saved.
    Engine(EngineError),
    /// A person confirms each start of a workflow that publishes something, as the user has it.
    Publishes {
        workflow: String,
    },
    /// The schedule is neither an interval in range nor a time of day.
    Schedule,
    /// What is wrong with what it looks for on GitHub, for whoever saved it.
    Github(String),
    /// An edit made a schedule of one that looks at GitHub, or the other way around.
    OtherKind,
    NoTrigger(String),
    /// It was changed since the version the edit was made from.
    Changed(String),
}

impl fmt::Display for TriggerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Engine(error) => error.fmt(f),
            Self::Publishes { workflow } => write!(
                f,
                "The {workflow} workflow publishes something, so a person has to start each of its \
                 runs. Start it yourself, or let schedules and GitHub start such workflows in \
                 tern's settings."
            ),
            Self::Schedule => f.write_str(
                "A workflow runs at an interval of a minute to a year, or at a time of day. Pick \
                 one of the two.",
            ),
            Self::Github(why) => f.write_str(why),
            Self::OtherKind => f.write_str(
                "An edit cannot turn a schedule into a trigger that looks at GitHub, or back, so \
                 nothing was saved. Update tern where you made the edit, or make a new one.",
            ),
            Self::NoTrigger(id) => {
                write!(
                    f,
                    "There is no workflow schedule {id}. It may have been deleted."
                )
            }
            Self::Changed(id) => write!(
                f,
                "The workflow schedule {id} was changed since it was read, so nothing was saved. \
                 Reload it and make the change again."
            ),
        }
    }
}

impl std::error::Error for TriggerError {}

impl From<EngineError> for TriggerError {
    fn from(error: EngineError) -> Self {
        Self::Engine(error)
    }
}

impl From<StoreError> for TriggerError {
    fn from(error: StoreError) -> Self {
        Self::Engine(error.into())
    }
}

impl From<rusqlite::Error> for TriggerError {
    fn from(error: rusqlite::Error) -> Self {
        StoreError::from(error).into()
    }
}

const COLUMNS: &str = "trigger_id, next_at, tern_trigger_json";

fn read_row(row: &Row<'_>) -> rusqlite::Result<Trigger> {
    let id: String = row.get(0)?;
    let unreadable = |column, what: String| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            format!("workflow schedule {id} {what}").into(),
        )
    };
    let next_at: String = row.get(1)?;
    let next_at = match next_at.as_str() {
        "" => None,
        at => Some(
            at.parse()
                .map_err(|_| unreadable(1, format!("is due at {at:?}, which is no time")))?,
        ),
    };
    let Json(mut kept) = row.get(2)?;
    if !matches!(
        kept["format"].as_u64(),
        Some(TRIGGER_FORMAT | GITHUB_FORMAT)
    ) {
        return Err(unreadable(2, format!("is in format {}", kept["format"])));
    }
    let trigger: Trigger = serde_json::from_value(kept["trigger"].take())
        .map_err(|error| unreadable(2, format!("does not parse: {error}")))?;
    Ok(Trigger {
        id,
        next_at,
        ..trigger
    })
}

fn read(transaction: &Transaction<'_>, id: &str) -> Result<Option<Trigger>, StoreError> {
    Ok(transaction
        .prepare_cached(&format!(
            "SELECT {COLUMNS} FROM workflow_triggers \
             WHERE trigger_id = ?1 AND tern_trigger_json IS NOT NULL"
        ))?
        .query_row([id], read_row)
        .optional()?)
}

/// Every trigger by its id in the order they were made, or why it cannot be read.
type Listed = Vec<(String, rusqlite::Result<Trigger>)>;

fn list(transaction: &Transaction<'_>) -> Result<Listed, StoreError> {
    Ok(transaction
        .prepare_cached(&format!(
            "SELECT {COLUMNS} FROM workflow_triggers \
             WHERE tern_trigger_json IS NOT NULL ORDER BY rowid"
        ))?
        .query_map([], |row| Ok((row.get(0)?, read_row(row))))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Every trigger in the order they were made; see [`WorkflowStore::triggers`].
pub(super) fn all(transaction: &Transaction<'_>) -> Result<Vec<Trigger>, StoreError> {
    let triggers = list(transaction)?.into_iter().map(|(_, trigger)| trigger);
    Ok(triggers.collect::<rusqlite::Result<_>>()?)
}

fn save(transaction: &Transaction<'_>, trigger: &Trigger) -> Result<(), StoreError> {
    let format = match trigger.configuration.github {
        Some(_) => GITHUB_FORMAT,
        None => TRIGGER_FORMAT,
    };
    let kept = json!({ "format": format, "trigger": trigger });
    transaction
        .prepare_cached(
            "INSERT INTO workflow_triggers (trigger_id, next_at, tern_trigger_json) \
             VALUES (?1, ?2, ?3) ON CONFLICT (trigger_id) DO UPDATE \
             SET next_at = excluded.next_at, tern_trigger_json = excluded.tern_trigger_json",
        )?
        .execute(params![
            trigger.id,
            // The column takes no null: upstream has no trigger without a next time.
            trigger.next_at.map(iso).unwrap_or_default(),
            kept.to_string()
        ])?;
    Ok(())
}

/// What keeps the occurrence from starting: `refused` by the template, a project this server no
/// longer has, or the run before it.
fn blocked(
    transaction: &Transaction<'_>,
    trigger: &Trigger,
    refused: Option<&str>,
) -> Result<Option<Skip>, StoreError> {
    if let Some(refused) = refused {
        let detail = format!("{refused} Edit the schedule, or turn it off.");
        return Ok(Some(Skip::new(SkipReason::Refused, detail)));
    }
    if let Some(subject) = &trigger.configuration.subject
        && subject.kind == "project"
    {
        let exists: bool = transaction
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM projection_projects \
                 WHERE project_id = ?1 AND deleted_at IS NULL)",
            )?
            .query_row([&subject.key], |row| row.get(0))?;
        if !exists {
            let detail = format!(
                "The project {} was deleted. Pick another project for the schedule, or turn it \
                 off.",
                subject.title
            );
            return Ok(Some(Skip::new(SkipReason::Refused, detail)));
        }
    }
    let Some(last) = &trigger.last_run else {
        return Ok(None);
    };
    // A run that was deleted has ended.
    Ok(store::run(transaction, &last.run_id)?
        .map(|run| run.summary)
        .filter(|run| !run.status.has_ended())
        .map(Skip::overlap))
}

/// Starts the run of the occurrence, or records why it is skipped. Returns the run it started.
fn start_due(
    transaction: &Transaction<'_>,
    trigger: &mut Trigger,
    due: Timestamp,
    refused: Option<&str>,
    at: &str,
) -> Result<Option<String>, StoreError> {
    let configuration = &trigger.configuration;
    let key = format!("trigger:{}:{}", trigger.id, iso(due));
    // An occurrence comes up again only when the server's clock was set back past it.
    let workflow = &configuration.workflow;
    if store::run_by_key(transaction, workflow, &key)?.is_some()
        || store::was_deleted(transaction, workflow, &key)?
    {
        return Ok(None);
    }
    if let Some(why) = blocked(transaction, trigger, refused)? {
        trigger.skip(due, why);
        return Ok(None);
    }
    let run = NewRun {
        workflow: configuration.workflow.clone(),
        version: configuration.template_version,
        idempotency_key: key,
        title: configuration.title.clone(),
        input: configuration.input.clone(),
        subject: configuration.subject.clone(),
    };
    let (run, _) = store::start_run(transaction, &run, at)?;
    trigger.last_run = Some(LastRun {
        run_id: run.summary.id.clone(),
        due_at: iso(due),
    });
    Ok(Some(run.summary.id))
}

impl WorkflowStore {
    /// The trigger, if there is one with that id.
    pub fn trigger(&self, id: &str) -> Result<Option<Trigger>, StoreError> {
        self.snapshot(|transaction| read(transaction, id))
    }

    /// Every trigger, in the order they were made.
    pub fn triggers(&self) -> Result<Vec<Trigger>, StoreError> {
        self.snapshot(all)
    }

    /// The triggers a sweep has something to do for. One that cannot be read keeps none of the
    /// others back.
    pub(super) fn waiting_triggers(&self) -> Result<Listed, StoreError> {
        let (now, zone) = (self.now(), zone_name(&self.time_zone()));
        let mut triggers = self.snapshot(list)?;
        triggers.retain(|(_, trigger)| {
            trigger
                .as_ref()
                .map_or(true, |trigger| trigger.waits_for_sweep(now, &zone))
        });
        Ok(triggers)
    }

    /// Saves a new trigger under `id`, or with the `version` it was made from, an edit of one. A
    /// new one saved again returns what the first save made, whatever became of it since.
    fn trigger_saved(
        &self,
        id: &str,
        version: Option<u32>,
        configuration: Configuration,
    ) -> Result<Trigger, TriggerError> {
        let (now, zone) = (self.now(), self.time_zone());
        self.write(|transaction| {
            let trigger = match (read(transaction, id)?, version) {
                (Some(trigger), None) => return Ok(trigger),
                (None, Some(_)) => return Err(TriggerError::NoTrigger(id.to_owned())),
                (Some(mut trigger), Some(version)) => {
                    if trigger.version != version {
                        return Err(TriggerError::Changed(id.to_owned()));
                    }
                    if !trigger.reconfigure(configuration, now, &zone) {
                        return Ok(trigger);
                    }
                    trigger
                }
                (None, None) => {
                    let mut trigger = Trigger {
                        id: id.to_owned(),
                        version: 1,
                        configuration,
                        time_zone: String::new(),
                        next_at: None,
                        last_run: None,
                        watch: None,
                        skipped: Vec::new(),
                        created_at: iso(now),
                        updated_at: iso(now),
                    };
                    trigger.count_from(now, &zone);
                    trigger.watch_from(now, None);
                    trigger
                }
            };
            save(transaction, &trigger)?;
            Ok(trigger)
        })
    }

    /// Turns the trigger on or off. Turned on, it counts from now.
    fn trigger_switched(&self, id: &str, enabled: bool) -> Result<Trigger, TriggerError> {
        let (now, zone) = (self.now(), self.time_zone());
        self.write(|transaction| {
            let mut trigger =
                read(transaction, id)?.ok_or_else(|| TriggerError::NoTrigger(id.to_owned()))?;
            let configuration = Configuration {
                enabled,
                ..trigger.configuration.clone()
            };
            if trigger.reconfigure(configuration, now, &zone) {
                save(transaction, &trigger)?;
            }
            Ok(trigger)
        })
    }

    /// Deletes the trigger. The runs it started stay as they are.
    fn trigger_deleted(&self, id: &str) -> Result<(), StoreError> {
        self.write(|transaction| {
            transaction.execute(
                "DELETE FROM workflow_triggers \
                 WHERE trigger_id = ?1 AND tern_trigger_json IS NOT NULL",
                [id],
            )?;
            Ok(())
        })
    }

    /// Starts the run the trigger `seen` is due for, or records why it is skipped, and saves the
    /// next occurrence with it. `refused` says why its template does not take it. Returns the run
    /// it started.
    pub(super) fn trigger_fired(
        &self,
        seen: &Trigger,
        refused: Option<&str>,
    ) -> Result<Option<String>, StoreError> {
        let (now, zone, at) = (self.now(), self.time_zone(), self.stamp());
        self.write(|transaction| {
            let Some(mut trigger) = read(transaction, &seen.id)? else {
                return Ok(None);
            };
            // Another sweep was first, or a person changed it, which the next sweep looks at.
            if (trigger.version, trigger.next_at) != (seen.version, seen.next_at) {
                return Ok(None);
            }
            let mut started = None;
            while let Some(due) = trigger.due(now) {
                if is_missed_fixed_time_run(&trigger.configuration.schedule, due, now) {
                    let why = Skip::new(SkipReason::Missed, MISSED.to_owned());
                    trigger.skip(due, why);
                } else if let Some(run) = start_due(transaction, &mut trigger, due, refused, &at)? {
                    started = Some(run);
                }
                // A time of day goes on from the occurrence, so one that is not ten minutes late
                // yet still runs after a long downtime, and an hour the clock repeats runs once.
                let from = if trigger.configuration.at_time_of_day() {
                    due
                } else {
                    now
                };
                trigger.next_at = trigger.configuration.next_after(from, &zone);
            }
            let moved = trigger.time_zone != zone_name(&zone);
            if moved && trigger.configuration.at_time_of_day() {
                trigger.count_from(now, &zone);
            }
            trigger.time_zone = zone_name(&zone);
            save(transaction, &trigger)?;
            Ok(started)
        })
    }
}

impl Engine {
    /// Every schedule, in the order they were made.
    pub async fn triggers(&self) -> Result<Vec<Trigger>, StoreError> {
        self.store().blocking(|store| store.triggers()).await
    }

    /// Saves a new schedule under `id`, which whoever makes it picks so that saving it again does
    /// not make a second one. With the `version` an edit was made from, changes the one there is.
    /// It can be saved while workflows are off, and starts nothing until they are on.
    pub async fn save_trigger(
        &self,
        id: &str,
        version: Option<u32>,
        mut configuration: Configuration,
    ) -> Result<Trigger, TriggerError> {
        configuration.schedule =
            schedule_of(&configuration.schedule).ok_or(TriggerError::Schedule)?;
        if configuration.title.trim().is_empty() {
            configuration.title.clone_from(&configuration.workflow);
        }
        configuration.title = cut(&configuration.title, TITLE_KEPT).to_owned();
        self.schedulable(&configuration).await?;
        if let Some(filter) = configuration.github.take() {
            configuration.github = Some(self.github_filter(&configuration, filter).await?);
        }
        let id = id.to_owned();
        self.store()
            .blocking_with(move |store| store.trigger_saved(&id, version, configuration))
            .await
    }

    /// Turns a schedule on, which then counts from now, or off.
    pub async fn switch_trigger(&self, id: &str, enabled: bool) -> Result<Trigger, TriggerError> {
        if enabled {
            let named = id.to_owned();
            let trigger = self
                .store()
                .blocking(move |store| store.trigger(&named))
                .await?
                .ok_or_else(|| TriggerError::NoTrigger(id.to_owned()))?;
            let configuration = trigger.configuration;
            self.schedulable(&configuration).await?;
            if let Some(filter) = configuration.github.clone() {
                self.github_filter(&configuration, filter).await?;
            }
        }
        let id = id.to_owned();
        self.store()
            .blocking_with(move |store| store.trigger_switched(&id, enabled))
            .await
    }

    /// Deletes a schedule, if there is one with that id. The runs it started go on.
    pub async fn delete_trigger(&self, id: &str) -> Result<(), StoreError> {
        let id = id.to_owned();
        self.store()
            .blocking(move |store| store.trigger_deleted(&id))
            .await
    }

    /// The template of what the trigger starts. `Err` unless this tern has it, and it may start so,
    /// takes the inputs and publishes nothing that the user does not let triggers start.
    async fn schedulable(&self, configuration: &Configuration) -> Result<Template, TriggerError> {
        let template = self
            .template(&configuration.workflow, configuration.template_version)
            .await?;
        let plan = match configuration.github {
            None => {
                template.startable(Start::Schedule)?;
                template.plan(&configuration.input)?
            }
            Some(_) => {
                template.startable(Start::Github)?;
                template.plan(&template.about(configuration.input.clone(), "Issue"))?
            }
        };
        if plan.publishes() && !self.autonomy().triggers_start {
            return Err(TriggerError::Publishes {
                workflow: configuration.workflow.clone(),
            });
        }
        Ok(template)
    }

    /// Starts what the schedules are due for. One that fails keeps none of the others back.
    pub(super) async fn fire_triggers(self: &Arc<Self>) -> Result<(), StoreError> {
        for (id, trigger) in self
            .store()
            .blocking(|store| store.waiting_triggers())
            .await?
        {
            // Turned off meanwhile, a run would only pause.
            if !self.enabled() {
                break;
            }
            let fired = match trigger {
                Ok(trigger) => self.fire(trigger).await,
                Err(error) => Err(error.into()),
            };
            match fired {
                Ok(Some(run_id)) => self.drive(run_id),
                Ok(None) => {}
                Err(error) => tracing::warn!(
                    trigger = id,
                    %error,
                    "a workflow's schedule could not be looked at; the next sweep tries again"
                ),
            }
        }
        Ok(())
    }

    async fn fire(&self, trigger: Trigger) -> Result<Option<String>, StoreError> {
        let refused = self
            .schedulable(&trigger.configuration)
            .await
            .err()
            .map(|error| error.to_string());
        self.store()
            .blocking(move |store| store.trigger_fired(&trigger, refused.as_deref()))
            .await
    }
}
