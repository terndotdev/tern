//! `delegated_task.request` in own mode: a task an agent hands to a subagent through the
//! `delegate_task` tool (`docs/server-orchestration.md`, "Agent tools in own mode").
//!
//! Ported from `dispatchDelegatedTaskRequest` in `Orchestrator.ts` and
//! `makeSubagentChildThread` and `subagentThreadTitle` in `subagentProjection.ts`. One command
//! writes the child thread, the parent's `subagent` node, the task (`subagent.updated`, origin
//! `app_owned`), the parent's subagent turn item, the child's first message (as any
//! `message.dispatch` decides it, so its run starts at once or waits for a worktree) and the
//! consumed `subagent_spawn` context transfer, under one receipt. A retry with the same command
//! id answers from that receipt.
//!
//! What follows the request lives beside it: the task's result once its child is done and the
//! wake that delivers it to the parent (`completion`, `follow`), and the commands the tools send
//! about a task (`commands`: acknowledging or disposing a delivery, the wake policy, the marker
//! a cancel commits). Intake records follow-up tasks with the message (`followup`).
//!
//! The run an agent delegates from, what a request writes or why it is refused, the child's
//! title, a task's progress and result, its delivery, the commands about a task, what a cancel
//! stops, what follows a task and which task a follow-up continues are decided in
//! `tern-server-threads-model`'s `threads::delegation` from the records read here; this module
//! reads them, decides the child's first message under a savepoint, and commits the result.

use std::collections::HashSet;
use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::decide::{Plan, Refusal};
use super::thread::{self, Thread, Unreadable, iso};
use super::{
    Answer, Threads, Undefined, commit, control, effects, insert_receipt, read_receipt, records,
};
use crate::turns::{ids, intake};
use crate::unwind::unfinished;

mod cancel;
pub use cancel::{Cancellation, DelegationFailure, stable_command_id};
pub(crate) mod commands;
pub(crate) mod completion;
mod follow;
pub(crate) mod followup;

use tern_server_threads_model::threads::agents::is_terminal;
use tern_server_threads_model::threads::delegation::request::{
    self as requested, Ids, ParentReads, Refused, Request, RequestReads,
};
pub use tern_server_threads_model::threads::delegation::subagent_thread_title;

type Record = Map<String, Value>;

/// A delegation the command wrote, or the one its receipt recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delegated {
    pub task_id: String,
    pub child_thread_id: String,
    pub replayed: bool,
}

/// Why a delegation was not written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegationError {
    /// `ThreadManagementProviderInstanceDisabledError`: the instance is off for the project.
    Disabled(String),
    /// The caller lost ownership or no longer has the requested modes.
    Denied(&'static str, String),
    /// The command was refused, with why.
    Refused(String),
}

/// `resolveProjectProviderInstanceEnabled`: whether `instance_id` is on for the project.
pub fn instance_enabled(settings: &Value, project_id: &str, instance_id: &str) -> bool {
    tern_server_store::settings::project_provider_instance_enabled(
        settings,
        Some(project_id),
        instance_id,
    )
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn record(
    transaction: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Option<Record>> {
    let stored: Option<String> = transaction
        .prepare_cached(sql)?
        .query_row(params, |row| row.get(0))
        .optional()?;
    Ok(stored.and_then(|stored| serde_json::from_str(&stored).ok()))
}

/// The ids `request` names, from its command id.
fn request_ids(request: &Request) -> Ids {
    let command_id = request.command_id.as_str();
    let child = ids::delegated_task_thread(command_id);
    Ids {
        task: ids::delegated_task_node(command_id),
        message: ids::delegated_task_message(command_id),
        item: ids::delegated_task_item(command_id),
        transfer: ids::context_transfer("subagent_spawn", &request.parent_thread_id, &child),
        child,
    }
}

/// The parent thread and its runs, in the caller's transaction.
struct Parent<'a, 'b>(&'a Transaction<'b>);

impl ParentReads for Parent<'_, '_> {
    type Error = rusqlite::Error;

    fn stored_thread(
        &mut self,
        thread_id: &str,
    ) -> rusqlite::Result<Option<Result<Thread, Unreadable>>> {
        thread::read(self.0, thread_id)
    }

    fn runs(&mut self, thread_id: &str) -> rusqlite::Result<Vec<Record>> {
        control::runs(self.0, thread_id)
    }

    fn native_subagent(&mut self, thread_id: &str, instance_id: &str) -> rusqlite::Result<bool> {
        self.0
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_threads AS provider, \
                   json_each(provider.payload_json, '$.pendingBackgroundTasks') AS task \
                   WHERE provider.thread_id = ?1 \
                     AND json_extract(task.value, '$.kind') = 'subagent' \
                     AND json_extract(provider.payload_json, '$.providerInstanceId') = ?2) \
                 OR EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
                   WHERE thread_id = ?1 AND type = 'subagent' AND status IN ('pending', 'running', 'waiting') \
                     AND json_extract(payload_json, '$.origin') <> 'app_owned' \
                     AND json_extract(payload_json, '$.providerInstanceId') = ?2)",
            )?
            .query_row([thread_id, instance_id], |row| row.get(0))
    }
}

