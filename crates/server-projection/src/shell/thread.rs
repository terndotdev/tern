//! A shell row turned into the thread shell upstream sends: `shellThreadStateFromRow`,
//! `visibleItemCountForShell` and `shellFromState` in `orchestration-v2/ProjectionStore.ts`.
//!
//! Values Rust sends are checked as the schemas check them, and a row whose value the schema
//! would refuse is refused (`Unported`); fields a shell leaves out are trusted as upstream's own
//! encoder wrote them under the pinned ledger.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use serde_json::{Map, Value, json};

use super::rows::{Cell, ThreadRow};
use super::schemas::{
    DELEGATED_FROM, FORKED_FROM, LAST_TITLE_REGENERATION, LIMIT_RECOVERY, LINEAGE, LINK_ORIGIN,
    LINKED_PULL_REQUEST, MODEL_SELECTION, PENDING_BACKGROUND_TASK, PROVIDER_GOAL,
    PULL_REQUEST_LINK, RUNTIME_REQUEST, THREAD_ISSUE_LINK, TITLE_REGENERATION, TOOL_OVERRIDES,
    WORKFLOW_ORIGIN, decode_pending_task, opens, tags,
};
use tern_server_wire::schema::{Kind, TRIMMED, encode, js_trim};

/// Why a row is not answered in Rust.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unported {
    /// A value the schema would refuse, or text serde would print otherwise.
    Invalid,
    /// A shell field Rust does not port yet.
    Field(&'static str),
}

type Read<T> = Result<T, Unported>;

/// Logs the field a read refused, so the row's refusal that follows names it.
pub(crate) fn field_read<T>(field: &str, read: Read<T>) -> Read<T> {
    if let Err(why) = &read {
        tracing::debug!(field, ?why, "shell field not read");
    }
    read
}

/// A run of a fork's source thread (`ShellRun`).
#[derive(Debug, Clone)]
pub struct Run {
    pub ordinal: i64,
    pub rolled_back_at: Option<Timestamp>,
}

/// A provider thread, as much of it as the shell reads.
#[derive(Debug, Clone)]
pub struct ProviderThread {
    pub id: String,
    pub provider_instance_id: Value,
    pub app_thread_id: Option<String>,
    pub owner_node_id: Option<String>,
    pub created_at: Timestamp,
    pub goal: Value,
    /// `pendingBackgroundTasks`, decoded.
    pub pending_tasks: Vec<Map<String, Value>>,
}

impl ProviderThread {
    /// Reads `OrchestrationV2ProviderThreadJson`, keyed by the row's thread id or the payload's;
    /// `None` when it names neither, which upstream skips.
    pub fn read(thread_id: &str, payload: &str) -> Read<Option<(String, Self)>> {
        let value = exact_json(payload)?;
        let object = value.as_object().ok_or(Unported::Invalid)?;
        let get = |key| object.get(key).ok_or(Unported::Invalid);
        let nullable_id = |key| match get(key)? {
            Value::Null => Ok(None),
            id => Ok(Some(string(encode(&TRIMMED, id))?)),
        };
        let app_thread_id = nullable_id("appThreadId")?;
        let thread = Self {
            id: string(encode(&TRIMMED, get("id")?))?,
            provider_instance_id: valid(encode(&Kind::Slug, get("providerInstanceId")?))?,
            owner_node_id: nullable_id("ownerNodeId")?,
            created_at: time(get("createdAt")?)?,
            goal: match object.get("goal") {
                None | Some(Value::Null) => Value::Null,
                Some(goal) => valid(encode(&PROVIDER_GOAL, goal))?,
            },
            pending_tasks: match object.get("pendingBackgroundTasks") {
                None => Vec::new(),
                Some(Value::Array(tasks)) => field_read(
                    "pendingBackgroundTasks",
                    tasks
                        .iter()
                        .map(|task| match decode_pending_task(task) {
                            Some(Value::Object(task)) => Ok(task),
                            _ => Err(Unported::Invalid),
                        })
                        .collect(),
                )?,
                Some(_) => return Err(Unported::Invalid),
            },
            app_thread_id,
        };
        let key = if thread_id.is_empty() {
            match thread.app_thread_id.clone() {
                Some(key) => key,
                None => return Ok(None),
            }
        } else {
            thread_id.to_owned()
        };
        Ok(Some((key, thread)))
    }
}

/// A turn item `selectShellPendingTurnItemRows` found, as much of it as
/// `derivePendingBackgroundWork` and `deriveBlockedOnThreadWait` read. Its payload is trusted as
/// upstream's encoder wrote it; the values a shell sends from it are checked as the wire checks
/// them.
#[derive(Debug, Clone)]
pub struct PendingItem {
    id: String,
    kind: String,
    status: String,
    title: Option<String>,
    run_id: Option<String>,
    native_id: Option<String>,
    input: Value,
    monitor: bool,
    prompt: Option<String>,
    child_thread_id: Option<Value>,
    tool_name: Option<String>,
    origin: Option<String>,
    owning_provider_instance_id: Option<String>,
}

