//! The native commands behind `create_threads`. An entry shares its caller's checkout.
//! The thread, its optional first message and the caller's timeline record commit together.

use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::Transaction;
use serde_json::{Map, Value, json};
use tern_server_wire::uri::encode_uri_component;

use super::decide::{Event, Plan, Refusal};
use super::thread::{self, Thread, iso};
use super::{Threads, Undefined, commit, control, delegation, launch, read_receipt};
use crate::turns::{ids, intake, rollback};

pub struct BatchEntry {
    pub namespace: String,
    pub request_key: String,
    pub index: usize,
    pub caller: Value,
    pub caller_provider: String,
    pub title: String,
    pub explicit_title: bool,
    pub prompt: Option<String>,
    pub selection: Option<BatchSelection>,
}

pub struct BatchSelection {
    pub model: Value,
    pub runtime_mode: String,
    pub interaction_mode: String,
}

impl BatchEntry {
    fn id(&self, kind: &str) -> String {
        format!(
            "{kind}:mcp:{}:{}:{}",
            encode_uri_component(&self.namespace),
            encode_uri_component(&self.request_key),
            self.index
        )
    }

    fn command(&self, name: &str) -> String {
        format!(
            "command:mcp:{}:{name}:{}:{}",
            encode_uri_component(&self.namespace),
            encode_uri_component(&self.request_key),
            self.index
        )
    }

    pub fn thread_id(&self) -> String {
        self.id("thread")
    }

    fn message(&self, parent_id: &str) -> Result<Option<intake::Message>, BatchError> {
        self.prompt
            .as_ref()
            .map(|text| {
                let input = json!({
                    "messageId": self.id("message"), "text": text, "attachments": [],
                    "senderThreadId": parent_id, "createdBy": "agent", "creationSource": "mcp",
                    "dispatchMode": {"type": "start_immediately"},
                });
                #[expect(
                    clippy::expect_used,
                    reason = "the json object literal above creates an object"
                )]
                let object = input.as_object().expect("message object");
                intake::decode_message(object).map_err(|_| {
                    BatchError::new("invalid_request", "The initial message is invalid.")
                })
            })
            .transpose()
    }
}

#[derive(Debug)]
pub struct BatchError {
    pub code: &'static str,
    pub message: String,
}

impl BatchError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn dispatch(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Failed { message, .. }
            | Refusal::Caused { message, .. }
            | Refusal::Dispatch(message) => Self::new("orchestration_error", message),
            Refusal::NotApplied(what) => Self::new(
                "orchestration_error",
                format!("tern-server does not apply {what} yet."),
            ),
            Refusal::Missing => Self::new("thread_not_found", "The thread was not found."),
        }
    }
}

impl From<rusqlite::Error> for BatchError {
    fn from(error: rusqlite::Error) -> Self {
        tracing::warn!(%error, "batch thread creation transaction failed");
        Self::new(
            "orchestration_error",
            "The thread creation could not be saved.",
        )
    }
}

fn value(thread: &Thread, field: &str) -> Value {
    thread.get(field).cloned().unwrap_or_default()
}

fn read_thread(transaction: &Transaction<'_>, id: &str) -> Result<Thread, BatchError> {
    thread::read(transaction, id)?
        .and_then(Result::ok)
        .filter(|thread| !thread.deleted())
        .ok_or_else(|| BatchError::new("thread_not_found", "The thread was not found."))
}

fn check_modes(limit: &intake::Limit, runtime: &str, interaction: &str) -> Result<(), BatchError> {
    let code = match limit.exceeded(runtime, interaction) {
        Some("runtime") => "runtime_mode_escalation_denied",
        Some(_) => "interaction_mode_escalation_denied",
        None => return Ok(()),
    };
    Err(BatchError::new(
        code,
        format!("Thread modes {runtime}/{interaction} exceed the calling thread's modes."),
    ))
}

fn check_provider(settings: &Value, project: &str, instance: &str) -> Result<(), BatchError> {
    if delegation::instance_enabled(settings, project, instance) {
        return Ok(());
    }
    Err(BatchError::new(
        "invalid_request",
        format!("Provider instance \"{instance}\" is disabled for project {project}."),
    ))
}

