//! What keeps delegated tasks moving once their commands committed, as upstream's reactions to
//! run ends do: a child whose work ended gives its task the result (`finalizeAppOwnedSubagent`),
//! a wake whose run ended delivers its tasks (`finalizeDelegatedCompletionDelivery`), and a
//! claimed delivery is dispatched as the parent's wake message
//! (`offerDelegatedCompletionDelivery`, which upstream sends through the continuation service).
//! The events are followed from when the server starts or first delegates, and what a restart
//! missed is caught up first (`recoverDelegatedTasks`). The commands the delegation tools send
//! about a task (acknowledge, dispose, wake policy, cancel) are here too.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use jiff::Timestamp;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::commands::{self, Resolution};
use super::completion::{self, at, text};
use crate::threads::command::{Command, Kind};
use crate::threads::thread::{self, iso};
use crate::threads::{Answer, Threads, commit, control, launch};
use crate::turns::ids;
use crate::turns::intake::{Limit, Message};

/// A committed event the reactions follow: its sequence, thread, type, payload id and status.
/// A followed event: its sequence, thread, type, payload id and status, and, for a provider
/// thread, whether background work it reports holds the thread open.
type Followed = (i64, String, String, Option<String>, Option<String>, bool);

const RECOVERY_RETRY: Duration = Duration::from_secs(30);

fn now() -> String {
    iso(Timestamp::now().as_millisecond())
}

/// The wake that reports a delivery's tasks, as the continuation service dispatches it.
pub(super) fn wake_message(
    message_id: String,
    parent_run_id: &str,
    generation: &Value,
    task_ids: &[String],
) -> Message {
    Message {
        message_id,
        text: completion::completion_text(task_ids),
        attachments: Vec::new(),
        context: None,
        created_by: "agent".to_owned(),
        creation_source: "server".to_owned(),
        prepare: None,
        title_seed: None,
        queue: true,
        delivery_intent: None,
        notification: None,
        delegated_completion: Some(json!({
            "parentRunId": parent_run_id,
            "generation": generation,
            "taskIds": task_ids,
        })),
        restart_continuation_of: None,
        manual_continuation_of: None,
        usage_limit_continuation_of: None,
        usage_limit_recovery_request_id: None,
        switch: None,
        fork: None,
        import: None,
        fresh_context: false,
        scheduled_task_id: None,
        explicit_queue: false,
        steer: None,
        sender_thread_id: None,
        explicit_steer: None,
        limit: None,
    }
}

/// The error a refused dispatch answered with.
fn refusal(answer: Answer) -> Option<String> {
    match answer {
        Answer::Exit(Ok(_)) => None,
        Answer::Exit(Err(error)) => Some(
            error["message"]
                .as_str()
                .map_or_else(|| error.to_string(), str::to_owned),
        ),
        Answer::Defect(defect) => Some(defect),
    }
}

/// `ThreadSettlementService.processEvent` for the threads of delegated tasks: whether the event
/// may have ended its thread's work, so the thread is swept at once. Upstream sweeps the event's
/// own thread only: a finished task sweeps its parent, and a child is swept on its own run,
/// session and provider thread, so it settles once the events of its last run are in, the
/// checkpoint's among them. Other threads keep the minute's sweep, which a thread that settles,
/// is archived or is deleted runs at once.
fn sweeps(kind: &str, child: bool, id: Option<&str>, status: Option<&str>, holds: bool) -> bool {
    let active = matches!(status, Some("pending" | "running" | "waiting"));
    match kind {
        "subagent.updated" => {
            !active && id.is_some_and(|id| id.starts_with("node:delegated-task:"))
        }
        _ if !child => false,
        "run.updated" => matches!(
            status,
            Some("completed" | "interrupted" | "failed" | "cancelled" | "rolled_back")
        ),
        "provider-session.updated" => !matches!(status, Some("starting" | "running")),
        "provider-thread.updated" => !holds,
        "provider-session.detached" | "run.background-work-cancelled" => true,
        _ => false,
    }
}

