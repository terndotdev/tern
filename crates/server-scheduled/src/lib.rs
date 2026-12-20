//! Scheduled tasks in own mode, ported from `scheduledTasks/ScheduledTaskService.ts` without its
//! webhooks: `scheduledTasks.subscribe`, `upsert`, `setEnabled`, `delete` and `runNow`, and the
//! runner that starts due tasks every five seconds.
//!
//! A run launches a thread with the task's prompt as its first message (`titleRenamed`, so the
//! task's title stays), or sends the prompt to the thread the task is bound to, queued behind
//! whatever runs there. A run is recorded once its message is accepted, and then followed for a
//! day: a run that fails later records its failure, and a one-time task whose run completed is
//! removed (`recordRunOutcome`).
//!
//! What it leaves out: webhook tasks, which are listed (rows from T3 Code) but refused on save and
//! never run, since their route, relay and deliveries are not ported; and managed policies, which
//! own mode has none of.
//!
//! Workflows, runs of several steps built from tern's templates, are in [`workflows`].

pub mod agent;
pub mod schedule;
pub mod workflows;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::{Timestamp, ZonedDateTime as Zoned};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};

use agent::{Access, SaveGuard};
use schedule::{iso, next_run_after_run, next_run_at};
use tern_server_store::db::Database;
use tern_server_threads::threads::{Answer, Threads};
use tern_server_wire::schema::js_trim;

/// How often the runner looks for due tasks (`Scheduler`'s tick).
const TICK: Duration = Duration::from_secs(5);

/// `RUN_OUTCOME_WAIT_MS`: how long a run's outcome is followed.
const RUN_OUTCOME_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

const HELD_OCCURRENCE_ERROR: &str = "A previous occurrence is held in the thread queue. Resume or remove it to run this task again.";
pub const MISSED_RUN_ERROR: &str =
    "Missed a scheduled run because the server was not running at that time.";
pub const INTERRUPTED_ERROR: &str = "Run was interrupted by a server restart.";
pub const WEBHOOK_REFUSAL: &str =
    "tern-server does not save webhook tasks: their route, relay and deliveries are not ported.";

const ACTORS: &[&str] = &["user", "agent", "system"];
const SOURCES: &[&str] = &["web", "mobile", "mcp", "provider", "server"];
const RUNTIME_MODES: &[&str] = &[
    "approval-required",
    "auto-accept-edits",
    "auto",
    "full-access",
];
const INTERACTION_MODES: &[&str] = &["default", "plan"];
const THREAD_MODES: &[&str] = &["new_thread", "continue", "fresh_session"];
const RUN_STATUSES: &[&str] = &["never", "running", "succeeded", "failed"];

/// `ScheduledTaskError`.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskError {
    pub message: String,
    pub task_id: Option<String>,
}

impl TaskError {
    fn new(message: impl Into<String>, task_id: Option<&str>) -> Self {
        Self {
            message: message.into(),
            task_id: task_id.map(str::to_owned),
        }
    }

    pub fn to_json(&self) -> Value {
        let mut error = Map::new();
        error.insert("_tag".into(), json!("ScheduledTaskError"));
        error.insert("message".into(), json!(self.message));
        if let Some(id) = &self.task_id {
            error.insert("taskId".into(), json!(id));
        }
        Value::Object(error)
    }
}

/// A database failure, as the operation upstream names it.
fn store(message: &'static str, task_id: Option<&str>) -> impl Fn(rusqlite::Error) -> TaskError {
    let task_id = task_id.map(str::to_owned);
    move |error| {
        tracing::warn!(%error, "{message}");
        TaskError::new(message, task_id.as_deref())
    }
}

/// A stored task (`ScheduledTask`).
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub enabled: bool,
    pub schedule: Value,
    pub project_id: String,
    pub thread_id: Option<String>,
    pub thread_mode: String,
    pub workspace_strategy: Value,
    pub model_selection: Value,
    pub runtime_mode: String,
    pub interaction_mode: String,
    pub created_by: String,
    pub creation_source: String,
    pub created_at: String,
    pub updated_at: String,
    pub next_run_at: Option<String>,
    pub last_run_at: Option<String>,
    pub last_run_status: String,
    pub last_run_error: Option<String>,
    pub run_count: i64,
    /// A webhook task's endpoint: its path, and whether it checks a signature.
    pub webhook: Option<(String, bool)>,
}

impl Task {
    fn schedule_type(&self) -> &str {
        self.schedule["type"].as_str().unwrap_or_default()
    }

    /// As the wire carries it.
    pub fn encode(&self) -> Value {
        let mut task = Map::new();
        task.insert("id".into(), json!(self.id));
        task.insert("title".into(), json!(self.title));
        task.insert("prompt".into(), json!(self.prompt));
        task.insert("enabled".into(), json!(self.enabled));
        task.insert("schedule".into(), self.schedule.clone());
        task.insert("projectId".into(), json!(self.project_id));
        task.insert("threadId".into(), json!(self.thread_id));
        task.insert("threadMode".into(), json!(self.thread_mode));
        task.insert("workspaceStrategy".into(), self.workspace_strategy.clone());
        task.insert("modelSelection".into(), self.model_selection.clone());
        task.insert("runtimeMode".into(), json!(self.runtime_mode));
        task.insert("interactionMode".into(), json!(self.interaction_mode));
        task.insert("createdBy".into(), json!(self.created_by));
        task.insert("creationSource".into(), json!(self.creation_source));
        task.insert("createdAt".into(), json!(self.created_at));
        task.insert("updatedAt".into(), json!(self.updated_at));
        task.insert("nextRunAt".into(), json!(self.next_run_at));
        task.insert("lastRunAt".into(), json!(self.last_run_at));
        task.insert("lastRunStatus".into(), json!(self.last_run_status));
        task.insert("lastRunError".into(), json!(self.last_run_error));
        task.insert("runCount".into(), json!(self.run_count));
        if let Some((path, has_secret)) = &self.webhook {
            task.insert(
                "webhook".into(),
                json!({ "path": path, "url": null, "hasSecret": has_secret }),
            );
        }
        Value::Object(task)
    }
}

const COLUMNS: &str = "task_id, title, prompt, enabled, schedule_json, project_id, thread_id, \
     thread_mode, workspace_strategy_json, model_selection_json, runtime_mode, interaction_mode, \
     created_by, creation_source, created_at, updated_at, next_run_at, last_run_at, \
     last_run_status, last_run_error, run_count, webhook_token, webhook_secret";

/// A row as stored, before it is decoded.
struct Row {
    task_id: String,
    title: String,
    prompt: String,
    enabled: i64,
    schedule_json: String,
    project_id: String,
    thread_id: Option<String>,
    thread_mode: String,
    workspace_strategy_json: String,
    model_selection_json: String,
    runtime_mode: String,
    interaction_mode: String,
    created_by: String,
    creation_source: String,
    created_at: String,
    updated_at: String,
    next_run_at: Option<String>,
    last_run_at: Option<String>,
    last_run_status: String,
    last_run_error: Option<String>,
    run_count: i64,
    webhook_token: Option<String>,
    webhook_secret: Option<String>,
}