impl PendingItem {
    pub fn read(payload: &str, owning_provider_instance_id: Option<String>) -> Read<Self> {
        let item: Value = serde_json::from_str(payload).map_err(|_| Unported::Invalid)?;
        let item = item.as_object().ok_or(Unported::Invalid)?;
        let text = |key| item.get(key).and_then(Value::as_str).map(str::to_owned);
        let required = |key| text(key).ok_or(Unported::Invalid);
        Ok(Self {
            id: required("id")?,
            kind: required("type")?,
            status: required("status")?,
            title: text("title"),
            run_id: text("runId"),
            native_id: item
                .get("nativeItemRef")
                .and_then(|reference| reference.get("nativeId"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
            input: item.get("input").cloned().unwrap_or(Value::Null),
            monitor: item.get("monitor") == Some(&Value::Bool(true)),
            prompt: text("prompt"),
            child_thread_id: item
                .get("childThreadId")
                .filter(|id| !id.is_null())
                .cloned(),
            tool_name: text("toolName"),
            origin: text("origin"),
            owning_provider_instance_id,
        })
    }

    /// `isOrchestrationV2WorkActive`.
    fn active(&self) -> bool {
        matches!(self.status.as_str(), "pending" | "running" | "waiting")
    }

    /// `pendingBackgroundTurnItems`, whose rolled-back runs the query already left out.
    fn background(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "command_execution" | "dynamic_tool" | "subagent"
        ) && self.active()
            && !(self.kind == "dynamic_tool"
                && self.input.get("persistent") == Some(&Value::Bool(true)))
    }

    /// `nativeTaskIdFromTurnItem`.
    fn task_id(&self) -> String {
        self.native_id.clone().unwrap_or_else(|| self.id.clone())
    }

    /// `descriptionFromTurnItem`.
    fn description(&self) -> Option<String> {
        let trimmed = |text: &Option<String>| {
            text.as_deref()
                .map(js_trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        if let Some(title) = trimmed(&self.title) {
            return Some(title);
        }
        match self.kind.as_str() {
            "command_execution" => self
                .input
                .as_str()
                .map(js_trim)
                .filter(|command| !command.is_empty())
                .map(str::to_owned),
            "dynamic_tool" => trimmed(&self.tool_name),
            "subagent" => trimmed(&self.prompt),
            _ => None,
        }
    }

    /// `pendingTaskFromTurnItem`.
    fn task(&self, task_id: String) -> Map<String, Value> {
        let mut task = Map::new();
        task.insert("taskId".to_owned(), Value::String(task_id));
        if let Some(description) = self.description() {
            task.insert("description".to_owned(), Value::String(description));
        }
        let kind = match self.kind.as_str() {
            "subagent" => "subagent",
            "command_execution" if self.monitor => "monitor",
            "command_execution" => "command",
            _ => "background_task",
        };
        task.insert("kind".to_owned(), json!(kind));
        if kind == "subagent" {
            if let Some(instance) = &self.owning_provider_instance_id {
                task.insert("providerInstanceId".to_owned(), json!(instance));
            }
            if let Some(child) = &self.child_thread_id {
                task.insert("childThreadId".to_owned(), child.clone());
            }
        }
        task
    }
}

/// What the reads beside the thread rows found, by thread.
#[derive(Debug, Default)]
pub struct Context {
    pub runs: HashMap<String, HashMap<String, Run>>,
    pub run_item_counts: HashMap<String, Vec<(String, i64)>>,
    pub item_counts: HashMap<String, (i64, i64)>,
    pub provider_threads: HashMap<String, Vec<ProviderThread>>,
    /// The rows of `selectShellPendingTurnItemRows`, by thread.
    pub pending: HashMap<String, Vec<PendingItem>>,
}

/// `ShellThreadState`: the shell's fields in order, with `visibleItemCount` still to come, and
/// what `visibleItemCountForShell` reads.
#[derive(Debug, Clone)]
pub struct State {
    pub id: String,
    pub archived: bool,
    before_visible: Map<String, Value>,
    after_visible: Map<String, Value>,
    item_count: i64,
    runless_item_count: i64,
    created_at: Timestamp,
    v1_import: bool,
    /// `inheritedRunFork`: the source thread and run of a run fork that is not a side chat.
    run_fork: Option<(String, String)>,
    runs: HashMap<String, Run>,
    inherited_run_ids: Option<HashSet<String>>,
    item_count_by_run: Vec<(String, i64)>,
}

/// The stored text as a value, when serde writes it back to the same text: then every number
/// and string copied from it prints as `JSON.stringify` printed it.
pub fn exact_json(text: &str) -> Read<Value> {
    let value: Value = serde_json::from_str(text).map_err(|_| Unported::Invalid)?;
    if serde_json::to_string(&value).ok().as_deref() != Some(text) {
        return Err(Unported::Invalid);
    }
    Ok(value)
}

fn valid(value: Option<Value>) -> Read<Value> {
    value.ok_or(Unported::Invalid)
}

fn string(value: Option<Value>) -> Read<String> {
    match value {
        Some(Value::String(text)) => Ok(text),
        _ => Err(Unported::Invalid),
    }
}

/// A time a schema reads with `DateTimeUtcFromString` and writes with `toISOString`. Only text
/// already in that form passes, so it goes out unchanged.
fn time(value: &Value) -> Read<Timestamp> {
    let text = value.as_str().ok_or(Unported::Invalid)?;
    let time: Timestamp = text.parse().map_err(|_| Unported::Invalid)?;
    (iso(time) == text).then_some(time).ok_or(Unported::Invalid)
}

pub fn iso(time: Timestamp) -> String {
    time.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// A column upstream reads with `DateTime.makeUnsafe`, or `null`.
fn column_time(cell: &Cell) -> Read<Value> {
    match cell {
        Cell::Null => Ok(Value::Null),
        Cell::Text(text) => {
            let value = Value::String(text.clone());
            time(&value)?;
            Ok(value)
        }
        _ => Err(Unported::Invalid),
    }
}

fn column_text(cell: &Cell) -> Read<Option<&str>> {
    cell.text().ok_or(Unported::Invalid)
}

/// `OrchestrationV2ProviderFailure`, as much as `threadErrorSummary` reads.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Failure {
    pub(crate) class: Value,
    pub(crate) message: String,
    pub(crate) code: Value,
    pub(crate) reset_at: Value,
}

/// The `failure` of a stored error item, `None` for another item type.
pub(crate) fn failure(payload: &str) -> Read<Option<Failure>> {
    let item = exact_json(payload)?;
    let item = item.as_object().ok_or(Unported::Invalid)?;
    if item.get("type").and_then(Value::as_str) != Some("error") {
        return Ok(None);
    }
    if item.get("status").and_then(Value::as_str) == Some("failed")
        && item.get("failure").is_none_or(Value::is_null)
    {
        return Ok(Some(Failure {
            class: "unknown".into(),
            message: tern_server_wire::MISSING_TURN_FAILURE_MESSAGE.to_owned(),
            code: Value::Null,
            reset_at: Value::Null,
        }));
    }
    let failure = item
        .get("failure")
        .and_then(Value::as_object)
        .ok_or(Unported::Invalid)?;
    let get = |key| failure.get(key).ok_or(Unported::Invalid);
    Ok(Some(Failure {
        class: valid(encode(
            &Kind::Literal(&[
                "usage_limit",
                "provider_error",
                "transport_error",
                "permission_error",
                "validation_error",
                "unknown",
            ]),
            get("class")?,
        ))?,
        message: string(encode(&Kind::Trimmed { max: Some(4096) }, get("message")?))?,
        code: match get("code")? {
            Value::Null => Value::Null,
            code => valid(encode(&Kind::Trimmed { max: Some(128) }, code))?,
        },
        reset_at: match failure.get("resetAt") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::String(text)) => Value::String(text.clone()),
            Some(_) => return Err(Unported::Invalid),
        },
    }))
}

/// `threadErrorSummary` (`packages/shared/src/orchestrationV2ThreadError.ts`): `lastError`,
/// `lastErrorClass`, `lastErrorCode`, `usageLimitResetAt`.
pub(crate) fn error_summary(failure: Option<&Failure>, session_error: Option<&str>) -> [Value; 4] {
    let current = match session_error {
        Some(error) if Some(error) != failure.map(|failure| failure.message.as_str()) => None,
        _ => failure,
    };
    let reset_at = current
        .filter(|failure| failure.class == "usage_limit")
        .map_or(Value::Null, |failure| failure.reset_at.clone());
    let last_error = session_error
        .map(str::to_owned)
        .or_else(|| failure.map(|failure| failure.message.clone()))
        .map_or(Value::Null, Value::String);
    [
        last_error,
        current.map_or(Value::Null, |failure| failure.class.clone()),
        current.map_or(Value::Null, |failure| failure.code.clone()),
        reset_at,
    ]
}

/// `shellStatusFromStoredRunStatus`.
fn shell_status(status: Option<&str>) -> &str {
    match status {
        None => "idle",
        Some(
            status @ ("preparing" | "queued" | "starting" | "running" | "waiting" | "completed"
            | "interrupted" | "failed" | "cancelled" | "rolled_back"),
        ) => status,
        Some(_) => "failed",
    }
}

/// `pullRequestWatchTasks` (`packages/shared/src/orchestrationV2PendingBackgroundWork.ts`).
fn pull_request_watch_tasks(pull_requests: &[Value]) -> Read<Vec<Value>> {
    let mut tasks = Vec::new();
    for link in pull_requests {
        let Some(watch) = link.get("watch") else {
            continue;
        };
        if link["source"] == "stack-dismissed" {
            continue;
        }
        let (host, repository) = (
            link["host"].as_str().ok_or(Unported::Invalid)?,
            link["repository"].as_str().ok_or(Unported::Invalid)?,
        );
        // JavaScript lowers some non-ASCII letters otherwise than Rust does.
        if !host.is_ascii() || !repository.is_ascii() {
            return Err(Unported::Invalid);
        }
        let number = &link["number"];
        let mut task = Map::new();
        task.insert(
            "taskId".to_owned(),
            json!(format!(
                "pull-request-watch:{}/{}#{number}",
                host.to_ascii_lowercase(),
                repository.to_ascii_lowercase()
            )),
        );
        task.insert(
            "description".to_owned(),
            json!(format!("Watching pull request #{number}")),
        );
        let holds_nothing = watch.get("checksPending") == Some(&Value::Bool(false))
            && watch.get("until").and_then(Value::as_str) != Some("merged")
            && link["snapshot"].get("state").and_then(Value::as_str) != Some("merged");
        // `OrchestrationV2PendingBackgroundTask` writes `awaited` before `kind`.
        if !holds_nothing {
            task.insert("awaited".to_owned(), Value::Bool(true));
        }
        task.insert("kind".to_owned(), json!("monitor"));
        tasks.push(Value::Object(task));
    }
    Ok(tasks)
}

/// `derivePendingBackgroundWork` (`packages/shared/src/orchestrationV2PendingBackgroundWork.ts`),
/// given the presented run's status when it has one, encoded for the wire.
fn pending_background_work(
    has_active_run: bool,
    latest_run_status: Option<&str>,
    provider_threads: &[ProviderThread],
    items: &[PendingItem],
    active_provider_thread_id: Option<&str>,
    pull_requests: &[Value],
) -> Read<Vec<Value>> {
    if has_active_run {
        return Ok(Vec::new());
    }
    let Some(status) = latest_run_status else {
        return pull_request_watch_tasks(pull_requests);
    };
    if !matches!(
        status,
        "cancelled" | "completed" | "failed" | "interrupted" | "waiting"
    ) {
        return Ok(Vec::new());
    }
    // A `Map` by task id: a later `set` of a known id keeps its place.
    let mut tasks: Vec<Map<String, Value>> = Vec::new();
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let task_id = |task: &Map<String, Value>| {
        task.get("taskId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_default()
    };
    for provider_thread in provider_threads
        .iter()
        .filter(|thread| active_provider_thread_id.is_none_or(|active| thread.id == active))
    {
        for task in &provider_thread.pending_tasks {
            let id = task_id(task);
            if id.is_empty() || by_id.contains_key(&id) {
                continue;
            }
            let mut named = task.clone();
            let description = named.remove("description");
            if task.get("kind") == Some(&json!("subagent")) {
                named.insert(
                    "providerInstanceId".to_owned(),
                    provider_thread.provider_instance_id.clone(),
                );
            }
            if let Some(Value::String(description)) = description {
                let description = js_trim(&description);
                if !description.is_empty() {
                    named.insert("description".to_owned(), json!(description));
                }
            }
            by_id.insert(id, tasks.len());
            tasks.push(named);
        }
    }
    for item in items.iter().filter(|item| item.background()) {
        let id = item.task_id();
        if by_id.contains_key(&id) {
            continue;
        }
        by_id.insert(id.clone(), tasks.len());
        tasks.push(item.task(id));
    }
    for task in pull_request_watch_tasks(pull_requests)? {
        let Value::Object(task) = task else {
            return Err(Unported::Invalid);
        };
        let id = task_id(&task);
        match by_id.get(&id) {
            Some(&index) => tasks[index] = task,
            None => {
                by_id.insert(id, tasks.len());
                tasks.push(task);
            }
        }
    }
    // Follow-up tasks can share a child thread; the pending list counts agents, not messages.
    let mut children: HashSet<String> = HashSet::new();
    tasks
        .into_iter()
        .filter(|task| match task.get("childThreadId") {
            Some(child) if task.get("kind") == Some(&json!("subagent")) && !child.is_null() => {
                children.insert(child.to_string())
            }
            _ => true,
        })
        .map(|task| valid(encode(&PENDING_BACKGROUND_TASK, &Value::Object(task))))
        .collect()
}

/// `deriveBlockedOnThreadWait`: the running run waits only on tern thread waits.
fn blocked_on_thread_wait(active_running_run: Option<&str>, items: &[PendingItem]) -> bool {
    let Some(run_id) = active_running_run else {
        return false;
    };
    let mut has_wait = false;
    for item in items {
        let executes = matches!(
            item.kind.as_str(),
            "command_execution"
                | "dynamic_tool"
                | "subagent"
                | "file_change"
                | "file_search"
                | "web_search"
                | "compaction"
        );
        if item.run_id.as_deref() != Some(run_id)
            || !executes
            || !matches!(item.status.as_str(), "running" | "waiting")
            || (item.kind == "subagent" && item.origin.as_deref() == Some("app_owned"))
        {
            continue;
        }
        if item.kind != "dynamic_tool" {
            return false;
        }
        let tool = item
            .tool_name
            .as_deref()
            .and_then(super::tools::tern_tool_id);
        let waits = match tool {
            Some("tern_thread_wait") => true,
            Some("delegate_task") => item.input.get("mode") == Some(&json!("wait")),
            _ => false,
        };
        if !waits {
            return false;
        }
        has_wait = true;
    }
    has_wait
}

/// `pendingRuntimeRequestSummary`.
fn request_summary(request: &Value) -> Value {
    json!({
        "id": request["id"],
        "kind": request["kind"],
        "createdAt": request["createdAt"],
        "blocking": request["responseCapability"]["type"] != "message",
    })
}

/// A waiting secret or link card, as much of the stored item as the shell reads.
struct Card {
    id: String,
    link: bool,
    node: bool,
    asked_at: Timestamp,
    updated_at: Timestamp,
}

fn card(payload: &str) -> Read<Card> {
    let item = exact_json(payload)?;
    let item = item.as_object().ok_or(Unported::Invalid)?;
    let link = match item.get("type").and_then(Value::as_str) {
        Some("secret_request") => false,
        Some("link_request") => true,
        _ => return Err(Unported::Invalid),
    };
    let updated_at = time(item.get("updatedAt").ok_or(Unported::Invalid)?)?;
    let asked_at = match item.get("startedAt") {
        Some(Value::Null) => updated_at,
        Some(started) => time(started)?,
        None => return Err(Unported::Invalid),
    };
    Ok(Card {
        id: string(encode(&TRIMMED, item.get("id").ok_or(Unported::Invalid)?))?,
        link,
        node: match item.get("nodeId") {
            Some(Value::Null) => false,
            Some(node) => {
                string(encode(&TRIMMED, node))?;
                true
            }
            None => return Err(Unported::Invalid),
        },
        asked_at,
        updated_at,
    })
}

/// The shell's `pendingRuntimeRequest`: the row's pending request, or a waiting secret or link
/// card asked since a pending question (`shellThreadStateFromRow`).
fn pending_request(row: &ThreadRow) -> Read<Value> {
    let authored_at = match column_time(&row.latest_user_authored_message_at)? {
        Value::String(text) => Some(time(&Value::String(text))?),
        _ => None,
    };
    let mut cards = Vec::new();
    for cell in [
        &row.pending_secret_request_payload_json,
        &row.pending_link_request_payload_json,
    ] {
        if let Some(payload) = column_text(cell)? {
            let card = card(payload)?;
            // `linkCardStillAsks`: the user wrote in the thread since the agent asked.
            if !card.link || authored_at.is_none_or(|at| at <= card.asked_at) {
                cards.push(card);
            }
        }
    }
    let request = match column_text(&row.pending_request_payload_json)? {
        None => None,
        Some(payload) => Some(request_summary(&valid(encode(
            &RUNTIME_REQUEST,
            &exact_json(payload)?,
        ))?)),
    };
    let asks_user = request
        .as_ref()
        .is_none_or(|request| request["kind"] == "user_input");
    // A stable sort, newest first: the secret card wins a tie.
    cards.sort_by_key(|card| std::cmp::Reverse(card.updated_at));
    let card = cards
        .into_iter()
        .next()
        .filter(|card| asks_user && card.node);
    if let Some(card) = card {
        let asked = Value::String(iso(card.asked_at));
        let later = match &request {
            None => true,
            Some(request) => {
                time(&request["createdAt"])?.as_millisecond() <= card.asked_at.as_millisecond()
            }
        };
        if later {
            return Ok(json!({
                "id": card.id,
                "kind": "user_input",
                "createdAt": asked,
                "blocking": true,
                "userOnly": true,
            }));
        }
    }
    Ok(request.unwrap_or(Value::Null))
}

/// `providerInstanceHistoryForShell`.
fn provider_instance_history(thread_id: &str, threads: &[ProviderThread]) -> Read<Vec<Value>> {
    let mut own: Vec<&ProviderThread> = threads
        .iter()
        .filter(|thread| {
            thread.app_thread_id.as_deref() == Some(thread_id) && thread.owner_node_id.is_none()
        })
        .collect();
    own.sort_by(|left, right| {
        left.created_at
            .as_millisecond()
            .cmp(&right.created_at.as_millisecond())
            .then_with(|| left.id.cmp(&right.id))
    });
    // Ties fall to `localeCompare`, whose order Rust does not port; it matters only when the
    // tied threads ran different instances.
    for pair in own.windows(2) {
        if pair[0].created_at.as_millisecond() == pair[1].created_at.as_millisecond()
            && pair[0].provider_instance_id != pair[1].provider_instance_id
        {
            return Err(Unported::Field("providerInstanceHistory"));
        }
    }
    let mut history: Vec<Value> = Vec::new();
    for thread in own {
        if !history.contains(&thread.provider_instance_id) {
            history.push(thread.provider_instance_id.clone());
        }
    }
    Ok(history)
}

/// `shellThreadStateFromRow`.
pub fn state(row: &ThreadRow, context: &Context) -> Read<State> {
    let payload = field_read("payload_json", exact_json(&row.payload_json))?;
    let thread = payload.as_object().ok_or(Unported::Invalid)?;
    let get = |key| field_read(key, thread.get(key).ok_or(Unported::Invalid));
    let field = |key, kind: &Kind| field_read(key, valid(encode(kind, get(key)?)));
    let nullable = |key, kind: &Kind| {
        field_read(
            key,
            match get(key)? {
                Value::Null => Ok(Value::Null),
                value => valid(encode(kind, value)),
            },
        )
    };
    // `Schema.optional(Schema.NullOr(…))` read with `?? null`, and the decoding defaults of
    // `settledOverride`, `settledAt` and `lastVisitedAt`.
    let or_null = |key, kind: &Kind| {
        field_read(
            key,
            match thread.get(key) {
                None | Some(Value::Null) => Ok(Value::Null),
                Some(value) => valid(encode(kind, value)),
            },
        )
    };
    // `Schema.optional` structs: a stored `null` fails upstream's decoding as it does here.
    let origin = |key, kind: &Kind| match thread.get(key) {
        None => Ok(None),
        Some(value) => field_read(key, valid(encode(kind, value))).map(Some),
    };
    let link_origin = origin("linkOrigin", &LINK_ORIGIN)?;
    let delegated_from = origin("delegatedFrom", &DELEGATED_FROM)?;
    let workflow_run = origin("workflowRun", &WORKFLOW_ORIGIN)?;
    let issues = match thread.get("issues") {
        None => None,
        Some(issues) => Some(field_read(
            "issues",
            valid(encode(&Kind::Array(&THREAD_ISSUE_LINK), issues)),
        )?),
    };

    let id = field_read("id", string(encode(&TRIMMED, get("id")?)))?;
    let lineage = field("lineage", &LINEAGE)?;
    let forked_from = nullable("forkedFrom", &FORKED_FROM)?;
    let created_at = field_read("createdAt", time(get("createdAt")?))?;
    let updated_at = field_read("updatedAt", time(get("updatedAt")?))?;
    let archived_at = nullable("archivedAt", &Kind::DateTime)?;
    let history_origin = match thread.get("historyOrigin") {
        None => None,
        Some(origin) => Some(field_read(
            "historyOrigin",
            valid(encode(&Kind::Literal(&["native", "v1_import"]), origin)),
        )?),
    };
    let active_provider_thread_id = nullable("activeProviderThreadId", &TRIMMED)?;
    let pull_requests = match thread.get("pullRequests") {
        None => None,
        Some(links) => Some(field_read(
            "pullRequests",
            valid(encode(&Kind::Array(&PULL_REQUEST_LINK), links)),
        )?),
    };
    let linked_pull_request = match thread.get("linkedPullRequest") {
        None => None,
        Some(Value::Null) => Some(Value::Null),
        Some(link) => Some(field_read(
            "linkedPullRequest",
            valid(encode(&LINKED_PULL_REQUEST, link)),
        )?),
    };
    let branch_pull_request = match thread.get("branchPullRequest") {
        None => None,
        Some(Value::Null) => Some(Value::Null),
        Some(link) => Some(field_read(
            "branchPullRequest",
            valid(encode(&LINKED_PULL_REQUEST, link)),
        )?),
    };
    let pending_guest_messages = match thread.get("guestShare") {
        None | Some(Value::Null) => 0,
        Some(share) => field_read(
            "guestShare",
            share
                .get("messages")
                .and_then(Value::as_array)
                .ok_or(Unported::Invalid),
        )?
        .iter()
        .filter(|message| message.get("status") == Some(&json!("pending")))
        .count(),
    };

    // The latest run, or the failed run that blocks the queue on a usage limit.
    let session_error = field_read("lastError", column_text(&row.last_error))?;
    let mut terminal_failure = match column_text(&row.terminal_failure_payload_json)? {
        None => None,
        Some(payload) => field_read("terminalFailure", failure(payload))?,
    };
    let mut latest_run_id = column_text(&row.latest_run_id)?.map(str::to_owned);
    let mut latest_run_status = shell_status(column_text(&row.latest_run_status)?).to_owned();
    let mut latest_run_requested_at = field_read(
        "latestRunRequestedAt",
        column_time(&row.latest_run_requested_at),
    )?;
    let mut latest_run_started_at = field_read(
        "latestRunStartedAt",
        column_time(&row.latest_run_started_at),
    )?;
    let mut latest_run_completed_at = field_read(
        "latestRunCompletedAt",
        column_time(&row.latest_run_completed_at),
    )?;
    let mut latest_run_stop_requested = row.latest_run_stop_requested.is_one();
    let mut latest_run_background_wake = row.latest_run_background_wake.is_one();
    if let (Some(blocking_run_id), Some(payload)) = (
        column_text(&row.blocking_run_id)?,
        column_text(&row.blocking_failure_payload_json)?,
    ) {
        // Upstream reads this one leniently: an unreadable item blocks nothing.
        let blocking = failure(payload).ok().flatten();
        let [_, class, _, _] = error_summary(blocking.as_ref(), session_error);
        if class == "usage_limit" && blocking.is_some() {
            terminal_failure = blocking;
            latest_run_id = Some(blocking_run_id.to_owned());
            latest_run_stop_requested = row.blocking_run_stop_requested.is_one();
            latest_run_background_wake = row.blocking_run_background_wake.is_one();
            "failed".clone_into(&mut latest_run_status);
            latest_run_requested_at = field_read(
                "blockingRunRequestedAt",
                column_time(&row.blocking_run_requested_at),
            )?;
            latest_run_started_at = field_read(
                "blockingRunStartedAt",
                column_time(&row.blocking_run_started_at),
            )?;
            latest_run_completed_at = field_read(
                "blockingRunCompletedAt",
                column_time(&row.blocking_run_completed_at),
            )?;
        }
    }
    let [
        last_error,
        last_error_class,
        last_error_code,
        usage_limit_reset_at,
    ] = error_summary(terminal_failure.as_ref(), session_error);

    let provider_threads = context
        .provider_threads
        .get(&id)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let has_active_run = row.active_run_id != Cell::Null;
    let latest_run = latest_run_id
        .as_ref()
        .filter(|_| latest_run_status != "idle");
    let pending_items = context
        .pending
        .get(&id)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let links = thread
        .get("pullRequests")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let pending_background_tasks = field_read(
        "pendingBackgroundTasks",
        pending_background_work(
            has_active_run,
            latest_run.map(|_| latest_run_status.as_str()),
            provider_threads,
            pending_items,
            active_provider_thread_id.as_str(),
            links,
        ),
    )?;
    let active_running_run = column_text(&row.active_run_id)?
        .filter(|_| row.active_run_status.text() == Some(Some("running")));
    let blocked_on_thread_wait = blocked_on_thread_wait(active_running_run, pending_items);
    let history = provider_instance_history(&id, provider_threads)?;
    let goal = match &active_provider_thread_id {
        Value::String(active) => provider_threads
            .iter()
            .find(|thread| thread.id == *active)
            .map_or(Value::Null, |thread| thread.goal.clone()),
        _ => Value::Null,
    };
    let (item_count, runless_item_count) =
        context.item_counts.get(&id).copied().unwrap_or_default();
    let pending_runtime_request = field_read("pendingRuntimeRequest", pending_request(row))?;

    let mut before = Map::new();
    let mut put = |key: &str, value: Value| {
        before.insert(key.to_owned(), value);
    };
    put(
        "createdBy",
        field("createdBy", &Kind::Literal(&["user", "agent", "system"]))?,
    );
    put(
        "creationSource",
        field(
            "creationSource",
            &Kind::Literal(&["web", "mobile", "mcp", "provider", "server"]),
        )?,
    );
    put("id", Value::String(id.clone()));
    put("projectId", field("projectId", &TRIMMED)?);
    put("title", field("title", &TRIMMED)?);
    put(
        "providerInstanceId",
        field("providerInstanceId", &Kind::Slug)?,
    );
    put("modelSelection", field("modelSelection", &MODEL_SELECTION)?);
    put(
        "runtimeMode",
        field(
            "runtimeMode",
            &Kind::Literal(&[
                "approval-required",
                "auto-accept-edits",
                "auto",
                "full-access",
            ]),
        )?,
    );
    put(
        "interactionMode",
        field("interactionMode", &Kind::Literal(&["default", "plan"]))?,
    );
    put("branch", nullable("branch", &Kind::GitRef)?);
    put("worktreePath", nullable("worktreePath", &TRIMMED)?);
    if let Some(link) = linked_pull_request {
        put("linkedPullRequest", link);
    }
    // `threadPullRequestsOf`: an older single link stands in for the list.
    let links = match (pull_requests, thread.get("linkedPullRequest")) {
        (Some(links), _) => links,
        (None, None | Some(Value::Null)) => json!([]),
        (None, Some(_)) => return Err(Unported::Field("pullRequests")),
    };
    put("pullRequests", links);
    if let Some(link) = branch_pull_request {
        put("branchPullRequest", link);
    }
    if let Some(issues) = issues {
        put("issues", issues);
    }
    put("lineage", lineage.clone());
    put("forkedFrom", forked_from.clone());
    put("activeProviderThreadId", active_provider_thread_id.clone());
    if let Some(origin) = &history_origin {
        put("historyOrigin", origin.clone());
    }
    for (key, value) in [
        ("linkOrigin", link_origin),
        ("delegatedFrom", delegated_from),
        ("workflowRun", workflow_run),
    ] {
        if let Some(value) = value {
            put(key, value);
        }
    }
    put(
        "latestRunId",
        latest_run_id.map_or(Value::Null, Value::String),
    );
    put("latestRunRequestedAt", latest_run_requested_at);
    put("latestRunStartedAt", latest_run_started_at);
    put("latestRunCompletedAt", latest_run_completed_at);
    put(
        "latestRunStopRequested",
        Value::Bool(latest_run_stop_requested),
    );
    put(
        "latestRunBackgroundWake",
        Value::Bool(latest_run_background_wake),
    );
    put(
        "activeRunId",
        column_text(&row.active_run_id)?.map_or(Value::Null, |id| json!(id)),
    );
    let activity_status = match column_text(&row.activity_run_status)? {
        Some(status @ ("preparing" | "starting" | "running" | "waiting")) => json!(status),
        _ => Value::Null,
    };
    put(
        "activityRunStartedAt",
        field_read(
            "activityRunStartedAt",
            column_time(&row.activity_run_started_at),
        )?,
    );
    put("activityRunStatus", activity_status);
    put("blockedOnThreadWait", Value::Bool(blocked_on_thread_wait));
    put("status", Value::String(latest_run_status));
    put("lastError", last_error);
    put("lastErrorClass", last_error_class);
    put("lastErrorCode", last_error_code);
    put("usageLimitResetAt", usage_limit_reset_at);
    put("pendingRuntimeRequest", pending_runtime_request);
    put("pendingGuestMessageCount", json!(pending_guest_messages));
    put("latestVisibleMessage", Value::Null);
    put(
        "latestUserMessageAt",
        field_read(
            "latestUserMessageAt",
            column_time(&row.latest_user_message_at),
        )?,
    );
    put(
        "latestUserAuthoredMessageAt",
        field_read(
            "latestUserAuthoredMessageAt",
            column_time(&row.latest_user_authored_message_at),
        )?,
    );
    put(
        "hasActionableProposedPlan",
        Value::Bool(row.has_actionable_proposed_plan.is_one()),
    );
    put(
        "pendingBackgroundTasks",
        Value::Array(pending_background_tasks),
    );
    put("providerInstanceHistory", Value::Array(history));
    put("goal", goal);
    put(
        "itemCount",
        valid(encode(&Kind::Int { min: Some(0) }, &json!(item_count)))?,
    );

    let mut after = Map::new();
    let mut put = |key: &str, value: Value| {
        after.insert(key.to_owned(), value);
    };
    put("createdAt", Value::String(iso(created_at)));
    put("updatedAt", Value::String(iso(updated_at)));
    put("archivedAt", archived_at.clone());
    put(
        "settledOverride",
        or_null("settledOverride", &Kind::Literal(&["settled", "active"]))?,
    );
    put("settledAt", or_null("settledAt", &Kind::DateTime)?);
    put("unsettledAt", or_null("unsettledAt", &Kind::DateTime)?);
    put("snoozedUntil", or_null("snoozedUntil", &Kind::DateTime)?);
    put("snoozedAt", or_null("snoozedAt", &Kind::DateTime)?);
    put("limitRecovery", or_null("limitRecovery", &LIMIT_RECOVERY)?);
    put("pinnedAt", or_null("pinnedAt", &Kind::DateTime)?);
    put(
        "autoSettleDisabledAt",
        or_null("autoSettleDisabledAt", &Kind::DateTime)?,
    );
    put("pinOrderKey", or_null("pinOrderKey", &TRIMMED)?);
    if thread.contains_key("activeOrderKey") {
        put("activeOrderKey", or_null("activeOrderKey", &TRIMMED)?);
    }
    if let Some(stored) = thread.get("tags") {
        let tags = tags(stored);
        if !tags.is_empty() {
            put("tags", Value::Array(tags));
        }
    }
    if let Some(overrides) = thread.get("toolOverrides") {
        put(
            "toolOverrides",
            field_read("toolOverrides", valid(encode(&TOOL_OVERRIDES, overrides)))?,
        );
    }
    put("lastVisitedAt", or_null("lastVisitedAt", &Kind::DateTime)?);
    put("opens", thread.get("opens").map_or(Value::Null, opens));
    put(
        "titleRegeneration",
        or_null("titleRegeneration", &TITLE_REGENERATION)?,
    );
    put(
        "lastTitleRegeneration",
        or_null("lastTitleRegeneration", &LAST_TITLE_REGENERATION)?,
    );
    put("deletedAt", nullable("deletedAt", &Kind::DateTime)?);

    let run_fork = match (&forked_from, lineage.get("sideChat")) {
        (Value::Object(fork), side_chat)
            if fork["type"] == "run" && side_chat != Some(&json!(true)) =>
        {
            Some((
                fork["threadId"]
                    .as_str()
                    .ok_or(Unported::Invalid)?
                    .to_owned(),
                fork["runId"].as_str().ok_or(Unported::Invalid)?.to_owned(),
            ))
        }
        _ => None,
    };
    let inherited_run_ids = match column_text(&row.fork_run_ids_json)? {
        None => None,
        Some(ids) => {
            let ids = field_read(
                "forkRunIds",
                exact_json(ids).and_then(|ids| valid(encode(&Kind::Array(&TRIMMED), &ids))),
            )?;
            Some(
                ids.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| id.as_str().map(str::to_owned))
                    .collect(),
            )
        }
    };

    Ok(State {
        archived: archived_at != Value::Null,
        before_visible: before,
        after_visible: after,
        item_count,
        runless_item_count,
        created_at,
        v1_import: history_origin == Some(json!("v1_import")),
        run_fork,
        runs: context
            .runs
            .get(&row.thread_id)
            .cloned()
            .unwrap_or_default(),
        inherited_run_ids,
        item_count_by_run: context
            .run_item_counts
            .get(&row.thread_id)
            .cloned()
            .unwrap_or_default(),
        id,
    })
}

/// `itemCountThroughRun`.
fn item_count_through_run(
    source: &State,
    run_id: &str,
    fork_created_at: Timestamp,
    inherited_run_ids: Option<&HashSet<String>>,
) -> i64 {
    let Some(run_ordinal) = source.runs.get(run_id).map(|run| run.ordinal) else {
        return 0;
    };
    let mut count = if source.v1_import {
        source.runless_item_count
    } else {
        0
    };
    for (item_run_id, item_count) in &source.item_count_by_run {
        let Some(item_run) = source.runs.get(item_run_id) else {
            continue;
        };
        let kept = match inherited_run_ids {
            Some(ids) => ids.contains(item_run_id),
            // `isRolledBackBeforeFork`.
            None => !item_run
                .rolled_back_at
                .is_some_and(|rolled_back| rolled_back < fork_created_at),
        };
        if item_run.ordinal <= run_ordinal && kept {
            count += item_count;
        }
    }
    count
}

/// `visibleItemCountForShell`: a run fork shows its source's items through the fork's run, a
/// fork marker, and its own.
pub fn visible_item_count(
    id: &str,
    states: &HashMap<String, State>,
    seen: &HashSet<String>,
) -> i64 {
    let Some(state) = states.get(id) else {
        return 0;
    };
    let Some((source_id, run_id)) = &state.run_fork else {
        return state.item_count;
    };
    if seen.contains(&state.id) {
        return state.item_count;
    }
    let Some(source) = states.get(source_id) else {
        return state.item_count;
    };
    let inherited_prefix = if source.run_fork.is_some() {
        let mut seen = seen.clone();
        seen.insert(state.id.clone());
        visible_item_count(&source.id, states, &seen) - source.item_count
    } else {
        0
    };
    inherited_prefix
        + item_count_through_run(
            source,
            run_id,
            state.created_at,
            state.inherited_run_ids.as_ref(),
        )
        + 1
        + state.item_count
}

/// `shellFromState`.
pub fn shell(state: &State, visible_item_count: i64) -> Read<Value> {
    let mut shell = state.before_visible.clone();
    shell.insert(
        "visibleItemCount".to_owned(),
        valid(encode(
            &Kind::Int { min: Some(0) },
            &json!(visible_item_count),
        ))?,
    );
    shell.extend(state.after_visible.clone());
    Ok(Value::Object(shell))
}

/// The run of a fork's source, from `ShellRunRow`.
pub fn run(ordinal: i64, rolled_back_at: Option<&str>) -> Read<Run> {
    Ok(Run {
        ordinal,
        rolled_back_at: match rolled_back_at {
            None => None,
            Some(text) => Some(time(&Value::String(text.to_owned()))?),
        },
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{PendingItem, blocked_on_thread_wait};

    fn item(item: serde_json::Value) -> PendingItem {
        PendingItem::read(&item.to_string(), None).unwrap()
    }

    #[test]
    fn a_running_run_is_blocked_only_while_all_its_work_waits_on_threads() {
        let wait = item(
            json!({ "id": "w", "type": "dynamic_tool", "status": "running",
            "runId": "r", "toolName": "mcp__tern__tern_thread_wait" }),
        );
        let delegate = item(
            json!({ "id": "d", "type": "dynamic_tool", "status": "waiting",
            "runId": "r", "toolName": "delegate_task", "input": { "mode": "wait" } }),
        );
        let command = item(
            json!({ "id": "c", "type": "command_execution", "status": "running",
            "runId": "r" }),
        );
        let earlier = item(
            json!({ "id": "e", "type": "command_execution", "status": "running",
            "runId": "earlier" }),
        );
        let child = item(json!({ "id": "s", "type": "subagent", "status": "running",
            "runId": "r", "origin": "app_owned" }));
        assert!(blocked_on_thread_wait(
            Some("r"),
            &[wait.clone(), delegate.clone(), earlier, child]
        ));
        assert!(!blocked_on_thread_wait(Some("r"), &[wait.clone(), command]));
        assert!(!blocked_on_thread_wait(None, &[wait, delegate]));
    }
}