impl Threads {
    /// Follows the committed events from now on, once per server, after catching up on what a
    /// restart left: the delegated tasks' results and their wakes.
    pub fn follow_delegations(self: &Arc<Self>) {
        if self.delegations_followed.swap(true, Ordering::SeqCst) {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.delegations_followed.store(false, Ordering::SeqCst);
            return;
        };
        let this = self.clone();
        let mut changes = self.db.changes();
        runtime.spawn(async move {
            let mut cursor = loop {
                let reader = this.clone();
                let cursor = tokio::task::spawn_blocking(move || {
                    reader.db.snapshot(|snapshot| {
                        snapshot.query_row(
                            "SELECT COALESCE(MAX(sequence), 0) FROM orchestration_events",
                            [],
                            |row| row.get::<_, i64>(0),
                        )
                    })
                })
                .await
                .map_err(|error| error.to_string())
                .and_then(|read| read.map_err(|error| error.to_string()));
                match cursor {
                    Ok(cursor) => break cursor,
                    Err(error) => {
                        tracing::error!(%error, "retrying after a delegated task event cursor read failed");
                        tokio::time::sleep(RECOVERY_RETRY).await;
                    }
                }
            };
            let mut recovered = this.recover_delegations().await;
            let retry = tokio::time::sleep(RECOVERY_RETRY);
            tokio::pin!(retry);
            loop {
                tokio::select! {
                    () = &mut retry, if !recovered => {
                        recovered = this.recover_delegations().await;
                        retry.as_mut().reset(Instant::now() + RECOVERY_RETRY);
                        continue;
                    }
                    changed = changes.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                }
                let reader = this.clone();
                let read = tokio::task::spawn_blocking(move || reader.followed_after(cursor)).await;
                let events = match read {
                    Ok(Ok(events)) => events,
                    Ok(Err(error)) => {
                        tracing::warn!(%error, "reading events for the delegated tasks failed");
                        continue;
                    }
                    Err(_) => return,
                };
                for (sequence, thread_id, kind, id, status, holds) in events {
                    cursor = sequence;
                    this.react_to_delegation(
                        &thread_id,
                        &kind,
                        id.as_deref(),
                        status.as_deref(),
                        holds,
                    )
                    .await;
                }
            }
        });
    }