/// The records a request reads, in the caller's transaction, with the providers that name a
/// driver and decide the child's first message.
struct Store<'a, 'b> {
    parent: Parent<'a, 'b>,
    providers: &'a dyn intake::Providers,
    command_id: &'a str,
    now: i64,
}

impl ParentReads for Store<'_, '_> {
    type Error = rusqlite::Error;

    fn stored_thread(
        &mut self,
        thread_id: &str,
    ) -> rusqlite::Result<Option<Result<Thread, Unreadable>>> {
        self.parent.stored_thread(thread_id)
    }

    fn runs(&mut self, thread_id: &str) -> rusqlite::Result<Vec<Record>> {
        self.parent.runs(thread_id)
    }

    fn native_subagent(&mut self, thread_id: &str, instance_id: &str) -> rusqlite::Result<bool> {
        self.parent.native_subagent(thread_id, instance_id)
    }
}

impl RequestReads for Store<'_, '_> {
    fn stopping(&mut self, thread_id: &str, run_id: &str) -> rusqlite::Result<bool> {
        self.parent
            .0
            .prepare_cached(
                "SELECT 1 FROM orchestration_v2_projection_turn_items \
                 WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request'",
            )?
            .exists([thread_id, run_id])
    }

    fn node(&mut self, thread_id: &str, node_id: &str) -> rusqlite::Result<Option<Record>> {
        record(
            self.parent.0,
            "SELECT payload_json FROM orchestration_v2_projection_nodes \
             WHERE thread_id = ?1 AND node_id = ?2",
            [thread_id, node_id],
        )
    }

    fn driver(&mut self, instance_id: &str) -> rusqlite::Result<Result<String, String>> {
        Ok(self.providers.driver(instance_id))
    }

    fn task_count(&mut self, thread_id: &str) -> rusqlite::Result<i64> {
        self.parent
            .0
            .prepare_cached(
                "SELECT COUNT(*) FROM orchestration_v2_projection_subagents WHERE thread_id = ?1",
            )?
            .query_row([thread_id], |row| row.get(0))
    }

    fn provider_turn(&mut self, thread_id: &str, run: &Record) -> rusqlite::Result<Option<Record>> {
        crate::turns::rollback::provider_turn_for_run(self.parent.0, thread_id, run)
    }

    fn next_item_ordinal(&mut self, thread_id: &str) -> rusqlite::Result<i64> {
        self.parent
            .0
            .prepare_cached(
                "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM orchestration_v2_projection_turn_items \
                 WHERE thread_id = ?1",
            )?
            .query_row([thread_id], |row| row.get(0))
    }