impl Row {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            task_id: row.get(0)?,
            title: row.get(1)?,
            prompt: row.get(2)?,
            enabled: row.get(3)?,
            schedule_json: row.get(4)?,
            project_id: row.get(5)?,
            thread_id: row.get(6)?,
            thread_mode: row.get(7)?,
            workspace_strategy_json: row.get(8)?,
            model_selection_json: row.get(9)?,
            runtime_mode: row.get(10)?,
            interaction_mode: row.get(11)?,
            created_by: row.get(12)?,
            creation_source: row.get(13)?,
            created_at: row.get(14)?,
            updated_at: row.get(15)?,
            next_run_at: row.get(16)?,
            last_run_at: row.get(17)?,
            last_run_status: row.get(18)?,
            last_run_error: row.get(19)?,
            run_count: row.get(20)?,
            webhook_token: row.get(21)?,
            webhook_secret: row.get(22)?,
        })
    }

    /// `decodeRow`.
    fn decode(self) -> Result<Task, TaskError> {
        let undecodable = || {
            let id = js_trim(&self.task_id);
            TaskError::new(
                "Could not decode schedule task row.",
                (!id.is_empty()).then_some(id),
            )
        };
        let schedule = serde_json::from_str::<Value>(&self.schedule_json)
            .ok()
            .filter(stored_schedule)
            .ok_or_else(undecodable)?;
        let workspace_strategy = serde_json::from_str::<Value>(&self.workspace_strategy_json)
            .ok()
            .filter(|strategy| {
                matches!(
                    strategy["type"].as_str(),
                    Some("root" | "existing_worktree" | "worktree")
                )
            })
            .ok_or_else(undecodable)?;
        let model_selection = serde_json::from_str::<Value>(&self.model_selection_json)
            .ok()
            .and_then(|selection| decode_model_selection(&selection))
            .ok_or_else(undecodable)?;
        let text = |value: &str| {
            let trimmed = js_trim(value);
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        let literal = |value: &str, allowed: &[&str]| allowed.contains(&value);
        if !(literal(&self.thread_mode, THREAD_MODES)
            && literal(&self.runtime_mode, RUNTIME_MODES)
            && literal(&self.interaction_mode, INTERACTION_MODES)
            && literal(&self.created_by, ACTORS)
            && literal(&self.creation_source, SOURCES)
            && literal(&self.last_run_status, RUN_STATUSES)
            && self.run_count >= 0)
        {
            return Err(undecodable());
        }
        let webhook = match (&self.webhook_token, schedule["type"].as_str()) {
            (Some(token), Some("webhook")) => Some((
                format!(
                    "/api/hooks/{}/{token}",
                    tern_server_projects::encode_uri_component(&self.task_id)
                ),
                self.webhook_secret.is_some(),
            )),
            _ => None,
        };
        Ok(Task {
            id: text(&self.task_id).ok_or_else(undecodable)?,
            title: text(&self.title).ok_or_else(undecodable)?,
            prompt: text(&self.prompt).ok_or_else(undecodable)?,
            enabled: self.enabled == 1,
            schedule,
            project_id: text(&self.project_id).ok_or_else(undecodable)?,
            thread_id: match &self.thread_id {
                None => None,
                Some(id) => Some(text(id).ok_or_else(undecodable)?),
            },
            thread_mode: self.thread_mode,
            workspace_strategy,
            model_selection,
            runtime_mode: self.runtime_mode,
            interaction_mode: self.interaction_mode,
            created_by: self.created_by,
            creation_source: self.creation_source,
            created_at: self.created_at,
            updated_at: self.updated_at,
            next_run_at: self.next_run_at,
            last_run_at: self.last_run_at,
            last_run_status: self.last_run_status,
            last_run_error: self.last_run_error,
            run_count: self.run_count,
            webhook,
        })
    }
}

/// `ScheduledTaskSchedule` as stored: legacy intervals under a minute included.
fn stored_schedule(schedule: &Value) -> bool {
    match schedule["type"].as_str() {
        Some("interval") => schedule["everyMs"].as_i64().is_some_and(|every| every > 0),
        Some("fixed_time") => schedule["timeOfDay"]
            .as_str()
            .and_then(schedule::parse_time_of_day)
            .is_some(),
        Some("once") => schedule["runAt"]
            .as_str()
            .and_then(schedule::parse_iso_with_offset)
            .is_some(),
        Some("webhook") => schedule.get("signature").is_some(),
        _ => false,
    }
}

/// `ModelSelection`: an instance (or the older `provider`), a model, and options when set.
fn decode_model_selection(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let instance = object
        .get("instanceId")
        .or_else(|| {
            object
                .get("provider")
                .filter(|provider| provider.is_string())
        })?
        .as_str()
        .map(js_trim)
        .filter(|instance| !instance.is_empty())?;
    let model = object
        .get("model")?
        .as_str()
        .map(js_trim)
        .filter(|model| !model.is_empty())?;
    let mut selection = Map::new();
    selection.insert("instanceId".into(), json!(instance));
    selection.insert("model".into(), json!(model));
    match object.get("options") {
        None | Some(Value::Null) => {}
        Some(options @ (Value::Array(_) | Value::Object(_))) => {
            selection.insert("options".into(), options.clone());
        }
        Some(_) => return None,
    }
    Some(Value::Object(selection))
}

/// `OrchestrationV2ThreadLaunchWorkspaceStrategy`, as the schema writes it.
fn decode_workspace_strategy(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let ref_name = |key: &str| -> Result<Option<String>, ()> {
        match object.get(key) {
            None => Ok(None),
            Some(Value::String(text)) => {
                let trimmed = text.trim_matches(|c: char| c.is_ascii_whitespace());
                if trimmed.is_empty() {
                    Err(())
                } else {
                    Ok(Some(trimmed.to_owned()))
                }
            }
            Some(_) => Err(()),
        }
    };
    let mut out = Map::new();
    let kind = object.get("type")?.as_str()?;
    out.insert("type".into(), json!(kind));
    match kind {
        "root" => {}
        "existing_worktree" => {
            let path = js_trim(object.get("worktreePath")?.as_str()?);
            if path.is_empty() {
                return None;
            }
            out.insert("worktreePath".into(), json!(path));
        }
        "worktree" => {
            out.insert("baseRef".into(), json!(ref_name("baseRef").ok()??));
        }
        _ => return None,
    }
    if let Some(branch) = ref_name("branch").ok()? {
        out.insert("branch".into(), json!(branch));
    }
    if kind == "worktree" {
        match object.get("startFromOrigin") {
            None => {}
            Some(Value::Bool(start)) => {
                out.insert("startFromOrigin".into(), json!(start));
            }
            Some(_) => return None,
        }
        if let Some(repositories) = object.get("repositories") {
            let folders = repositories.as_array()?;
            let mut kept = Vec::with_capacity(folders.len());
            for folder in folders {
                let path = js_trim(folder.get("path")?.as_str()?);
                if path.is_empty() {
                    return None;
                }
                kept.push(json!({ "path": path }));
            }
            out.insert("repositories".into(), json!(kept));
        }
    }
    Some(Value::Object(out))
}

/// `ScheduledTaskUpsertInput`, decoded.
#[derive(Debug, Clone)]
struct Upsert {
    id: Option<String>,
    require_existing: bool,
    command_id: Option<String>,
    title: String,
    prompt: String,
    enabled: bool,
    schedule: Value,
    project_id: String,
    thread_id: Option<String>,
    unbind_thread: bool,
    thread_mode: Option<String>,
    workspace_strategy: Value,
    model_selection: Value,
    runtime_mode: String,
    interaction_mode: String,
    created_by: Option<String>,
    creation_source: Option<String>,
}

fn trimmed(object: &Map<String, Value>, key: &str) -> Option<String> {
    let text = js_trim(object.get(key)?.as_str()?);
    (!text.is_empty()).then(|| text.to_owned())
}

fn optional_trimmed(object: &Map<String, Value>, key: &str) -> Result<Option<String>, ()> {
    match object.get(key) {
        None => Ok(None),
        Some(_) => trimmed(object, key).map(Some).ok_or(()),
    }
}

fn optional_bool(object: &Map<String, Value>, key: &str) -> Result<Option<bool>, ()> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(()),
    }
}

fn literal(object: &Map<String, Value>, key: &str, allowed: &[&str]) -> Option<String> {
    object
        .get(key)?
        .as_str()
        .filter(|value| allowed.contains(value))
        .map(str::to_owned)
}

fn optional_literal(
    object: &Map<String, Value>,
    key: &str,
    allowed: &[&str],
) -> Result<Option<String>, ()> {
    match object.get(key) {
        None => Ok(None),
        Some(_) => literal(object, key, allowed).map(Some).ok_or(()),
    }
}

impl Upsert {
    fn decode(input: &Value) -> Option<Self> {
        let object = input.as_object()?;
        Some(Self {
            id: optional_trimmed(object, "id").ok()?,
            require_existing: optional_bool(object, "requireExisting")
                .ok()?
                .unwrap_or(false),
            command_id: optional_trimmed(object, "commandId").ok()?,
            title: trimmed(object, "title")?,
            prompt: trimmed(object, "prompt")?,
            enabled: object.get("enabled")?.as_bool()?,
            schedule: schedule::decode_upsert(object.get("schedule")?)?,
            project_id: trimmed(object, "projectId")?,
            thread_id: match object.get("threadId") {
                None | Some(Value::Null) => None,
                Some(_) => Some(trimmed(object, "threadId")?),
            },
            unbind_thread: optional_bool(object, "unbindThread").ok()?.unwrap_or(false),
            thread_mode: optional_literal(object, "threadMode", THREAD_MODES).ok()?,
            workspace_strategy: decode_workspace_strategy(object.get("workspaceStrategy")?)?,
            model_selection: decode_model_selection(object.get("modelSelection")?)?,
            runtime_mode: literal(object, "runtimeMode", RUNTIME_MODES)?,
            interaction_mode: literal(object, "interactionMode", INTERACTION_MODES)?,
            created_by: optional_literal(object, "createdBy", ACTORS).ok()?,
            creation_source: optional_literal(object, "creationSource", SOURCES).ok()?,
        })
    }
}

/// `resolveThreadMode`: clients that predate thread modes send none. An edit keeps the stored
/// mode; binding a thread to a new-thread task continues it.
fn resolve_thread_mode(input: &Upsert, existing: Option<&Task>) -> String {
    if let Some(mode) = &input.thread_mode {
        return mode.clone();
    }
    let stored = existing.map_or("new_thread", |task| task.thread_mode.as_str());
    if stored == "new_thread" && input.thread_id.is_some() {
        "continue".to_owned()
    } else {
        stored.to_owned()
    }
}