    fn followed_after(&self, cursor: i64) -> rusqlite::Result<Vec<Followed>> {
        self.db.snapshot(|snapshot| {
            snapshot
                .prepare_cached(
                    "SELECT sequence, stream_id, event_type, json_extract(payload_json, '$.id'), \
                     json_extract(payload_json, '$.status'), \
                     EXISTS (SELECT 1 FROM json_each(payload_json, '$.pendingBackgroundTasks') \
                       WHERE json_extract(value, '$.awaited') = 1 \
                         OR json_extract(value, '$.kind') IN ('subagent', 'background_task')) \
                     FROM orchestration_events \
                     WHERE sequence > ?1 \
                       AND event_type IN ('run.updated', 'provider-thread.updated', \
                         'subagent.updated', 'provider-session.updated', \
                         'provider-session.detached', 'run.background-work-cancelled', \
                         'thread.settled', 'thread.archived', 'thread.deleted') \
                     ORDER BY sequence",
                )?
                .query_map([cursor], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                })?
                .collect()
        })
    }

    async fn react_to_delegation(
        self: &Arc<Self>,
        thread_id: &str,
        kind: &str,
        id: Option<&str>,
        status: Option<&str>,
        holds: bool,
    ) {
        let ended = kind == "run.updated"
            && matches!(
                status,
                Some("completed" | "failed" | "cancelled" | "interrupted" | "rolled_back")
            );
        if ended
            && let Some(run_id) = id
            && let Err(error) = self.finish_delegated_wake(thread_id, run_id).await
        {
            tracing::warn!(%error, thread = thread_id, run = run_id, "a delegated wake was not delivered");
        }
        // A child's task ends with its last run, or with the work that run left: background
        // tasks its provider thread reports, and tasks it delegated in turn.
        let child = ids::is_delegated_task_thread(thread_id);
        if child
            && (ended
                || status == Some("waiting")
                || matches!(kind, "provider-thread.updated" | "subagent.updated"))
            && let Err(error) = self.sync_delegated_child(thread_id).await
        {
            tracing::warn!(%error, child = thread_id, "a delegated task could not be finalized");
        }
        if sweeps(kind, child, id, status, holds) {
            self.sweep_thread(thread_id).await;
        }
        // A thread that settles, or leaves the list, may free a delegated child whose own
        // events are all in: upstream sweeps every thread then.
        if matches!(
            kind,
            "thread.settled" | "thread.archived" | "thread.deleted"
        ) {
            self.settle_soon();
        }
    }

    /// `recoverDelegatedTasks`: the tasks whose child ended while the server was down get their
    /// results, and the wakes still owed are dispatched or delivered.
    async fn recover_delegations(self: &Arc<Self>) -> bool {
        let this = self.clone();
        let read = tokio::task::spawn_blocking(move || {
            this.db.snapshot(|snapshot| {
                let children = snapshot
                    .prepare(
                        "SELECT DISTINCT child_thread_id FROM orchestration_v2_projection_subagents \
                         WHERE origin = 'app_owned' AND child_thread_id IS NOT NULL \
                           AND (status IN ('pending', 'running', 'waiting') \
                             OR json_extract(payload_json, '$.result') IS NULL)",
                    )?
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let cohorts = snapshot
                    .prepare(
                        "SELECT thread_id, run_id FROM orchestration_v2_projection_runs \
                         WHERE json_type(payload_json, '$.delegatedCompletion.delivery') = 'object'",
                    )?
                    .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok::<_, rusqlite::Error>((children, cohorts))
            })
        })
        .await
        .map_err(|error| error.to_string())
        .and_then(|read| read.map_err(|error| error.to_string()));
        let (children, cohorts) = match read {
            Ok(read) => read,
            Err(error) => {
                tracing::error!(%error, "retrying delegated task recovery after a read failed");
                return false;
            }
        };
        let mut recovered = true;
        for child in children {
            if let Err(error) = self.sync_delegated_child(&child).await {
                tracing::error!(%error, %child, "retrying after a delegated task could not be recovered");
                recovered = false;
            }
        }
        for (thread_id, run_id) in cohorts {
            if let Err(error) = self.recover_wake(&thread_id, &run_id).await {
                tracing::error!(%error, thread = thread_id, run = run_id, "retrying after a delegated wake could not be recovered");
                recovered = false;
            }
        }
        if recovered {
            tracing::debug!("delegated task recovery finished");
        }
        recovered
    }

    /// A cohort's wake that ended while the server was down delivers its tasks; one never
    /// dispatched is dispatched.
    async fn recover_wake(
        self: &Arc<Self>,
        thread_id: &str,
        parent_run_id: &str,
    ) -> Result<(), String> {
        let (this, thread, run) = (self.clone(), thread_id.to_owned(), parent_run_id.to_owned());
        let wake_run = tokio::task::spawn_blocking(move || {
            this.db.read(|transaction| {
                let runs = control::runs(transaction, &thread)?;
                let Some(message_id) = runs
                    .iter()
                    .find(|candidate| text(candidate, "id") == Some(run.as_str()))
                    .and_then(|parent| {
                        at(parent, "delegatedCompletion")["delivery"]["messageId"].as_str()
                    })
                else {
                    return Ok::<_, rusqlite::Error>(None);
                };
                Ok(control::message(transaction, &thread, message_id)?
                    .and_then(|message| text(&message, "runId").map(str::to_owned))
                    .and_then(|run_id| {
                        runs.into_iter()
                            .find(|candidate| text(candidate, "id") == Some(run_id.as_str()))
                    }))
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        match wake_run {
            Some(wake_run) => {
                let ended = matches!(
                    text(&wake_run, "status"),
                    Some("completed" | "failed" | "cancelled" | "interrupted" | "rolled_back")
                );
                if ended && let Some(run_id) = text(&wake_run, "id") {
                    self.finish_delegated_wake(thread_id, run_id).await?;
                }
                Ok(())
            }
            None => self.offer_delivery(thread_id, parent_run_id).await,
        }
    }

    /// `finalizeAppOwnedSubagent`: the child's task takes its result once its work is done, the
    /// finished delegate's session is let go, and the parent's wake goes out when it is due.
    async fn sync_delegated_child(self: &Arc<Self>, child_id: &str) -> Result<(), String> {
        let (this, child) = (self.clone(), child_id.to_owned());
        let synced = tokio::task::spawn_blocking(move || {
            this.db.write(|transaction| {
                let finalized = completion::finalize(transaction, &child, &now())?;
                if finalized.is_some() {
                    for (command_id, plan) in completion::release_plans(transaction, &child)? {
                        commit(
                            transaction,
                            &command_id,
                            &child,
                            "provider-session.detach",
                            &plan,
                        )?;
                    }
                }
                Ok::<_, rusqlite::Error>(finalized)
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        if let Some(finalized) = synced {
            self.run_effects_later(child_id);
            if let Some(run_id) = finalized.offer {
                self.offer_delivery(&finalized.parent_id, &run_id).await?;
            }
        }
        Ok(())
    }

    async fn finish_delegated_wake(
        self: &Arc<Self>,
        thread_id: &str,
        run_id: &str,
    ) -> Result<(), String> {
        let (this, thread, run) = (self.clone(), thread_id.to_owned(), run_id.to_owned());
        let finished = tokio::task::spawn_blocking(move || {
            this.db
                .write(|transaction| completion::finish_wake(transaction, &thread, &run, &now()))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        if let Some(Some(parent_run)) = finished {
            self.offer_delivery(thread_id, &parent_run).await?;
        }
        Ok(())
    }

    /// `offerDelegatedCompletionDelivery`: the wake the cohort of `parent_run_id` reserved,
    /// dispatched as the thread's message unless it was already, or no longer can be.
    async fn offer_delivery(
        self: &Arc<Self>,
        thread_id: &str,
        parent_run_id: &str,
    ) -> Result<(), String> {
        let (this, thread_key, run) =
            (self.clone(), thread_id.to_owned(), parent_run_id.to_owned());
        let due = tokio::task::spawn_blocking(move || {
            this.db.read(|transaction| {
                let Some(Ok(parent)) = thread::read(transaction, &thread_key)? else {
                    return Ok::<_, rusqlite::Error>(None);
                };
                let Some(parent_run) = control::runs(transaction, &thread_key)?
                    .into_iter()
                    .find(|candidate| text(candidate, "id") == Some(run.as_str()))
                else {
                    return Ok(None);
                };
                let cohort = &at(&parent_run, "delegatedCompletion");
                let delivery = &cohort["delivery"];
                let task_ids: Vec<String> = delivery["taskIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| id.as_str().map(str::to_owned))
                    .collect();
                let message_id = delivery["messageId"].as_str().unwrap_or_default();
                if parent.archived()
                    || parent.deleted()
                    || cohort["disposition"] != "open"
                    || task_ids.is_empty()
                    || at(&parent_run, "providerThreadId").is_null()
                    || control::message(transaction, &thread_key, message_id)?.is_some()
                {
                    return Ok(None);
                }
                Ok(Some((
                    message_id.to_owned(),
                    delivery["generation"].clone(),
                    task_ids,
                )))
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        let Some((message_id, generation, task_ids)) = due else {
            return Ok(());
        };
        let command = Command {
            command_id: ids::allocate_command("delegated-completion", "dispatch"),
            thread_id: thread_id.to_owned(),
            kind: Kind::Message(Box::new(wake_message(
                message_id,
                parent_run_id,
                &generation,
                &task_ids,
            ))),
        };
        refusal(self.dispatch_command(command, None).await).map_or(Ok(()), Err)
    }

    /// `offerDelegatedCompletionDeliveries`: every wake the thread's cohorts reserved.
    async fn offer_deliveries(self: &Arc<Self>, thread_id: &str) {
        let (this, thread) = (self.clone(), thread_id.to_owned());
        let runs = tokio::task::spawn_blocking(move || {
            this.db
                .read(|transaction| control::runs(transaction, &thread))
        })
        .await;
        let Ok(Ok(runs)) = runs else {
            return;
        };
        for run in runs
            .iter()
            .filter(|run| at(run, "delegatedCompletion")["delivery"].is_object())
        {
            if let Some(run_id) = text(run, "id")
                && let Err(error) = self.offer_delivery(thread_id, run_id).await
            {
                tracing::warn!(%error, thread = thread_id, run = run_id, "a delegated task's wake was not dispatched");
            }
        }
    }

    /// Commits a delegation command under its receipt: the error it was refused with, if any.
    async fn commit_delegation_command(
        self: &Arc<Self>,
        command_id: &str,
        thread_id: &str,
        command_type: &'static str,
        decide: impl FnOnce(
            &rusqlite::Transaction<'_>,
            &str,
        ) -> rusqlite::Result<
            Result<commands::Decided, crate::threads::decide::Refusal>,
        > + Send
        + 'static,
    ) -> Result<bool, String> {
        let (this, command, thread) = (self.clone(), command_id.to_owned(), thread_id.to_owned());
        let committed = tokio::task::spawn_blocking(move || {
            this.db.write(|transaction| {
                // A retry answers from the receipt, whatever the decision is now.
                let decided = decide(transaction, &now())?;
                let offer = decided.as_ref().is_ok_and(|decided| decided.offer);
                launch::commit_internal(
                    transaction,
                    &command,
                    &thread,
                    command_type,
                    decided.map(|decided| decided.plan),
                )
                .map(|committed| committed.map(|_| offer))
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: rusqlite::Error| error.to_string())?;
        // A cancelled wake may let the queue move on.
        self.run_effects_later(thread_id);
        committed
    }

    /// `delegated_task.completion-delivery.acknowledge`: `task_status` read the task's result,
    /// in the run of `instance_id` under way, if any.
    pub async fn acknowledge_delegated_task(
        self: &Arc<Self>,
        command_id: &str,
        parent_id: &str,
        task_id: &str,
        instance_id: &str,
    ) -> Result<(), String> {
        let (this, parent, instance) = (self.clone(), parent_id.to_owned(), instance_id.to_owned());
        let observed = tokio::task::spawn_blocking(move || {
            this.db.read(|transaction| {
                Ok::<_, rusqlite::Error>(
                    control::runs(transaction, &parent)?
                        .into_iter()
                        .filter(|run| {
                            control::is_active(run)
                                && text(run, "providerInstanceId") == Some(instance.as_str())
                        })
                        .max_by_key(|run| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0))
                        .and_then(|run| text(&run, "id").map(str::to_owned)),
                )
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        let resolution = Resolution::Acknowledge {
            observed_by: observed,
        };
        self.resolve_delivery(command_id, parent_id, task_id, resolution)
            .await
    }

    /// `delegated_task.completion-delivery.dispose`: no wake reports the task.
    pub async fn dispose_delegated_task(
        self: &Arc<Self>,
        command_id: &str,
        parent_id: &str,
        task_id: &str,
    ) -> Result<(), String> {
        self.resolve_delivery(command_id, parent_id, task_id, Resolution::Dispose)
            .await
    }

    async fn resolve_delivery(
        self: &Arc<Self>,
        command_id: &str,
        parent_id: &str,
        task_id: &str,
        resolution: Resolution,
    ) -> Result<(), String> {
        let (parent, task) = (parent_id.to_owned(), task_id.to_owned());
        let command_type = resolution.command_type();
        let offer = self
            .commit_delegation_command(
                command_id,
                parent_id,
                command_type,
                move |transaction, now| {
                    commands::resolve(transaction, &parent, &task, &resolution, now)
                },
            )
            .await?;
        if offer {
            self.offer_deliveries(parent_id).await;
        }
        Ok(())
    }

    /// `delegated_task.wake-policy`: the task's wake becomes `wake`.
    pub async fn set_delegated_wake(
        self: &Arc<Self>,
        command_id: &str,
        parent_id: &str,
        task_id: &str,
        wake: &str,
    ) -> Result<(), String> {
        let (parent, task, policy) = (parent_id.to_owned(), task_id.to_owned(), wake.to_owned());
        let offer = self
            .commit_delegation_command(
                command_id,
                parent_id,
                "delegated_task.wake-policy",
                move |transaction, now| {
                    commands::wake_policy(transaction, &parent, &task, &policy, now)
                },
            )
            .await?;
        if offer {
            self.offer_deliveries(parent_id).await;
        }
        Ok(())
    }

    /// `cancelDelegatedTask`: the tasks the child delegated stop first, then the child, with the
    /// marker of the run the cancel stopped; the task then takes its result as it ends.
    pub async fn cancel_delegated_task(
        self: &Arc<Self>,
        command_id: &str,
        parent_id: &str,
        task_id: &str,
        child_id: &str,
        reason: &str,
    ) -> Result<(), String> {
        self.stop_delegated_tasks(child_id, command_id, Some(reason), None)
            .await?;
        let command = Command {
            command_id: command_id.to_owned(),
            thread_id: child_id.to_owned(),
            kind: Kind::Stop {
                reason: Some(reason.to_owned()),
                stop_delegated: false,
                cancels: Some((parent_id.to_owned(), task_id.to_owned())),
            },
        };
        if let Some(error) = refusal(self.dispatch_command(command, None).await) {
            return Err(error);
        }
        if let Err(error) = self.sync_delegated_child(child_id).await {
            tracing::warn!(%error, child = child_id, "a delegated task could not be finalized");
        }
        Ok(())
    }

    /// Cancels a queued run of a delegated child (`queued-run.cancel`).
    pub async fn cancel_delegated_queued_run(
        self: &Arc<Self>,
        command_id: &str,
        child_id: &str,
        run_id: &str,
    ) -> Result<(), String> {
        let command = Command {
            command_id: command_id.to_owned(),
            thread_id: child_id.to_owned(),
            kind: Kind::QueuedRunCancel {
                run_id: run_id.to_owned(),
            },
        };
        refusal(self.dispatch_command(command, None).await).map_or(Ok(()), Err)
    }

    /// `stopDelegatedTasks`: each child of the thread's delegated tasks that still works stops,
    /// then the tasks it delegated in turn. A failure stops nothing else from stopping; the first
    /// is answered.
    pub(crate) fn stop_delegated_tasks<'a>(
        self: &'a Arc<Self>,
        thread_id: &'a str,
        command_id: &'a str,
        reason: Option<&'a str>,
        limit: Option<&'a Limit>,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            let (this, thread) = (self.clone(), thread_id.to_owned());
            let children = tokio::task::spawn_blocking(move || {
                this.db
                    .read(|transaction| stopped_children(transaction, &thread))
            })
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
            let mut failures = Vec::new();
            for (child, should_stop, delegates) in children {
                if should_stop {
                    let command = Command {
                        command_id: format!("{command_id}:stop:{child}"),
                        thread_id: child.clone(),
                        kind: Kind::Stop {
                            reason: reason.map(str::to_owned),
                            stop_delegated: false,
                            cancels: None,
                        },
                    };
                    if let Some(error) =
                        refusal(self.dispatch_command(command, limit.cloned()).await)
                    {
                        tracing::warn!(parent = thread_id, child, %error, "a delegated task did not stop");
                        failures.push(error);
                    }
                }
                if delegates
                    && let Err(error) = self
                        .stop_delegated_tasks(&child, command_id, reason, limit)
                        .await
                {
                    failures.push(error);
                }
            }
            failures.into_iter().next().map_or(Ok(()), Err)
        })
    }
}

/// The children of a thread's delegated tasks, once each: whether it still works
/// (`childNeedsStop`) and whether it delegated tasks of its own.
fn stopped_children(
    transaction: &rusqlite::Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Vec<(String, bool, bool)>> {
    let mut children: Vec<(String, bool, bool)> = Vec::new();
    for task in completion::tasks_of(transaction, thread_id)? {
        let (Some("app_owned"), Some(child)) =
            (text(&task, "origin"), text(&task, "childThreadId"))
        else {
            continue;
        };
        let active = matches!(
            text(&task, "status"),
            Some("pending" | "running" | "waiting")
        );
        if let Some(known) = children.iter_mut().find(|(known, _, _)| known == child) {
            known.1 |= active;
            continue;
        }
        let Some(Ok(thread)) = thread::read(transaction, child)? else {
            continue;
        };
        let runs = completion::runs_of(transaction, child)?;
        let works = !thread.deleted()
            && (runs.iter().any(|run| {
                matches!(
                    text(run, "status"),
                    Some("preparing" | "starting" | "running" | "queued")
                ) || at(run, "delegatedCompletion")["delivery"].is_object()
            }) || transaction
                .prepare_cached(
                    "SELECT 1 FROM orchestration_v2_projection_provider_threads \
                     WHERE thread_id = ?1 AND json_array_length(payload_json, '$.pendingBackgroundTasks') > 0",
                )?
                .exists([child])?);
        let delegates = completion::tasks_of(transaction, child)?
            .iter()
            .any(|task| text(task, "origin") == Some("app_owned"));
        children.push((child.to_owned(), active || works, delegates));
    }
    Ok(children)
}