impl Threads {
    pub async fn create_batch_entry(
        self: &Arc<Self>,
        entry: BatchEntry,
    ) -> Result<Value, BatchError> {
        let thread_id = entry.thread_id();
        let threads = self.clone();
        let result = tokio::task::spawn_blocking(move || {
            threads
                .db
                .write(|transaction| threads.commit_batch_entry(transaction, &entry))
        })
        .await
        .map_err(|_| {
            BatchError::new(
                "orchestration_error",
                "The thread creation ended unexpectedly.",
            )
        })??;
        self.run_effects_later(&thread_id);
        Ok(result)
    }

    fn commit_batch_entry(
        &self,
        transaction: &Transaction<'_>,
        entry: &BatchEntry,
    ) -> Result<Value, BatchError> {
        let parent_id = entry.caller["id"].as_str().unwrap_or_default();
        let parent = read_thread(transaction, parent_id)?;
        let runs = control::runs(transaction, parent_id)?;
        let run = runs
            .iter()
            .rev()
            .find(|run| control::is_active(run))
            .filter(|run| {
                !parent.archived()
                    && run.get("id") == entry.caller.get("activeRunId")
                    && run.get("providerInstanceId").and_then(Value::as_str)
                        == Some(entry.caller_provider.as_str())
                    && run.get("rootNodeId").is_some_and(Value::is_string)
            })
            .ok_or_else(|| {
                BatchError::new(
                    "parent_not_active",
                    "Thread creation requires an active run owned by this MCP provider session.",
                )
            })?;
        let project = parent.text("projectId").unwrap_or_default();
        let limit = intake::Limit {
            runtime_mode: parent.text("runtimeMode").unwrap_or_default().to_owned(),
            interaction_mode: parent
                .text("interactionMode")
                .unwrap_or_default()
                .to_owned(),
        };
        let id = entry.thread_id();
        let create_id = entry.command("create-thread");
        let now = Timestamp::now().as_millisecond();
        let message = entry.message(parent_id)?;
        let settings = self.turns.settings();
        let mut undefined = Undefined::new();
        if let Some(receipt) = read_receipt(transaction, &create_id)? {
            if receipt.status != "accepted"
                || receipt.command_type != "thread.create"
                || receipt.thread_id != id
            {
                return Err(BatchError::new(
                    "orchestration_error",
                    "The creation request ID is already in use.",
                ));
            }
            if let Some(mut message) = message {
                let dispatch_id = entry.command("dispatch-thread");
                if launch::command_run(transaction, &create_id)?.is_none()
                    && read_receipt(transaction, &dispatch_id)?.is_none()
                {
                    let target = read_thread(transaction, &id)?;
                    check_modes(
                        &limit,
                        target.text("runtimeMode").unwrap_or_default(),
                        target.text("interactionMode").unwrap_or_default(),
                    )?;
                    check_provider(
                        &settings,
                        project,
                        target.provider_instance_id().unwrap_or_default(),
                    )?;
                    message.limit = Some(limit);
                    let plan = intake::message(
                        transaction,
                        &id,
                        &dispatch_id,
                        &message,
                        self.turns.as_ref(),
                        now,
                    )?
                    .map_err(BatchError::dispatch)?;
                    undefined.extend(commit_batch_plan(
                        transaction,
                        &dispatch_id,
                        &id,
                        "message.dispatch",
                        &plan,
                    )?);
                }
            }
        } else {
            // Target resolution used this snapshot, including the modes that govern its options.
            if [
                "modelSelection",
                "runtimeMode",
                "interactionMode",
                "projectId",
                "branch",
                "worktreePath",
            ]
            .iter()
            .any(|field| value(&parent, field) != entry.caller[*field])
            {
                return Err(BatchError::new(
                    "invalid_request",
                    "The calling thread changed. Retry the creation request.",
                ));
            }
            let selection = entry.selection.as_ref().ok_or_else(|| {
                BatchError::new("orchestration_error", "The thread ID is already in use.")
            })?;
            if launch::project_root(transaction, project)?.is_none() {
                return Err(BatchError::new(
                    "invalid_request",
                    "The calling thread's project was not found.",
                ));
            }
            check_modes(&limit, &selection.runtime_mode, &selection.interaction_mode)?;
            check_provider(
                &settings,
                project,
                selection.model["instanceId"].as_str().unwrap_or_default(),
            )?;
            let create = intake::Create {
                project_id: project.to_owned(),
                title: entry.title.clone(),
                title_renamed: entry.explicit_title.then_some(true),
                model_selection: selection.model.clone(),
                runtime_mode: selection.runtime_mode.clone(),
                interaction_mode: selection.interaction_mode.clone(),
                branch: value(&parent, "branch"),
                worktree_path: value(&parent, "worktreePath"),
                created_by: "agent".into(),
                creation_source: "mcp".into(),
                tool_overrides: parent.get("toolOverrides").cloned(),
                link_origin: parent.get("linkOrigin").cloned(),
            };
            let plan = intake::create_with_message(
                transaction,
                &id,
                &create_id,
                &create,
                message.as_ref(),
                self.turns.as_ref(),
                now,
            )?
            .map_err(BatchError::dispatch)?;
            undefined.extend(commit_batch_plan(
                transaction,
                &create_id,
                &id,
                "thread.create",
                &plan,
            )?);
            let target = read_thread(transaction, &id)?;
            let target_runs = control::runs(transaction, &id)?;
            let record_id = entry.command("record-created-thread");
            let event = creation_record(
                transaction,
                run,
                parent_id,
                &target,
                target_runs.last(),
                &record_id,
                now,
            )?;
            let record = Plan {
                events: vec![event],
                ..Plan::default()
            };
            undefined.extend(commit_batch_plan(
                transaction,
                &record_id,
                parent_id,
                "thread.created.record",
                &record,
            )?);
        }
        let thread = read_thread(transaction, &id)?;
        let runs = control::runs(transaction, &id)?;
        let run = runs.last();
        let model = value(&thread, "modelSelection");
        for (sequence, keys) in undefined {
            self.db.note_undefined(sequence, keys);
        }
        Ok(json!({
            "threadId": id, "title": value(&thread, "title"),
            "runId": run.and_then(|run| run.get("id")),
            "status": run.and_then(|run| run.get("status")).and_then(Value::as_str).unwrap_or("idle"),
            "createdBy": value(&thread, "createdBy"), "creationSource": value(&thread, "creationSource"),
            "providerInstanceId": model["instanceId"], "model": model["model"],
        }))
    }
}