/// What started a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trigger {
    Scheduled,
    Manual,
}

impl Trigger {
    fn name(self) -> &'static str {
        match self {
            Self::Scheduled => "scheduled",
            Self::Manual => "manual",
        }
    }
}

/// What a run did: the task as stored after it, and the thread its message went to.
#[derive(Debug)]
pub struct Ran {
    pub task: Task,
    pub thread_id: Option<String>,
}

/// The scheduled tasks of one base folder.
pub struct ScheduledTasks {
    db: Arc<Database>,
    threads: Arc<Threads>,
    state_dir: PathBuf,
    /// `activeRuns`: the tasks a run is under way for.
    active: Mutex<HashSet<String>>,
}

/// Releases a task's in-flight slot even if its run is cancelled.
struct RunReservation<'a> {
    active: &'a Mutex<HashSet<String>>,
    id: &'a str,
}

impl<'a> RunReservation<'a> {
    fn take(active: &'a Mutex<HashSet<String>>, id: &'a str) -> Option<Self> {
        let mut runs = active.lock().unwrap_or_else(|poison| poison.into_inner());
        runs.insert(id.to_owned()).then(|| Self { active, id })
    }
}

impl Drop for RunReservation<'_> {
    fn drop(&mut self) {
        self.active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(self.id);
    }
}

fn now() -> Zoned {
    Zoned::now()
}

/// `timeZone`: the server's IANA zone, which fixed-time schedules are in.
pub fn time_zone() -> String {
    jiff::tz::TimeZone::system()
        .iana_name()
        .unwrap_or("UTC")
        .to_owned()
}

fn read_task(transaction: &Transaction<'_>, id: &str) -> rusqlite::Result<Option<Row>> {
    transaction
        .prepare_cached(&format!(
            "SELECT {COLUMNS} FROM scheduled_tasks WHERE task_id = ?1"
        ))?
        .query_row([id], Row::read)
        .optional()
}

/// `findTask`.
fn find_task(transaction: &Transaction<'_>, id: &str) -> Result<Option<Task>, TaskError> {
    read_task(transaction, id)
        .map_err(store("Could not load schedule task.", Some(id)))?
        .map(Row::decode)
        .transpose()
}