    fn first_message(
        &mut self,
        child: &Record,
        dispatch: &Value,
    ) -> rusqlite::Result<Result<Plan, Refusal>> {
        let message = match dispatch.as_object().map(intake::decode_message) {
            Some(Ok(message)) => message,
            Some(Err(Some(what))) => return Ok(Err(Refusal::NotApplied(what))),
            _ => {
                return Ok(Err(Refusal::Dispatch(
                    "The delegated task's first message does not match its schema.".to_owned(),
                )));
            }
        };
        let child_id = text(child, "id").unwrap_or_default();
        // The savepoint holds the child thread only while its message is decided.
        let transaction = self.parent.0;
        transaction.execute_batch("SAVEPOINT delegation")?;
        let decided = thread::write(transaction, child).and_then(|()| {
            intake::message(
                transaction,
                child_id,
                self.command_id,
                &message,
                self.providers,
                self.now,
            )
        });
        transaction.execute_batch("ROLLBACK TO delegation; RELEASE delegation")?;
        decided
    }

    fn source_point(&mut self, thread_id: &str, run: &Record) -> rusqlite::Result<Value> {
        crate::turns::switch::source_point(self.parent.0, thread_id, run)
    }
}

/// What a committed delegation leaves to do after its transaction.
struct Committed {
    delegated: Delegated,
    /// The child's run waiting on its worktree, with its project.
    preparing: Option<(String, String)>,
}

/// The command in the caller's transaction: replayed from its receipt, refused (with a rejected
/// receipt, as upstream records a refused dispatch), or written.
fn write(
    transaction: &Transaction<'_>,
    request: &Request,
    settings: &Value,
    providers: &dyn intake::Providers,
) -> rusqlite::Result<Result<(Committed, Undefined), DelegationError>> {
    let command_id = request.command_id.as_str();
    let parent_id = request.parent_thread_id.as_str();
    let ids = request_ids(request);
    let delegated = |replayed| Delegated {
        task_id: ids.task.clone(),
        child_thread_id: ids.child.clone(),
        replayed,
    };
    if let Some(receipt) = read_receipt(transaction, command_id)? {
        return Ok(
            requested::replay(command_id, receipt.status == "accepted", receipt.error)
                .map(|()| {
                    (
                        Committed {
                            delegated: delegated(true),
                            preparing: None,
                        },
                        Vec::new(),
                    )
                })
                .map_err(DelegationError::Refused),
        );
    }
    let project_id = match thread::read(transaction, parent_id)? {
        Some(Ok(parent)) => parent.text("projectId").unwrap_or_default().to_owned(),
        _ => {
            return Ok(Err(DelegationError::Refused(format!(
                "Thread {parent_id} was not found."
            ))));
        }
    };
    // The dispatch's own check: the instance must be on for the parent's project.
    if !instance_enabled(settings, &project_id, request.instance_id()) {
        return Ok(Err(DelegationError::Disabled(format!(
            "Provider instance \"{}\" is disabled for project {project_id}.",
            request.instance_id()
        ))));
    }
    let now = Timestamp::now().as_millisecond();
    let mut store = Store {
        parent: Parent(transaction),
        providers,
        command_id,
        now,
    };
    let decision = match requested::decide(&mut store, request, &ids, now)? {
        Ok(decision) => decision,
        Err(refusal) => {
            return Ok(Err(match requested::refusal_answer(refusal, parent_id) {
                Refused::NotApplied(message) => DelegationError::Refused(message),
                Refused::Rejected(message) => {
                    let sequence = records::latest_sequence(transaction, parent_id)?;
                    insert_receipt(
                        transaction,
                        command_id,
                        parent_id,
                        request.command_type(),
                        &iso(now),
                        sequence,
                        Some(&message),
                    )?;
                    DelegationError::Refused(message)
                }
            }));
        }
    };
    let committed = commit(
        transaction,
        command_id,
        parent_id,
        request.command_type(),
        &decision.plan,
    )?;
    effects::enqueue(transaction, command_id, &ids.child, &decision.child_effects)?;
    if let Some((types, reason)) = &decision.cancel_unsettled {
        effects::cancel_unsettled(transaction, &ids.child, types, reason)?;
    }
    let preparing = requested::preparing(&decision.child_run).map(|run| (run, project_id));
    Ok(Ok((
        Committed {
            delegated: delegated(false),
            preparing,
        },
        committed.undefined,
    )))
}