fn commit_batch_plan(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    kind: &str,
    plan: &Plan,
) -> Result<Undefined, BatchError> {
    let committed = commit(transaction, command_id, thread_id, kind, plan)?;
    if committed.replayed {
        return Err(BatchError::new(
            "orchestration_error",
            "The creation request ID is already in use.",
        ));
    }
    Ok(committed.undefined)
}

fn creation_record(
    transaction: &Transaction<'_>,
    run: &Map<String, Value>,
    parent: &str,
    target: &Thread,
    target_run: Option<&Map<String, Value>>,
    command_id: &str,
    now: i64,
) -> rusqlite::Result<Event> {
    let at = iso(now);
    let provider_turn = rollback::provider_turn_for_run(transaction, parent, run)?;
    let model = value(target, "modelSelection");
    let payload = json!({
        "id": ids::created_thread_item(command_id), "threadId": parent,
        "runId": run["id"], "nodeId": run["rootNodeId"], "providerThreadId": run["providerThreadId"],
        "providerTurnId": provider_turn.as_ref().and_then(|turn| turn.get("id")),
        "nativeItemRef": null, "parentItemId": null, "ordinal": 0,
        "status": "completed", "title": value(target, "title"),
        "startedAt": at, "completedAt": at, "updatedAt": at, "type": "thread_created",
        "targetThreadId": target.id(), "targetRunId": target_run.and_then(|run| run.get("id")),
        "targetProviderInstanceId": model["instanceId"], "targetModel": model["model"],
    });
    #[expect(
        clippy::expect_used,
        reason = "the json object literal above creates an object"
    )]
    let payload = payload.as_object().expect("timeline item object").clone();
    Ok(Event {
        kind: "turn-item.updated",
        thread_id: parent.to_owned(),
        run_id: run["id"].as_str().map(str::to_owned),
        node_id: run["rootNodeId"].as_str().map(str::to_owned),
        provider_instance_id: run["providerInstanceId"].as_str().map(str::to_owned),
        occurred_at: at,
        payload,
        ..Event::default()
    })
}