/// A thread's shell: its project, and whether it is archived or deleted.
fn thread_shell(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Option<(String, bool, bool)>> {
    transaction
        .prepare_cached(
            "SELECT project_id, archived_at IS NOT NULL, deleted_at IS NOT NULL \
             FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()
}

/// The message an error answer of a launch or a send names (`dispatchErrorMessage`).
fn failure_message(error: &Value) -> String {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    if error["_tag"] == "OrchestrationV2ThreadLaunchError" {
        // Own mode's refusal says what it does not apply.
        if let Some(refusal) =
            text(&error["cause"]["cause"]).filter(|cause| cause.starts_with("tern-server"))
        {
            return refusal;
        }
        // `ThreadLaunchError`'s message, or the error it wraps when it was refused first.
        return text(&error["cause"]["message"])
            .or_else(|| text(&error["message"]))
            .unwrap_or_default();
    }
    // Own mode's refusal says what it does not apply; upstream's says it in `detail`.
    if let Some(refusal) =
        text(&error["cause"]["cause"]).filter(|cause| cause.starts_with("tern-server"))
    {
        return refusal;
    }
    text(&error["detail"])
        .or_else(|| text(&error["cause"]["message"]))
        .or_else(|| text(&error["message"]))
        .unwrap_or_default()
}

impl ScheduledTasks {
    pub fn new(db: Arc<Database>, threads: Arc<Threads>, state_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            db,
            threads,
            state_dir,
            active: Mutex::default(),
        })
    }

    /// `list`: every task, newest first, and the server's time zone.
    pub fn list(&self) -> Result<Value, TaskError> {
        let rows = self
            .db
            .read(|transaction| {
                transaction
                    .prepare_cached(&format!(
                        "SELECT {COLUMNS} FROM scheduled_tasks \
                         ORDER BY created_at DESC, task_id ASC"
                    ))?
                    .query_map([], Row::read)?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(store("Could not list schedule tasks.", None))?;
        let tasks = rows
            .into_iter()
            .map(|row| row.decode().map(|task| task.encode()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| TaskError::new("Could not list schedule tasks.", None))?;
        Ok(json!({ "tasks": tasks, "timeZone": time_zone() }))
    }

    /// `upsert`.
    pub async fn upsert(self: &Arc<Self>, input: &Value) -> Answer {
        let Some(input) = Upsert::decode(input) else {
            return Answer::Defect(
                "The scheduledTasks.upsert payload does not match its schema.".to_owned(),
            );
        };
        let this = self.clone();
        let saved = tokio::task::spawn_blocking(move || this.save(&input, None)).await;
        match saved {
            Ok(Ok(task)) => Answer::Exit(Ok(json!({ "task": task.encode() }))),
            Ok(Err(error)) => Answer::Exit(Err(error.to_json())),
            Err(error) => Answer::Defect(error.to_string()),
        }
    }

    fn save(&self, input: &Upsert, guard: Option<&SaveGuard>) -> Result<Task, TaskError> {
        if input.schedule["type"] == "webhook" {
            return Err(TaskError::new(WEBHOOK_REFUSAL, input.id.as_deref()));
        }
        let now = now();
        let id = input.id.clone().unwrap_or_else(|| match &input.command_id {
            Some(command_id) => format!("scheduled-task:{command_id}"),
            None => format!("scheduled-task:{}", uuid::Uuid::new_v4()),
        });
        // A folder that is not a Git repository, the No project's included, cannot hold a
        // worktree. Read before the write, which holds SQLite's writer lock.
        let no_worktree = input.workspace_strategy["type"] == "worktree" && {
            let root = self
                .db
                .read(|transaction| {
                    tern_server_threads::threads::launch::project_root(
                        transaction,
                        &input.project_id,
                    )
                })
                .map_err(store("Could not save schedule task.", Some(&id)))?;
            root.as_deref().is_some_and(|root| {
                tern_server_threads::threads::launch::is_scratch_root(&self.state_dir, root)
                    || !tern_server_threads::turns::intake::in_repository(root)
            })
        };
        self.db
            .write(|transaction| {
                Ok::<_, rusqlite::Error>(self.save_in(
                    transaction,
                    input,
                    &id,
                    &now,
                    no_worktree,
                    guard,
                ))
            })
            .map_err(store("Could not save schedule task.", Some(&id)))?
    }

    fn save_in(
        &self,
        transaction: &Transaction<'_>,
        input: &Upsert,
        id: &str,
        now: &Zoned,
        no_worktree: bool,
        guard: Option<&SaveGuard>,
    ) -> Result<Task, TaskError> {
        let existing = find_task(transaction, id)?;
        let agent_limit = if let Some(guard) = guard {
            let limit = guard
                .access
                .authorize(transaction, existing.as_ref(), id, false)?;
            agent::check_modes(&limit, &input.runtime_mode, &input.interaction_mode, id)?;
            if let Some(previous) = &guard.previous {
                if existing.as_ref() != Some(previous) {
                    return Err(TaskError::new(
                        "The scheduled task changed. Read it and retry.",
                        Some(id),
                    ));
                }
            } else if let Some(existing) = &existing {
                // A scoped create retry must not undo changes made since the first call.
                return Ok(existing.clone());
            }
            Some(limit)
        } else {
            None
        };
        let thread_mode = resolve_thread_mode(input, existing.as_ref());
        let kept_thread_id = input.thread_id.clone().or_else(|| {
            if input.unbind_thread {
                None
            } else {
                existing.as_ref().and_then(|task| task.thread_id.clone())
            }
        });
        // A bound thread belongs to its project, so moving the task leaves it for a new one.
        let moved_off_thread = existing.as_ref().is_some_and(|task| {
            task.project_id != input.project_id && kept_thread_id == task.thread_id
        });
        let thread_id = if thread_mode == "new_thread" || moved_off_thread {
            None
        } else {
            kept_thread_id
        };
        // An unchanged destination is not checked again, so a task on an archived thread stays
        // editable.
        if let Some(thread) = &thread_id
            && Some(thread) != existing.as_ref().and_then(|task| task.thread_id.as_ref())
        {
            if let Some(limit) = &agent_limit {
                agent::check_bound_modes(transaction, limit, thread, id)?;
            }
            let shell = thread_shell(transaction, thread)
                .map_err(store("Could not read the destination thread.", Some(id)))?;
            match shell {
                None | Some((_, _, true)) => {
                    return Err(TaskError::new("That thread no longer exists.", Some(id)));
                }
                Some((_, true, _)) => {
                    return Err(TaskError::new(
                        "That thread is archived. Unarchive it or pick another destination.",
                        Some(id),
                    ));
                }
                Some((project, ..)) if project != input.project_id => {
                    return Err(TaskError::new(
                        "That thread belongs to a different project.",
                        Some(id),
                    ));
                }
                Some(_) => {}
            }
        }
        let workspace_strategy = if input.workspace_strategy["type"] == "worktree" && no_worktree {
            json!({ "type": "root" })
        } else {
            input.workspace_strategy.clone()
        };
        // Editing a title or prompt must not postpone or bring back a due run: only a change of
        // schedule or of enabled restarts the clock.
        let schedule_unchanged = existing.as_ref().is_some_and(|task| {
            task.enabled == input.enabled
                && schedule::is_same_schedule(&task.schedule, &input.schedule)
        });
        if !schedule_unchanged
            && input.enabled
            && input.schedule["type"] == "once"
            && next_run_at(true, &input.schedule, now).is_none()
        {
            return Err(TaskError::new(
                "The run time has passed. Pick a time in the future.",
                Some(id),
            ));
        }
        let task = Task {
            id: id.to_owned(),
            title: input.title.clone(),
            prompt: input.prompt.clone(),
            enabled: input.enabled,
            schedule: input.schedule.clone(),
            project_id: input.project_id.clone(),
            thread_id: thread_id.clone(),
            thread_mode,
            workspace_strategy,
            model_selection: input.model_selection.clone(),
            runtime_mode: input.runtime_mode.clone(),
            interaction_mode: input.interaction_mode.clone(),
            created_by: existing
                .as_ref()
                .map(|task| task.created_by.clone())
                .or_else(|| input.created_by.clone())
                .unwrap_or_else(|| "user".to_owned()),
            creation_source: input
                .creation_source
                .clone()
                .unwrap_or_else(|| "web".to_owned()),
            created_at: existing
                .as_ref()
                .map_or_else(|| iso(now.timestamp()), |task| task.created_at.clone()),
            updated_at: iso(now.timestamp()),
            next_run_at: match &existing {
                Some(task) if schedule_unchanged => task.next_run_at.clone(),
                _ => next_run_at(input.enabled, &input.schedule, now),
            },
            last_run_at: existing.as_ref().and_then(|task| task.last_run_at.clone()),
            last_run_status: existing
                .as_ref()
                .map_or_else(|| "never".to_owned(), |task| task.last_run_status.clone()),
            last_run_error: existing
                .as_ref()
                .and_then(|task| task.last_run_error.clone()),
            run_count: existing.as_ref().map_or(0, |task| task.run_count),
            webhook: None,
        };
        let kept_schedule = existing
            .as_ref()
            .filter(|_| schedule_unchanged)
            .map(|task| task.schedule.to_string());
        let unbound_thread_id = if thread_id.is_none() && input.unbind_thread {
            existing.as_ref().and_then(|task| task.thread_id.clone())
        } else {
            None
        };
        let saved = save_task(
            transaction,
            &task,
            input.require_existing,
            kept_schedule.as_deref(),
            unbound_thread_id.as_deref(),
        )
        .map_err(store("Could not save schedule task.", Some(id)))?;
        if !saved {
            return Err(TaskError::new("Schedule task not found.", Some(id)));
        }
        Ok(find_task(transaction, id)?.unwrap_or(task))
    }

    /// `setEnabled`.
    pub async fn set_enabled(self: &Arc<Self>, input: &Value) -> Answer {
        let id = input.get("id").and_then(Value::as_str).map(js_trim);
        let (Some(id), Some(enabled)) = (
            id.filter(|id| !id.is_empty()).map(str::to_owned),
            input.get("enabled").and_then(Value::as_bool),
        ) else {
            return Answer::Defect(
                "The scheduledTasks.setEnabled payload does not match its schema.".to_owned(),
            );
        };
        let this = self.clone();
        blocking(move || this.set_enabled_now(&id, enabled)).await
    }

    fn set_enabled_now(&self, id: &str, enabled: bool) -> Result<Value, TaskError> {
        let existing = self.load_task(id)?;
        if existing.enabled == enabled {
            return Ok(json!({ "task": existing.encode() }));
        }
        if enabled && existing.schedule_type() == "webhook" {
            return Err(TaskError::new(WEBHOOK_REFUSAL, Some(id)));
        }
        let now = now();
        let next = next_run_at(enabled, &existing.schedule, &now);
        if enabled && existing.schedule_type() == "once" && next.is_none() {
            return Err(TaskError::new(
                "The run time has passed. Pick a time in the future.",
                Some(id),
            ));
        }
        let updated_at = iso(now.timestamp());
        let updated = self
            .db
            .write(|transaction| {
                let updated = transaction
                    .prepare_cached(
                        "UPDATE scheduled_tasks SET enabled = ?1, next_run_at = ?2, updated_at = ?3 \
                         WHERE task_id = ?4 RETURNING task_id",
                    )?
                    .query_map(params![i64::from(enabled), next, updated_at, id], |_| Ok(()))?
                    .count();
                Ok::<_, rusqlite::Error>(updated)
            })
            .map_err(store("Could not update schedule task.", Some(id)))?;
        if updated == 0 {
            return Err(TaskError::new("Schedule task not found.", Some(id)));
        }
        let mut task = existing;
        task.enabled = enabled;
        task.next_run_at = next;
        task.updated_at = updated_at;
        Ok(json!({ "task": task.encode() }))
    }

    /// `delete`: the task and its webhook deliveries.
    pub async fn delete(self: &Arc<Self>, input: &Value) -> Answer {
        let Some(id) = input
            .get("id")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
        else {
            return Answer::Defect(
                "The scheduledTasks.delete payload does not match its schema.".to_owned(),
            );
        };
        let this = self.clone();
        blocking(move || {
            this.db
                .write(|transaction| Self::delete_in(transaction, &id))
                .map_err(store("Could not delete schedule task.", Some(&id)))?;
            Ok(json!({ "id": id }))
        })
        .await
    }

    fn delete_in(transaction: &Transaction<'_>, id: &str) -> rusqlite::Result<usize> {
        transaction.execute(
            "DELETE FROM scheduled_task_webhook_deliveries WHERE task_id = ?1",
            [id],
        )?;
        transaction.execute("DELETE FROM scheduled_tasks WHERE task_id = ?1", [id])
    }

    /// `runNow`: a manual run, answered once its message is accepted or refused.
    pub async fn run_now(self: &Arc<Self>, input: &Value) -> Answer {
        let Some(id) = input
            .get("id")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
        else {
            return Answer::Defect(
                "The scheduledTasks.runNow payload does not match its schema.".to_owned(),
            );
        };
        match self.run_now_task(&id).await {
            Ok(ran) => Answer::Exit(Ok(json!({ "task": ran.task.encode() }))),
            Err(error) => Answer::Exit(Err(error.to_json())),
        }
    }

    /// `runNow` with the thread its message went to, for the agent tool.
    pub async fn run_now_task(self: &Arc<Self>, id: &str) -> Result<Ran, TaskError> {
        self.run_now_with_access(id, None).await
    }

    async fn run_now_with_access(
        self: &Arc<Self>,
        id: &str,
        access: Option<Access>,
    ) -> Result<Ran, TaskError> {
        let this = self.clone();
        let owned = id.to_owned();
        let task = tokio::task::spawn_blocking(move || this.load_task(&owned))
            .await
            .map_err(|error| TaskError::new(error.to_string(), Some(id)))??;
        if task.schedule_type() == "webhook" {
            return Err(TaskError::new(
                "Webhook tasks run when their URL receives a request.",
                Some(id),
            ));
        }
        // Keep the reservation until the launch is recorded even if the client disconnects.
        let tasks = self.clone();
        tokio::spawn(async move { tasks.run_task(task, Trigger::Manual, access.as_ref()).await })
            .await
            .map_err(|_| TaskError::new("Could not run the scheduled task.", Some(id)))?
    }

    /// `loadTask`.
    fn load_task(&self, id: &str) -> Result<Task, TaskError> {
        self.db
            .read(|transaction| Ok::<_, rusqlite::Error>(find_task(transaction, id)))
            .map_err(store("Could not load schedule task.", Some(id)))??
            .ok_or_else(|| TaskError::new("Schedule task not found.", Some(id)))
    }

    fn find(&self, id: &str) -> Result<Option<Task>, TaskError> {
        self.db
            .read(|transaction| Ok::<_, rusqlite::Error>(find_task(transaction, id)))
            .map_err(store("Could not load schedule task.", Some(id)))?
    }

    /// Starts the runner: the runs a restart left marked running are recorded as interrupted,
    /// then due tasks start every five seconds.
    pub fn start(self: &Arc<Self>) {
        let this = Arc::downgrade(self);
        tokio::spawn(async move {
            if let Some(tasks) = this.upgrade() {
                let recovering = tasks.clone();
                let _ = tokio::task::spawn_blocking(move || recovering.recover_interrupted()).await;
            }
            loop {
                let Some(tasks) = this.upgrade() else { return };
                tasks.run_due().await;
                drop(tasks);
                tokio::time::sleep(TICK).await;
            }
        });
    }

    /// Rows a restart left `running`, which the due query would skip forever.
    pub fn recover_interrupted(&self) {
        let now = now();
        let recovered = self.db.write(|transaction| {
            let rows: Vec<Row> = transaction
                .prepare(&format!(
                    "SELECT {COLUMNS} FROM scheduled_tasks WHERE last_run_status = 'running' \
                     ORDER BY created_at DESC, task_id ASC"
                ))?
                .query_map([], Row::read)?
                .collect::<rusqlite::Result<_>>()?;
            for row in rows {
                let id = row.task_id.clone();
                // Pending webhook attempts count only with their completion.
                let count = "run_count + CASE WHEN EXISTS ( \
                     SELECT 1 FROM scheduled_task_webhook_pending \
                     WHERE task_id IS ?1 AND state = 'running' \
                       AND delivery_id = scheduled_tasks.last_run_webhook_delivery_id \
                   ) THEN 0 ELSE 1 END";
                match row.decode() {
                    Ok(task) => {
                        let next = next_run_after_run(
                            task.enabled,
                            &task.schedule,
                            task.last_run_at.as_deref(),
                            &now,
                        );
                        transaction.execute(
                            &format!(
                                "UPDATE scheduled_tasks SET last_run_status = 'failed', \
                                 last_run_error = ?2, next_run_at = ?3, updated_at = ?4, \
                                 run_count = {count} \
                                 WHERE task_id IS ?1 AND last_run_status = 'running'"
                            ),
                            params![id, INTERRUPTED_ERROR, next, iso(now.timestamp())],
                        )?;
                    }
                    Err(_) => {
                        tracing::warn!(
                            task = id,
                            "recovering an undecodable scheduled task row without rescheduling"
                        );
                        transaction.execute(
                            &format!(
                                "UPDATE scheduled_tasks SET last_run_status = 'failed', \
                                 last_run_error = ?2, updated_at = ?3, run_count = {count} \
                                 WHERE task_id IS ?1 AND last_run_status = 'running'"
                            ),
                            params![id, INTERRUPTED_ERROR, iso(now.timestamp())],
                        )?;
                    }
                }
            }
            Ok::<_, rusqlite::Error>(())
        });
        if let Err(error) = recovered {
            tracing::warn!(%error, "could not reset interrupted scheduled task runs");
        }
    }

    /// `runDueTasks`: each due task in turn, oldest due first. A fixed-time run found more than
    /// ten minutes late, after a server that was not running, is skipped and rescheduled.
    pub async fn run_due(self: &Arc<Self>) {
        let this = self.clone();
        let now = now();
        let at = now.clone();
        let due = tokio::task::spawn_blocking(move || this.due_tasks(&at)).await;
        let due = match due {
            Ok(Ok(due)) => due,
            Ok(Err(error)) => {
                tracing::warn!(error = error.message, "could not list scheduled tasks");
                return;
            }
            Err(_) => return,
        };
        for task in due {
            let Some(due_at) = task
                .next_run_at
                .as_deref()
                .and_then(|at| at.parse::<Timestamp>().ok())
            else {
                continue;
            };
            let outcome =
                if schedule::is_missed_fixed_time_run(&task.schedule, due_at, now.timestamp()) {
                    let this = self.clone();
                    let at = now.clone();
                    tokio::task::spawn_blocking(move || {
                        this.reschedule_missed_run(&task, &at, Some(MISSED_RUN_ERROR))
                    })
                    .await
                    .unwrap_or_else(|error| Err(TaskError::new(error.to_string(), None)))
                } else {
                    self.run_task(task, Trigger::Scheduled, None)
                        .await
                        .map(|_| ())
                };
            if let Err(error) = outcome {
                tracing::warn!(error = error.message, "a scheduled task run failed");
            }
        }
    }

    /// `listDueTasks`: enabled tasks whose next run is due and that are not running. Rows that
    /// do not decode are skipped with a warning.
    fn due_tasks(&self, now: &Zoned) -> Result<Vec<Task>, TaskError> {
        let rows = self
            .db
            .read(|transaction| {
                transaction
                    .prepare_cached(&format!(
                        "SELECT {COLUMNS} FROM scheduled_tasks \
                         WHERE enabled = 1 AND next_run_at IS NOT NULL \
                           AND next_run_at <= ?1 AND last_run_status <> 'running' \
                         ORDER BY next_run_at ASC, task_id ASC"
                    ))?
                    .query_map([iso(now.timestamp())], Row::read)?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(store("Could not list schedule tasks.", None))?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let id = row.task_id.clone();
                match row.decode() {
                    Ok(task)
                        if task
                            .next_run_at
                            .as_deref()
                            .is_none_or(|at| at.parse::<Timestamp>().is_ok()) =>
                    {
                        Some(task)
                    }
                    Ok(_) => {
                        tracing::warn!(
                            task = id,
                            "skipping a scheduled task with an invalid next run"
                        );
                        None
                    }
                    Err(_) => {
                        tracing::warn!(task = id, "skipping an undecodable scheduled task row");
                        None
                    }
                }
            })
            .collect())
    }

    /// `rescheduleMissedRun`: the next occurrence, and the error to show when given. `task` can be
    /// a stale snapshot, so a run or edit since moved the row on and nothing is written.
    fn reschedule_missed_run(
        &self,
        task: &Task,
        now: &Zoned,
        run_error: Option<&str>,
    ) -> Result<(), TaskError> {
        let next = next_run_at(task.enabled, &task.schedule, now);
        tracing::info!(task = task.id, missed = ?task.next_run_at, rescheduled = ?next, "skipping a scheduled task run");
        let updated_at = iso(now.timestamp());
        self.db
            .write(|transaction| match run_error {
                None => transaction.execute(
                    "UPDATE scheduled_tasks SET next_run_at = ?1, updated_at = ?2 \
                     WHERE task_id = ?3 AND next_run_at IS ?4 AND last_run_at IS ?5",
                    params![
                        next,
                        updated_at,
                        task.id,
                        task.next_run_at,
                        task.last_run_at
                    ],
                ),
                Some(run_error) => transaction.execute(
                    "UPDATE scheduled_tasks SET next_run_at = ?1, updated_at = ?2, \
                     last_run_status = CASE \
                       WHEN last_run_status IS ?6 AND last_run_error IS ?7 THEN 'failed' \
                       ELSE last_run_status END, \
                     last_run_error = CASE \
                       WHEN last_run_status IS ?6 AND last_run_error IS ?7 THEN ?8 \
                       ELSE last_run_error END \
                     WHERE task_id = ?3 AND next_run_at IS ?4 AND last_run_at IS ?5",
                    params![
                        next,
                        updated_at,
                        task.id,
                        task.next_run_at,
                        task.last_run_at,
                        task.last_run_status,
                        task.last_run_error,
                        run_error,
                    ],
                ),
            })
            .map_err(store(
                "Could not reschedule missed schedule task run.",
                Some(&task.id),
            ))?;
        Ok(())
    }

    /// `runTask`: reserves the task, sends its prompt, and records the run.
    async fn run_task(
        self: &Arc<Self>,
        task: Task,
        trigger: Trigger,
        access: Option<&Access>,
    ) -> Result<Ran, TaskError> {
        let started = now();
        let Some(_reserved) = RunReservation::take(&self.active, &task.id) else {
            return if trigger == Trigger::Scheduled {
                Ok(Ran {
                    task,
                    thread_id: None,
                })
            } else {
                Err(TaskError::new(
                    "Schedule task is already running.",
                    Some(&task.id),
                ))
            };
        };
        let started_iso = iso(started.timestamp());
        let ran = self.run_reserved(&task, trigger, &started, access).await;
        if let Err(error) = &ran {
            let this = self.clone();
            let (task, started_iso, message) = (task.clone(), started_iso, error.message.clone());
            let _ = tokio::task::spawn_blocking(move || {
                this.release_stuck_run(&task, &started_iso, &message);
            })
            .await;
        }
        ran
    }

    async fn run_reserved(
        self: &Arc<Self>,
        task: &Task,
        trigger: Trigger,
        started: &Zoned,
        access: Option<&Access>,
    ) -> Result<Ran, TaskError> {
        let started_iso = iso(started.timestamp());
        // A stale snapshot is read again, so a deleted, paused or postponed task does not fire.
        let this = self.clone();
        let id = task.id.clone();
        let active = tokio::task::spawn_blocking(move || this.find(&id))
            .await
            .map_err(|error| TaskError::new(error.to_string(), Some(&task.id)))??;
        let Some(active) = active else {
            if trigger != Trigger::Scheduled {
                return Err(TaskError::new("Schedule task not found.", Some(&task.id)));
            }
            return Ok(Ran {
                task: task.clone(),
                thread_id: None,
            });
        };
        if trigger == Trigger::Scheduled {
            let due = active
                .next_run_at
                .as_deref()
                .and_then(|at| at.parse::<Timestamp>().ok());
            if !active.enabled || due.is_none_or(|due| due > started.timestamp()) {
                return Ok(Ran {
                    task: active,
                    thread_id: None,
                });
            }
            // A thread that stays busy would otherwise collect one copy of the prompt per
            // interval. A failed read falls through to the normal send.
            if active.schedule_type() != "once"
                && let Some(thread_id) = &active.thread_id
            {
                let occurrence = self
                    .db
                    .read(|transaction| queued_occurrence(transaction, &active.id, thread_id))
                    .unwrap_or(None);
                if let Some(held) = occurrence {
                    let this = self.clone();
                    let (snapshot, at) = (active.clone(), started.clone());
                    tokio::task::spawn_blocking(move || {
                        this.reschedule_missed_run(
                            &snapshot,
                            &at,
                            held.then_some(HELD_OCCURRENCE_ERROR),
                        )
                    })
                    .await
                    .map_err(|error| TaskError::new(error.to_string(), Some(&task.id)))??;
                    return Ok(Ran {
                        task: active,
                        thread_id: None,
                    });
                }
            }
        }
        let this = self.clone();
        let (candidate, marked_at, access) = (active.clone(), started_iso.clone(), access.cloned());
        tokio::task::spawn_blocking(move || {
            this.mark_running(&candidate, &marked_at, access.as_ref())
        })
        .await
        .map_err(|_| {
            TaskError::new("Could not mark schedule task as running.", Some(&active.id))
        })??;

        let fire_key = format!(
            "{}:{}:{}",
            active.id,
            started.timestamp().as_millisecond(),
            trigger.name()
        );
        let command_id = format!("scheduled-task:{fire_key}");
        let message_id = format!("scheduled-task-message:{fire_key}");
        let sent = match &active.thread_id {
            None => self.launch(&active, &command_id, &message_id).await,
            // The stored selection only seeds fresh threads; a bound run follows the thread's.
            Some(thread_id) => self
                .send_bound(&active, thread_id, &command_id, &message_id)
                .await
                .map(|()| thread_id.clone()),
        };
        let completed = now();
        let (status, error, thread_id) = match &sent {
            Ok(thread_id) => ("succeeded", None, Some(thread_id.clone())),
            Err(message) => ("failed", Some(message.clone()), None),
        };
        let this = self.clone();
        let (snapshot, started_at, started_text) =
            (task.clone(), started.clone(), started_iso.clone());
        let recorded = tokio::task::spawn_blocking(move || {
            this.record_run(
                &snapshot,
                &started_at,
                &started_text,
                &completed,
                status,
                error,
            )
        })
        .await
        .map_err(|error| TaskError::new(error.to_string(), Some(&task.id)))??;
        let (recorded, written) = recorded;
        if written && let Some(thread_id) = &thread_id {
            self.follow_outcome(&active.id, &started_iso, thread_id, &message_id);
        }
        Ok(Ran {
            task: recorded,
            thread_id,
        })
    }

    fn mark_running(
        &self,
        active: &Task,
        started_iso: &str,
        access: Option<&Access>,
    ) -> Result<(), TaskError> {
        let marked = self
            .db
            .write(|transaction| {
                if let Some(access) = access {
                    let checked = (|| {
                        let current = find_task(transaction, &active.id)?;
                        access.authorize(transaction, current.as_ref(), &active.id, true)?;
                        if current.as_ref() != Some(active) {
                            return Err(TaskError::new(
                                "The scheduled task changed. Read it and retry.",
                                Some(&active.id),
                            ));
                        }
                        Ok(())
                    })();
                    if let Err(error) = checked {
                        return Ok(Err(error));
                    }
                }
                let marked = transaction
                    .prepare_cached(
                        "UPDATE scheduled_tasks SET updated_at = ?2, last_run_at = ?2, \
                         last_run_webhook_delivery_id = NULL, last_run_status = 'running', \
                         last_run_error = NULL WHERE task_id = ?1 RETURNING task_id",
                    )?
                    .query_map(params![active.id, started_iso], |_| Ok(()))?
                    .count();
                Ok::<_, rusqlite::Error>(Ok(marked))
            })
            .map_err(store(
                "Could not mark schedule task as running.",
                Some(&active.id),
            ))??;
        if marked == 0 {
            return Err(TaskError::new("Schedule task not found.", Some(&active.id)));
        }

        Ok(())
    }

    /// The run's record, in one transaction so an edit cannot land between reading the schedule
    /// and writing the next run computed from it. Only the row this run marked is written: a task
    /// deleted mid-run and saved again under its id is not this run's.
    fn record_run(
        &self,
        task: &Task,
        started: &Zoned,
        started_iso: &str,
        completed: &Zoned,
        status: &str,
        error: Option<String>,
    ) -> Result<(Task, bool), TaskError> {
        let failed = store("Could not record schedule task run.", Some(&task.id));
        self.db
            .write(|transaction| {
                let current = find_task(transaction, &task.id);
                let current = match current {
                    Ok(current) => current,
                    Err(error) => return Ok(Err(error)),
                };
                let source = current.clone().unwrap_or_else(|| task.clone());
                let from = if source.schedule_type() == "once" {
                    started
                } else {
                    completed
                };
                let mut recorded = source.clone();
                recorded.updated_at = iso(completed.timestamp());
                recorded.last_run_at = Some(started_iso.to_owned());
                recorded.next_run_at = next_run_at(source.enabled, &source.schedule, from);
                recorded.last_run_status = status.to_owned();
                recorded.last_run_error = error.clone();
                recorded.run_count = source.run_count + 1;
                let Some(current) = current else {
                    return Ok(Ok((recorded, false)));
                };
                let written = transaction
                    .prepare_cached(
                        "UPDATE scheduled_tasks SET updated_at = ?2, next_run_at = ?3, \
                         last_run_status = ?4, last_run_error = ?5, run_count = run_count + 1 \
                         WHERE task_id = ?1 AND last_run_status = 'running' AND last_run_at = ?6 \
                         RETURNING task_id",
                    )?
                    .query_map(
                        params![
                            task.id,
                            recorded.updated_at,
                            recorded.next_run_at,
                            status,
                            error,
                            started_iso
                        ],
                        |_| Ok(()),
                    )?
                    .count()
                    > 0;
                Ok(Ok(if written {
                    (recorded, true)
                } else {
                    (current, false)
                }))
            })
            .map_err(failed)?
    }

    /// `releaseStuckRun`: a run that failed between being marked and being recorded still ends,
    /// or the due query would skip it forever, and its next run moves on, since its message may
    /// have gone out.
    fn release_stuck_run(&self, task: &Task, started_iso: &str, message: &str) {
        let now = now();
        let released = self.db.write(|transaction| {
            let source = match find_task(transaction, &task.id) {
                Ok(None) => return Ok(()),
                Ok(Some(current)) => current,
                Err(_) => task.clone(),
            };
            let next =
                next_run_after_run(source.enabled, &source.schedule, Some(started_iso), &now);
            transaction.execute(
                "UPDATE scheduled_tasks SET last_run_status = 'failed', last_run_error = ?2, \
                 next_run_at = ?3, updated_at = ?4, run_count = run_count + 1 \
                 WHERE task_id = ?1 AND last_run_status = 'running' AND last_run_at = ?5",
                params![task.id, message, next, iso(now.timestamp()), started_iso],
            )?;
            Ok::<_, rusqlite::Error>(())
        });
        if let Err(error) = released {
            tracing::warn!(%error, task = task.id, "could not release a stuck scheduled task run");
        }
    }

    /// A run with no thread: `ThreadLaunchService.launch` with the task's settings, the title it
    /// chose kept, and its prompt as the first message. A task bound on its first run keeps the
    /// thread. The thread, or why the launch failed.
    async fn launch(
        self: &Arc<Self>,
        task: &Task,
        command_id: &str,
        message_id: &str,
    ) -> Result<String, String> {
        use tern_server_threads::threads::launch::{Launch, decode_strategy};
        use tern_server_threads::turns::intake::{Create, Message};
        let refused = |what: &str| format!("tern-server does not apply {what} yet.");
        let strategy = match task.workspace_strategy.as_object().map(decode_strategy) {
            Some(Ok(strategy)) => strategy,
            Some(Err(Some(what))) => return Err(refused(&what)),
            _ => return Err("The task's workspace does not decode.".to_owned()),
        };
        let model_selection = match tern_server_threads::turns::intake::model_selection(Some(
            &task.model_selection,
        )) {
            Ok(selection) => selection,
            Err(Some(what)) => return Err(refused(&what)),
            Err(None) => return Err("The task's model does not decode.".to_owned()),
        };
        // An accepted launch of this command keeps the thread it made.
        let (db, command) = (self.db.clone(), command_id.to_owned());
        let accepted = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                transaction
                    .prepare_cached(
                        "SELECT aggregate_id FROM orchestration_command_receipts \
                         WHERE command_id = ?1 AND aggregate_kind = 'thread' AND status = 'accepted'",
                    )?
                    .query_row([command], |row| row.get::<_, String>(0))
                    .optional()
            })
        })
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
        let thread_id = accepted.unwrap_or_else(|| {
            format!(
                "thread:project:{}:{}",
                tern_server_projects::encode_uri_component(&task.project_id),
                uuid::Uuid::new_v4()
            )
        });
        let (branch, worktree_path) = match &strategy {
            tern_server_threads::threads::launch::Strategy::ExistingWorktree {
                worktree_path,
                ..
            } => (
                strategy
                    .branch()
                    .map_or(Value::Null, |branch| json!(branch)),
                json!(worktree_path),
            ),
            _ => (
                strategy
                    .branch()
                    .map_or(Value::Null, |branch| json!(branch)),
                Value::Null,
            ),
        };
        let launch = Launch {
            command_id: command_id.to_owned(),
            project_id: task.project_id.clone(),
            thread_id: thread_id.clone(),
            reuse: false,
            limit: None,
            message: Some(Message {
                message_id: message_id.to_owned(),
                text: task.prompt.clone(),
                attachments: Vec::new(),
                created_by: task.created_by.clone(),
                creation_source: task.creation_source.clone(),
                prepare: Some(strategy.encode()),
                title_seed: None,
                queue: false,
                delivery_intent: None,
                notification: None,
                delegated_completion: None,
                restart_continuation_of: None,
                manual_continuation_of: None,
                usage_limit_continuation_of: None,
                usage_limit_recovery_request_id: None,
                switch: None,
                fork: None,
                import: None,
                fresh_context: false,
                scheduled_task_id: Some(task.id.clone()),
                explicit_queue: false,
                steer: None,
                sender_thread_id: None,
                explicit_steer: None,
                context: None,
                limit: None,
            }),
            strategy,
            create: Create {
                project_id: task.project_id.clone(),
                title: task.title.clone(),
                title_renamed: Some(true),
                model_selection,
                runtime_mode: task.runtime_mode.clone(),
                interaction_mode: task.interaction_mode.clone(),
                branch,
                worktree_path,
                created_by: task.created_by.clone(),
                creation_source: task.creation_source.clone(),
                tool_overrides: None,
                link_origin: None,
            },
        };
        match self.threads.launch_decoded(launch, true).await {
            Answer::Exit(Ok(_)) => {}
            Answer::Exit(Err(error)) => return Err(failure_message(&error)),
            Answer::Defect(defect) => return Err(defect),
        }
        if task.thread_mode != "new_thread" {
            self.bind_thread(task, &thread_id).await;
        }
        Ok(thread_id)
    }

    /// `bindThread`: the run already started the thread, so a failed write only costs the
    /// binding. A thread deleted before the binding landed already ran its task cleanup, so it is
    /// applied here.
    async fn bind_thread(self: &Arc<Self>, task: &Task, thread_id: &str) {
        let (db, task, thread_id) = (self.db.clone(), task.clone(), thread_id.to_owned());
        let bound = tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                transaction.execute(
                    "UPDATE scheduled_tasks SET thread_id = ?1 \
                     WHERE task_id = ?2 AND created_at = ?3 AND project_id = ?4 \
                       AND thread_id IS NULL AND thread_mode != 'new_thread'",
                    params![thread_id, task.id, task.created_at, task.project_id],
                )?;
                let gone = thread_shell(transaction, &thread_id)?.is_none_or(|(_, _, deleted)| deleted);
                if gone {
                    transaction.execute(
                        "DELETE FROM scheduled_task_webhook_deliveries \
                         WHERE task_id IN (SELECT task_id FROM scheduled_tasks WHERE thread_id = ?1)",
                        [&thread_id],
                    )?;
                    transaction.execute(
                        "DELETE FROM scheduled_tasks WHERE thread_id = ?1",
                        [&thread_id],
                    )?;
                }
                Ok::<_, rusqlite::Error>(())
            })
        })
        .await;
        if !matches!(bound, Ok(Ok(()))) {
            tracing::warn!("could not bind a scheduled task to its first thread");
        }
    }

    /// `sendToThread` with the task's prompt, queued behind whatever runs there.
    async fn send_bound(
        self: &Arc<Self>,
        task: &Task,
        thread_id: &str,
        command_id: &str,
        message_id: &str,
    ) -> Result<(), String> {
        let (db, thread) = (self.db.clone(), thread_id.to_owned());
        let shell = tokio::task::spawn_blocking(move || {
            db.read(|transaction| thread_shell(transaction, &thread))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        match shell {
            Some((project, archived, false)) if project == task.project_id => {
                if archived {
                    return Err(format!(
                        "Thread {thread_id} is archived and cannot receive messages."
                    ));
                }
            }
            _ => {
                return Err(format!(
                    "Thread {thread_id} was not found in project {}.",
                    task.project_id
                ));
            }
        }
        let mut command = json!({
            "type": "message.dispatch",
            "commandId": command_id,
            "threadId": thread_id,
            "messageId": message_id,
            "scheduledTaskId": task.id,
            "text": task.prompt,
            "attachments": [],
            "dispatchMode": { "type": "queue_after_active" },
            "explicitQueue": true,
            "createdBy": task.created_by,
            "creationSource": task.creation_source,
        });
        if task.thread_mode == "fresh_session" {
            command["freshContext"] = json!(true);
        }
        match self.threads.dispatch(&command).await {
            Answer::Exit(Ok(_)) => Ok(()),
            Answer::Exit(Err(error)) => Err(failure_message(&error)),
            Answer::Defect(defect) => Err(defect),
        }
    }

    /// `recordRunOutcome`, in the background: the run is followed for a day. A one-time task whose
    /// turn completed at or after its time is spent and removed; its thread stays. A run that
    /// failed, was stopped, cancelled or rolled back records why.
    fn follow_outcome(
        self: &Arc<Self>,
        task_id: &str,
        started_iso: &str,
        thread_id: &str,
        message_id: &str,
    ) {
        let this = Arc::downgrade(self);
        let (task_id, started_iso, thread_id, message_id) = (
            task_id.to_owned(),
            started_iso.to_owned(),
            thread_id.to_owned(),
            message_id.to_owned(),
        );
        tokio::spawn(async move {
            let Some(tasks) = this.upgrade() else { return };
            let db = tasks.db.clone();
            drop(tasks);
            let mut changes = db.changes();
            changes.borrow_and_update();
            let read = || {
                let (db, thread, message) = (db.clone(), thread_id.clone(), message_id.clone());
                async move {
                    tokio::task::spawn_blocking(move || {
                        db.read(|transaction| run_outcome(transaction, &thread, &message))
                    })
                    .await
                    .ok()
                    .and_then(Result::ok)
                }
            };
            let waited = tokio::time::timeout(RUN_OUTCOME_WAIT, async {
                loop {
                    match read().await {
                        Some(Outcome::Missing) | None => return None,
                        Some(Outcome::Pending) => {}
                        Some(ended) => return Some(ended),
                    }
                    if changes.changed().await.is_err() {
                        return None;
                    }
                }
            })
            .await;
            let Ok(Some(outcome)) = waited else { return };
            let Some(tasks) = this.upgrade() else { return };
            let recorded = tasks.db.write(|transaction| match &outcome {
                Outcome::Completed => transaction.execute(
                    "DELETE FROM scheduled_tasks \
                     WHERE task_id = ?1 AND last_run_at = ?2 \
                       AND last_run_status = 'succeeded' AND next_run_at IS NULL \
                       AND json_extract(schedule_json, '$.type') = 'once' \
                       AND julianday(last_run_at) >= julianday(json_extract(schedule_json, '$.runAt'))",
                    params![task_id, started_iso],
                ),
                Outcome::Unsuccessful(error) => transaction.execute(
                    "UPDATE scheduled_tasks SET last_run_status = 'failed', last_run_error = ?3 \
                     WHERE task_id = ?1 AND last_run_at = ?2 \
                       AND (last_run_status = 'succeeded' \
                         OR (last_run_status = 'failed' AND last_run_error = ?4))",
                    params![task_id, started_iso, error, HELD_OCCURRENCE_ERROR],
                ),
                Outcome::Pending | Outcome::Missing => Ok(0),
            });
            if let Err(error) = recorded {
                tracing::warn!(%error, task = task_id, "could not record a scheduled run's outcome");
            }
        });
    }
}

/// How a followed run ended.
#[derive(Debug, Clone, PartialEq)]
enum Outcome {
    /// The thread or the run is gone, or the message joined another run.
    Missing,
    Pending,
    Completed,
    /// Failed, stopped, cancelled or rolled back, with why.
    Unsuccessful(String),
}

/// `waitForThread` for the run a message started, following a run a restart cut to the run that
/// continues it, then `recordRunOutcome`'s reading of how it ended.
fn run_outcome(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message_id: &str,
) -> rusqlite::Result<Outcome> {
    let deleted: Option<bool> = transaction
        .prepare_cached(
            "SELECT deleted_at IS NOT NULL FROM orchestration_v2_projection_threads \
             WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
        .optional()?;
    if deleted.is_none_or(|deleted| deleted) {
        return Ok(Outcome::Missing);
    }
    let runs = tern_server_threads::threads::control::runs(transaction, thread_id)?;
    let text = |run: &Map<String, Value>, key: &str| {
        run.get(key).and_then(Value::as_str).map(str::to_owned)
    };
    let Some(dispatched) = runs
        .iter()
        .find(|run| text(run, "userMessageId").as_deref() == Some(message_id))
    else {
        return Ok(Outcome::Missing);
    };
    // `latestRestartContinuation`.
    let mut run = dispatched;
    while let Some(next) = runs
        .iter()
        .filter(|candidate| text(candidate, "restartContinuationOfRunId") == text(run, "id"))
        .max_by_key(|candidate| candidate.get("ordinal").and_then(Value::as_i64))
    {
        run = next;
    }
    let status = text(run, "status").unwrap_or_default();
    if !matches!(
        status.as_str(),
        "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back"
    ) {
        return Ok(Outcome::Pending);
    }
    let run_id = text(run, "id").unwrap_or_default();
    let continuing: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_effect_outbox \
             WHERE effect_id = ?1 AND status IN ('pending', 'running'))",
        )?
        .query_row([format!("effect:restart-continuation:{run_id}")], |row| {
            row.get(0)
        })?;
    if continuing {
        return Ok(Outcome::Pending);
    }
    if status == "completed" {
        return Ok(Outcome::Completed);
    }
    // A queued message promoted to a steer cancels its run and joins the active one.
    let message_run: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.runId') FROM orchestration_v2_projection_messages \
             WHERE thread_id = ?1 AND message_id = ?2",
        )?
        .query_row([thread_id, message_id], |row| row.get(0))
        .optional()?
        .flatten();
    if status == "cancelled" && message_run.as_deref() != Some(run_id.as_str()) {
        return Ok(Outcome::Missing);
    }
    let failure: Option<String> = if status == "failed" {
        transaction
            .prepare_cached(
                "SELECT json_extract(payload_json, '$.failure.message') \
                 FROM orchestration_v2_projection_turn_items \
                 WHERE run_id = ?1 AND node_id = ?2 AND type = 'error' AND status = 'failed' \
                 ORDER BY updated_at DESC, ordinal DESC, turn_item_id DESC LIMIT 1",
            )?
            .query_row(
                params![run_id, text(run, "rootNodeId").unwrap_or_default()],
                |row| row.get(0),
            )
            .optional()?
            .flatten()
    } else {
        None
    };
    let error = failure.unwrap_or_else(|| {
        match status.as_str() {
            "failed" => "The run failed.",
            "interrupted" => "The run was stopped.",
            "cancelled" => "The run was cancelled.",
            _ => "The run was rolled back.",
        }
        .to_owned()
    });
    Ok(Outcome::Unsuccessful(error))
}