impl Threads {
    /// Whether a delegation with this command id was accepted already: a retry replays it.
    pub fn delegation_accepted(&self, command_id: &str) -> Result<bool, String> {
        self.db
            .read(|transaction| read_receipt(transaction, command_id))
            .map(|receipt| receipt.is_some_and(|receipt| receipt.status == "accepted"))
            .map_err(|error: rusqlite::Error| error.to_string())
    }

    /// The run a thread's agent delegates from (`latestActiveRun`, else the latest run while a
    /// background subagent outlives it), or `None` when it has none.
    pub fn delegation_parent_run(&self, thread_id: &str) -> Result<Option<Value>, String> {
        self.db
            .read(|transaction| requested::parent_run(&mut Parent(transaction), thread_id))
            .map(|run| run.map(Value::Object))
            .map_err(|error: rusqlite::Error| error.to_string())
    }

    /// `delegated_task.request`: the task and its child thread, written or replayed from the
    /// receipt. A child run that waits on a worktree is prepared in the background.
    pub async fn delegate(self: &Arc<Self>, input: &Value) -> Result<Delegated, DelegationError> {
        self.dispatch_delegation(input, None).await
    }

    /// Native MCP dispatch carries the authenticated caller outside the command payload.
    pub async fn delegate_from(
        self: &Arc<Self>,
        caller: &tern_server_mcp::ThreadCaller,
        input: &Value,
    ) -> Result<Delegated, DelegationError> {
        self.dispatch_delegation(input, Some(caller.clone())).await
    }

    /// `subagent.start`: a subagent the user starts beside a thread, written as a delegation no
    /// run of the parent asked for, or replayed from the receipt.
    pub async fn start_subagent(self: &Arc<Self>, input: &Value) -> Answer {
        let Some(request) = Request::decode_started(input) else {
            return Answer::Defect("The subagent.start command does not match its schema.".into());
        };
        let command_id = request.command_id.clone();
        match self.dispatch_request(request, None).await {
            Ok(started) => {
                let sequence = self
                    .db
                    .read(|transaction| {
                        records::latest_sequence(transaction, &started.child_thread_id)
                    })
                    .unwrap_or_default();
                Answer::Exit(Ok(json!({ "sequence": sequence })))
            }
            Err(
                DelegationError::Disabled(message)
                | DelegationError::Denied(_, message)
                | DelegationError::Refused(message),
            ) => Answer::Exit(Err(super::dispatch_error(
                &command_id,
                "subagent.start",
                &json!({ "message": message }),
            ))),
        }
    }

    async fn dispatch_delegation(
        self: &Arc<Self>,
        input: &Value,
        caller: Option<tern_server_mcp::ThreadCaller>,
    ) -> Result<Delegated, DelegationError> {
        let Some(request) = Request::decode(input) else {
            return Err(DelegationError::Refused(
                "The delegated task request does not match its schema.".to_owned(),
            ));
        };
        self.dispatch_request(request, caller).await
    }

    async fn dispatch_request(
        self: &Arc<Self>,
        request: Request,
        caller: Option<tern_server_mcp::ThreadCaller>,
    ) -> Result<Delegated, DelegationError> {
        let settings = self.turns.settings();
        let this = self.clone();
        let blocking = request.clone();
        let committed = tokio::task::spawn_blocking(move || {
            this.commit_delegation(&blocking, &settings, caller.as_ref())
        })
        .await
        .map_err(|ended| DelegationError::Refused(unfinished(ended)))??;
        if let Some((run_id, project_id)) = &committed.preparing
            && let Some(strategy) = request
                .workspace_strategy
                .as_ref()
                .and_then(Value::as_object)
                .and_then(|strategy| super::launch::decode_strategy(strategy).ok())
        {
            self.prepare_run_later(
                super::workspace::DeferredRun {
                    command_id: &request.command_id,
                    thread_id: &committed.delegated.child_thread_id,
                    project_id,
                    run_id,
                    text: &request.task,
                    sender_thread_id: &request.parent_thread_id,
                },
                strategy,
            );
        }
        self.run_effects_later(&committed.delegated.child_thread_id);
        // The task's result reaches the parent when the child's work ends.
        self.follow_delegations();
        Ok(committed.delegated)
    }

    fn commit_delegation(
        &self,
        request: &Request,
        settings: &Value,
        caller: Option<&tern_server_mcp::ThreadCaller>,
    ) -> Result<Committed, DelegationError> {
        let dispatch = |tx: &Transaction<'_>| write(tx, request, settings, self.turns.as_ref());
        let written = if let Some(caller) = caller {
            self.as_delegator(caller, |tx, owner, _| {
                if request.parent_thread_id != caller.thread_id {
                    return Err(DelegationFailure::denied());
                }
                let limit = DelegationFailure::limit(owner)?;
                if let Some(mode) = limit.exceeded(&request.runtime_mode, &request.interaction_mode)
                {
                    return Err(DelegationFailure {
                        code: super::metadata::mode_code(mode),
                        message: "Child modes exceed the calling thread's current modes.".into(),
                    });
                }
                Ok(dispatch(tx)?)
            })
            .map_err(|error| DelegationError::Denied(error.code, error.message))?
        } else {
            self.db
                .write(dispatch)
                .map_err(|error| DelegationError::Refused(error.to_string()))?
        };
        let (committed, undefined) = written?;
        for (sequence, keys) in undefined {
            self.db.note_undefined(sequence, keys);
        }
        Ok(committed)
    }

    /// A task and the progress used by completion, from the same snapshot. An unfinished
    /// child can have a terminal first run while it waits for its own delegates.
    pub fn delegated_task_status(
        &self,
        parent_thread_id: &str,
        task_id: &str,
    ) -> Result<Option<Value>, String> {
        self.task_records(parent_thread_id, task_id, true)
    }

    /// A task `parent_thread_id` delegated, with its child thread records:
    /// `{ task, childThread, runs, transfers, requests, nodes, providerTurns, messages,
    /// userMessages }`, or
    /// `None` when the thread has no such task. `nodes` are those the pending `requests` came
    /// from, and `messages` the last one with text of each settled run: a wait reads this again
    /// on every commit, and a long child has thousands of both (#1391).
    pub fn delegated_task(
        &self,
        parent_thread_id: &str,
        task_id: &str,
    ) -> Result<Option<Value>, String> {
        self.task_records(parent_thread_id, task_id, false)
    }