/// `queuedOccurrence`: whether the task's earlier prompt still waits in the thread's queue,
/// `Some(true)` when the queue holds it.
fn queued_occurrence(
    transaction: &Transaction<'_>,
    task_id: &str,
    thread_id: &str,
) -> rusqlite::Result<Option<bool>> {
    let held: Vec<bool> = transaction
        .prepare_cached(
            "SELECT COALESCE(json_extract(run.payload_json, '$.queueHeld'), 0) = 1 \
             FROM orchestration_v2_projection_runs AS run \
             JOIN orchestration_v2_projection_messages AS message \
               ON message.thread_id = run.thread_id \
              AND message.message_id = json_extract(run.payload_json, '$.userMessageId') \
             WHERE run.thread_id = ?1 AND run.status = 'queued' \
               AND json_extract(message.payload_json, '$.scheduledTaskId') = ?2",
        )?
        .query_map([thread_id, task_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(if held.iter().any(|held| *held) {
        Some(true)
    } else if held.is_empty() {
        None
    } else {
        Some(false)
    })
}

/// `saveTask`: run transitions own the run-state columns, so a save does not overwrite them,
/// and it checks the row still exists in the write so an edit cannot undo a concurrent delete.
/// Whether a row was written.
fn save_task(
    transaction: &Transaction<'_>,
    task: &Task,
    require_existing: bool,
    kept_schedule: Option<&str>,
    unbound_thread_id: Option<&str>,
) -> rusqlite::Result<bool> {
    let written = transaction
        .prepare_cached(
            "INSERT INTO scheduled_tasks ( \
               task_id, title, prompt, enabled, schedule_json, project_id, thread_id, thread_mode, \
               workspace_strategy_json, model_selection_json, runtime_mode, interaction_mode, \
               created_by, creation_source, created_at, updated_at, next_run_at, last_run_at, \
               last_run_status, last_run_error, run_count, webhook_token, webhook_secret) \
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
               ?18, ?19, ?20, ?21, NULL, NULL \
             WHERE ?22 = 1 OR EXISTS (SELECT 1 FROM scheduled_tasks WHERE task_id = ?1) \
             ON CONFLICT (task_id) DO UPDATE SET \
               title = excluded.title, prompt = excluded.prompt, enabled = excluded.enabled, \
               schedule_json = excluded.schedule_json, project_id = excluded.project_id, \
               thread_id = CASE \
                 WHEN excluded.thread_mode = 'new_thread' THEN NULL \
                 WHEN excluded.project_id != scheduled_tasks.project_id THEN excluded.thread_id \
                 ELSE COALESCE(excluded.thread_id, NULLIF(scheduled_tasks.thread_id, ?23)) \
               END, \
               thread_mode = excluded.thread_mode, \
               workspace_strategy_json = excluded.workspace_strategy_json, \
               model_selection_json = excluded.model_selection_json, \
               runtime_mode = excluded.runtime_mode, interaction_mode = excluded.interaction_mode, \
               updated_at = excluded.updated_at, \
               next_run_at = CASE \
                 WHEN ?24 = 1 AND scheduled_tasks.schedule_json IN (excluded.schedule_json, ?25) \
                   AND scheduled_tasks.enabled = excluded.enabled \
                 THEN scheduled_tasks.next_run_at ELSE excluded.next_run_at END, \
               webhook_token = NULL, \
               webhook_secret = excluded.webhook_secret \
             RETURNING task_id",
        )?
        .query_map(
            params![
                task.id,
                task.title,
                task.prompt,
                i64::from(task.enabled),
                task.schedule.to_string(),
                task.project_id,
                task.thread_id,
                task.thread_mode,
                task.workspace_strategy.to_string(),
                task.model_selection.to_string(),
                task.runtime_mode,
                task.interaction_mode,
                task.created_by,
                task.creation_source,
                task.created_at,
                task.updated_at,
                task.next_run_at,
                task.last_run_at,
                task.last_run_status,
                task.last_run_error,
                task.run_count,
                i64::from(!require_existing),
                unbound_thread_id,
                i64::from(kept_schedule.is_some()),
                kept_schedule,
            ],
            |_| Ok(()),
        )?
        .count();
    Ok(written > 0)
}

/// Runs `work` off the async threads and answers with what it returns.
async fn blocking<F>(work: F) -> Answer
where
    F: FnOnce() -> Result<Value, TaskError> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(value)) => Answer::Exit(Ok(value)),
        Ok(Err(error)) => Answer::Exit(Err(error.to_json())),
        Err(error) => Answer::Defect(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_duplicate_run_cannot_take_or_release_another_runs_slot() {
        let active = Mutex::new(HashSet::new());
        let first = RunReservation::take(&active, "first").unwrap();
        let second = RunReservation::take(&active, "second").unwrap();
        assert!(RunReservation::take(&active, "first").is_none());
        drop(second);
        assert!(RunReservation::take(&active, "first").is_none());
        drop(first);
        assert!(RunReservation::take(&active, "first").is_some());
    }

    fn task_input(fields: Value) -> Value {
        let mut input = json!({
            "commandId": "c-task",
            "title": " Daily summary ",
            "prompt": "Summarize the day",
            "enabled": true,
            "schedule": { "type": "interval", "everyMs": 3_600_000 },
            "projectId": "p",
            "workspaceStrategy": { "type": "root" },
            "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
            "runtimeMode": "full-access",
            "interactionMode": "default",
        });
        for (key, value) in fields.as_object().unwrap() {
            input[key] = value.clone();
        }
        input
    }
    #[test]
    fn a_task_without_a_mode_continues_a_thread_it_is_given() {
        let input = Upsert::decode(&task_input(json!({ "threadId": "t" }))).unwrap();
        assert_eq!(resolve_thread_mode(&input, None), "continue");
        let input = Upsert::decode(&task_input(json!({}))).unwrap();
        assert_eq!(resolve_thread_mode(&input, None), "new_thread");
        let input = Upsert::decode(&task_input(json!({ "threadMode": "fresh_session" }))).unwrap();
        assert_eq!(resolve_thread_mode(&input, None), "fresh_session");
    }
}