    fn task_records(
        &self,
        parent_thread_id: &str,
        task_id: &str,
        include_progress: bool,
    ) -> Result<Option<Value>, String> {
        self.db
            .read(|transaction| {
                let Some(task) = record(
                    transaction,
                    "SELECT payload_json FROM orchestration_v2_projection_subagents \
                     WHERE subagent_id = ?1 AND thread_id = ?2 AND origin = 'app_owned' \
                       AND child_thread_id IS NOT NULL",
                    [task_id, parent_thread_id],
                )?
                else {
                    return Ok(None);
                };
                let child = text(&task, "childThreadId").unwrap_or_default().to_owned();
                let all = |sql: &str| -> rusqlite::Result<Vec<Value>> {
                    transaction
                        .prepare_cached(sql)?
                        .query_map([child.as_str()], |row| row.get::<_, String>(0))?
                        .map(|row| row.map(|text| serde_json::from_str(&text).unwrap_or_default()))
                        .collect()
                };
                let thread = thread::read(transaction, &child)?.and_then(Result::ok);
                let mut records = json!({
                    "task": task,
                    "childThread": thread.as_ref().map(|thread| &thread.0),
                    "transfers": all("SELECT payload_json FROM orchestration_v2_projection_context_transfers \
                                      WHERE target_thread_id = ?1 OR source_thread_id = ?1")?,
                    "requests": all("SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
                                     WHERE thread_id = ?1 AND status = 'pending'")?,
                    "nodes": all("SELECT payload_json FROM orchestration_v2_projection_nodes \
                                  WHERE thread_id = ?1 AND run_id IS NOT NULL AND node_id IN \
                                    (SELECT node_id FROM orchestration_v2_projection_runtime_requests \
                                     WHERE thread_id = ?1 AND status = 'pending')")?,
                    "providerTurns": all("SELECT payload_json FROM orchestration_v2_projection_provider_turns \
                                          WHERE thread_id = ?1 ORDER BY ordinal ASC")?,
                    "messages": [],
                });
                if let Some(thread) = thread {
                    let runs = completion::runs_of(transaction, &child)?;
                    let child = completion::child_with_runs(transaction, thread, runs)?
                        .for_task(task_id);
                    if include_progress && completion::at(&task, "result").is_null() {
                        let unsettled = completion::at(&task, "cancelledRunId").is_null();
                        let progress = completion::task_progress(transaction, &child, unsettled)?;
                        records["workState"] = json!(requested::work_state(&progress));
                        if let Some(run) = progress.result_run {
                            records["resultRunId"] = completion::at(&run, "id").clone();
                        }
                    }
                    requested::scope_to_runs(&mut records, &child.runs);
                    records["messages"] =
                        json!(answers(transaction, child.thread.id(), &child.runs)?);
                    records["runs"] = json!(child.runs);
                    records["userMessages"] = json!(child.messages);
                } else {
                    records["runs"] = json!([]);
                    records["userMessages"] = json!([]);
                }
                Ok(Some(records))
            })
            .map_err(|error: rusqlite::Error| error.to_string())
    }

    /// The thread's open delegated tasks, for the answer to a task id it does not have.
    pub fn open_delegated_tasks(&self, parent_thread_id: &str) -> Result<Vec<Value>, String> {
        self.db
            .read(|transaction| {
                transaction
                    .prepare_cached(
                        "SELECT payload_json FROM orchestration_v2_projection_subagents \
                         WHERE thread_id = ?1 AND origin = 'app_owned' AND child_thread_id IS NOT NULL \
                           AND status IN ('pending', 'running', 'waiting') ORDER BY subagent_id",
                    )?
                    .query_map([parent_thread_id], |row| row.get::<_, String>(0))?
                    .map(|row| row.map(|text| serde_json::from_str(&text).unwrap_or_default()))
                    .collect::<rusqlite::Result<Vec<Value>>>()
            })
            .map_err(|error: rusqlite::Error| error.to_string())
    }
}

/// The last assistant message with text of each settled run, oldest first. The newest are read
/// first and one at a time, so only the messages kept are held together.
fn answers(
    transaction: &Transaction<'_>,
    thread_id: &str,
    runs: &[Record],
) -> rusqlite::Result<Vec<Record>> {
    let mut unanswered: HashSet<&str> = runs
        .iter()
        .filter(|run| text(run, "status").is_some_and(is_terminal))
        .filter_map(|run| text(run, "id"))
        .collect();
    let mut statement = transaction.prepare_cached(
        "SELECT run_id, payload_json FROM orchestration_v2_projection_messages \
         WHERE thread_id = ?1 AND role = 'assistant' AND run_id IS NOT NULL \
         ORDER BY created_at DESC, message_id DESC",
    )?;
    let mut rows = statement.query([thread_id])?;
    let mut answers = Vec::new();
    while !unanswered.is_empty()
        && let Some(row) = rows.next()?
    {
        let run_id = row.get_ref(0)?.as_str()?;
        if !unanswered.contains(run_id) {
            continue;
        }
        let message: Record = serde_json::from_str(row.get_ref(1)?.as_str()?).unwrap_or_default();
        if text(&message, "text").is_some_and(|text| !text.trim().is_empty()) {
            unanswered.remove(run_id);
            answers.push(message);
        }
    }
    answers.reverse();
    Ok(answers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turns::intake::tests::{COORDINATOR, Claude, coordinator, steers};

    fn settings() -> Value {
        json!({ "providerInstances": { "claude": { "driver": "claudeAgent", "enabled": true } } })
    }

    fn request(command: &str) -> Request {
        Request::decode(&json!({
            "commandId": command, "parentThreadId": COORDINATOR, "parentRunId": "r1",
            "parentNodeId": "n1", "task": "Survey the repository", "title": "Survey",
            "modelSelection": { "instanceId": "claude", "model": "claude-opus" },
            "runtimeMode": "auto", "interactionMode": "plan", "completionWake": "always",
            "createdBy": "agent", "creationSource": "mcp",
        }))
        .unwrap()
    }

    fn payload(db: &crate::db::Database, sql: &str, id: &str) -> Option<Record> {
        db.read(|transaction| record(transaction, sql, [id]))
            .unwrap()
    }

    #[test]
    fn a_delegation_writes_its_child_thread_task_and_first_run() {
        let parent = coordinator(steers(), "running", "running");
        let written = parent
            .db
            .write(|transaction| write(transaction, &request("c1"), &settings(), &Claude))
            .unwrap()
            .unwrap()
            .0;
        let child_id = ids::delegated_task_thread("c1");
        assert_eq!(written.delegated.child_thread_id, child_id);
        assert!(!written.delegated.replayed);

        let child = payload(
            &parent.db,
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            &child_id,
        )
        .unwrap();
        assert_eq!(child["lineage"]["parentThreadId"], COORDINATOR);
        assert_eq!(child["lineage"]["relationshipToParent"], "subagent");
        assert_eq!(
            child["forkedFrom"]["nodeId"],
            json!(written.delegated.task_id)
        );
        assert_eq!(
            (&child["runtimeMode"], &child["interactionMode"]),
            (&json!("auto"), &json!("plan"))
        );
        let task = payload(
            &parent.db,
            "SELECT payload_json FROM orchestration_v2_projection_subagents WHERE subagent_id = ?1",
            &written.delegated.task_id,
        )
        .unwrap();
        assert_eq!(
            (
                &task["origin"],
                &task["status"],
                &task["childThreadId"],
                &task["runId"]
            ),
            (
                &json!("app_owned"),
                &json!("running"),
                &json!(child_id),
                &json!("r1")
            )
        );
        let item = payload(
            &parent.db,
            "SELECT payload_json FROM orchestration_v2_projection_turn_items WHERE turn_item_id = ?1",
            &ids::delegated_task_item("c1"),
        )
        .unwrap();
        assert_eq!(
            (&item["type"], &item["runId"]),
            (&json!("subagent"), &json!("r1"))
        );
        let run = payload(
            &parent.db,
            "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
            &child_id,
        )
        .unwrap();
        assert_eq!(run["status"], "starting");
        let transfer = payload(
            &parent.db,
            "SELECT payload_json FROM orchestration_v2_projection_context_transfers \
             WHERE target_thread_id = ?1",
            &child_id,
        )
        .unwrap();
        assert_eq!(
            (
                &transfer["type"],
                &transfer["status"],
                &transfer["targetRunId"]
            ),
            (&json!("subagent_spawn"), &json!("consumed"), &run["id"])
        );
        // The child's turn starts on the child's thread, under the parent's receipt.
        let (effects, receipt): (i64, String) = parent
            .db
            .read(|transaction| {
                Ok::<_, rusqlite::Error>((
                    transaction.query_row(
                        "SELECT COUNT(*) FROM orchestration_v2_effect_outbox \
                         WHERE thread_id = ?1 AND effect_type = 'provider-turn.start'",
                        [&child_id],
                        |row| row.get(0),
                    )?,
                    transaction.query_row(
                        "SELECT aggregate_id FROM orchestration_command_receipts \
                         WHERE command_id = 'c1' AND status = 'accepted'",
                        [],
                        |row| row.get(0),
                    )?,
                ))
            })
            .unwrap();
        assert_eq!((effects, receipt.as_str()), (1, COORDINATOR));
        // Archive sees the running task, and the parent still takes messages.
        let work = parent
            .db
            .read(|transaction| records::read(transaction, COORDINATOR))
            .unwrap();
        assert!(work.running_delegated_tasks);

        // A retry answers from the receipt and writes nothing.
        let again = parent
            .db
            .write(|transaction| write(transaction, &request("c1"), &settings(), &Claude))
            .unwrap()
            .unwrap()
            .0;
        assert!(again.delegated.replayed);
        assert_eq!(again.delegated.task_id, written.delegated.task_id);
    }

    #[test]
    fn a_delegated_child_accepts_user_input_and_checks_completion_wakes() {
        let parent = coordinator(steers(), "running", "running");
        parent
            .db
            .write(|transaction| write(transaction, &request("c1"), &settings(), &Claude))
            .unwrap()
            .unwrap();
        let child_id = ids::delegated_task_thread("c1");
        let dispatch = |message: intake::Message| {
            parent
                .db
                .write(|transaction| {
                    intake::message(transaction, &child_id, "c2", &message, &Claude, 0)
                })
                .unwrap()
        };
        // The wake of a task the child delegated is checked against the child's cohort, which
        // has no delivery here, rather than refused as a follow-up.
        let wake = super::follow::wake_message("m-wake".to_owned(), "r-child", &json!(1), &[]);
        match dispatch(wake.clone()) {
            Err(Refusal::Dispatch(message)) => {
                assert!(message.contains("no longer dispatchable"), "{message}");
            }
            _ => panic!("the wake is checked against the child's cohort"),
        }
        let follow_up = intake::Message {
            delegated_completion: None,
            created_by: "user".to_owned(),
            queue: false,
            ..wake
        };
        assert!(
            dispatch(follow_up).is_ok(),
            "the owner may continue the task"
        );
    }

    #[test]
    fn a_delegation_needs_an_active_parent_run_and_an_enabled_instance() {
        let parent = coordinator(steers(), "completed", "completed");
        let refused = parent
            .db
            .write(|transaction| write(transaction, &request("c2"), &settings(), &Claude))
            .unwrap();
        assert_eq!(
            refused.err(),
            Some(DelegationError::Refused(
                "Parent run r1 is not active.".to_owned()
            ))
        );
        let off = json!({ "providerInstances": { "claude": { "driver": "claudeAgent", "enabled": false } } });
        let disabled = parent
            .db
            .write(|transaction| write(transaction, &request("c3"), &off, &Claude))
            .unwrap();
        assert!(matches!(disabled, Err(DelegationError::Disabled(_))));
    }

    #[test]
    fn a_task_reads_the_last_text_of_each_settled_run() {
        let child = coordinator(steers(), "running", "running");
        let run = |id: &str, status: &str| {
            let run = json!({ "id": id, "status": status });
            run.as_object().cloned().unwrap()
        };
        let runs = [
            run("r1", "running"),
            run("r2", "completed"),
            run("r3", "interrupted"),
            run("r4", "completed"),
        ];
        child
            .db
            .write::<_, rusqlite::Error>(|tx| {
                for (at, (run_id, role, text)) in (0_i64..).zip([
                    ("r2", "assistant", "Starting."),
                    ("r2", "assistant", "All done."),
                    ("r2", "assistant", " \u{a0}\n"),
                    ("r3", "assistant", "Half done."),
                    ("r3", "user", "Stop."),
                    ("r4", "assistant", ""),
                    ("r1", "assistant", "Going on."),
                    ("of-another-task", "assistant", "Unrelated."),
                ]) {
                    let payload = json!({ "runId": run_id, "text": text }).to_string();
                    tx.execute(
                        "INSERT INTO orchestration_v2_projection_messages (message_id, \
                         thread_id, run_id, role, streaming, created_at, updated_at, \
                         payload_json) \
                         VALUES (?1, ?2, ?3, ?4, 0, ?1, ?1, ?5)",
                        rusqlite::params![format!("m-{at}"), COORDINATOR, run_id, role, payload],
                    )?;
                }
                let texts: Vec<_> = answers(tx, COORDINATOR, &runs)?
                    .iter()
                    .map(|message| text(message, "text").unwrap().to_owned())
                    .collect();
                assert_eq!(texts, ["All done.", "Half done."]);
                Ok(())
            })
            .unwrap();
    }
}
