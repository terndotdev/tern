//! What keeps delegated tasks moving once their commands committed, as upstream's reactions to
//! run ends do: a child whose work ended gives its task the result (`finalizeAppOwnedSubagent`),
//! a wake whose run ended delivers its tasks (`finalizeDelegatedCompletionDelivery`), and a
//! claimed delivery is dispatched as the parent's wake message
//! (`offerDelegatedCompletionDelivery`, which upstream sends through the continuation service).
//! The events are followed from when the server starts or first delegates, and what a restart
//! missed is caught up first (`recoverDelegatedTasks`).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use jiff::Timestamp;
use serde_json::{Value, json};

use super::completion::{self, at, text};
use crate::threads::command::{Command, Kind};
use crate::threads::thread::{self, iso};
use crate::threads::{Answer, Threads, commit, control};
use crate::turns::ids;
use crate::turns::intake::Message;

/// A committed event the reactions follow: its sequence, thread, type, payload id and status.
type Followed = (i64, String, String, Option<String>, Option<String>);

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
            .await;
            let Ok(Ok(mut cursor)) = cursor else {
                tracing::warn!("the delegated tasks' events could not be followed");
                this.delegations_followed.store(false, Ordering::SeqCst);
                return;
            };
            this.recover_delegations().await;
            while changes.changed().await.is_ok() {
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
                for (sequence, thread_id, kind, id, status) in events {
                    cursor = sequence;
                    this.react_to_delegation(&thread_id, &kind, id.as_deref(), status.as_deref())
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
                     json_extract(payload_json, '$.status') FROM orchestration_events \
                     WHERE sequence > ?1 \
                       AND event_type IN ('run.updated', 'provider-thread.updated', 'subagent.updated') \
                     ORDER BY sequence",
                )?
                .query_map([cursor], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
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
    ) {
        let ended = kind == "run.updated"
            && matches!(
                status,
                Some("completed" | "failed" | "cancelled" | "interrupted" | "rolled_back")
            );
        if ended && let Some(run_id) = id {
            self.finish_delegated_wake(thread_id, run_id).await;
        }
        // A child's task ends with its last run, or with the work that run left: background
        // tasks its provider thread reports, and tasks it delegated in turn.
        if ids::is_delegated_task_thread(thread_id)
            && (ended || status == Some("waiting") || kind != "run.updated")
        {
            self.sync_delegated_child(thread_id).await;
        }
    }

    /// `recoverDelegatedTasks`: the tasks whose child ended while the server was down get their
    /// results, and the wakes still owed are dispatched or delivered.
    async fn recover_delegations(self: &Arc<Self>) {
        let this = self.clone();
        let read = tokio::task::spawn_blocking(move || {
            this.db.snapshot(|snapshot| {
                let children = snapshot
                    .prepare(
                        "SELECT DISTINCT child_thread_id FROM orchestration_v2_projection_subagents \
                         WHERE origin = 'app_owned' AND child_thread_id IS NOT NULL \
                           AND (status IN ('pending', 'running', 'waiting') OR result IS NULL)",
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
        .await;
        let (children, cohorts) = match read {
            Ok(Ok(read)) => read,
            Ok(Err(error)) => {
                tracing::warn!(%error, "the delegated tasks could not be recovered");
                return;
            }
            Err(_) => return,
        };
        for child in children {
            self.sync_delegated_child(&child).await;
        }
        for (thread_id, run_id) in cohorts {
            self.recover_wake(&thread_id, &run_id).await;
        }
    }

    /// A cohort's wake that ended while the server was down delivers its tasks; one never
    /// dispatched is dispatched.
    async fn recover_wake(self: &Arc<Self>, thread_id: &str, parent_run_id: &str) {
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
        .await;
        match wake_run {
            Ok(Ok(Some(wake_run))) => {
                let ended = matches!(
                    text(&wake_run, "status"),
                    Some("completed" | "failed" | "cancelled" | "interrupted" | "rolled_back")
                );
                if ended && let Some(run_id) = text(&wake_run, "id") {
                    self.finish_delegated_wake(thread_id, run_id).await;
                }
            }
            Ok(Ok(None)) => self.offer_delivery(thread_id, parent_run_id).await,
            Ok(Err(error)) => {
                tracing::warn!(%error, thread = thread_id, "a delegated wake could not be read")
            }
            Err(_) => {}
        }
    }

    /// `finalizeAppOwnedSubagent`: the child's task takes its result once its work is done, the
    /// finished delegate's session is let go, and the parent's wake goes out when it is due.
    pub(crate) async fn sync_delegated_child(self: &Arc<Self>, child_id: &str) {
        let (this, child) = (self.clone(), child_id.to_owned());
        let synced = tokio::task::spawn_blocking(move || {
            let finalized = this
                .db
                .write(|transaction| completion::finalize(transaction, &child, &now()))?;
            if finalized.is_some() {
                this.db.write(|transaction| {
                    for (command_id, plan) in completion::release_plans(transaction, &child)? {
                        commit(
                            transaction,
                            &command_id,
                            &child,
                            "provider-session.detach",
                            &plan,
                        )?;
                    }
                    Ok::<_, rusqlite::Error>(())
                })?;
            }
            Ok::<_, rusqlite::Error>(finalized)
        })
        .await;
        match synced {
            Ok(Ok(Some(finalized))) => {
                self.run_effects_later(child_id);
                if let Some(run_id) = finalized.offer {
                    self.offer_delivery(&finalized.parent_id, &run_id).await;
                }
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => {
                tracing::warn!(%error, child = child_id, "a delegated task's result was not recorded");
            }
            Err(error) => {
                tracing::warn!(%error, child = child_id, "a delegated task's result was not recorded");
            }
        }
    }

    async fn finish_delegated_wake(self: &Arc<Self>, thread_id: &str, run_id: &str) {
        let (this, thread, run) = (self.clone(), thread_id.to_owned(), run_id.to_owned());
        let finished = tokio::task::spawn_blocking(move || {
            this.db
                .write(|transaction| completion::finish_wake(transaction, &thread, &run, &now()))
        })
        .await;
        match finished {
            Ok(Ok(Some(Some(parent_run)))) => self.offer_delivery(thread_id, &parent_run).await,
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                tracing::warn!(%error, thread = thread_id, run = run_id, "a delegated wake was not delivered");
            }
            Err(_) => {}
        }
    }

    /// `offerDelegatedCompletionDelivery`: the wake the cohort of `parent_run_id` reserved,
    /// dispatched as the thread's message unless it was already, or no longer can be.
    pub(crate) async fn offer_delivery(self: &Arc<Self>, thread_id: &str, parent_run_id: &str) {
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
        .await;
        let (message_id, generation, task_ids) = match due {
            Ok(Ok(Some(due))) => due,
            Ok(Ok(None)) | Err(_) => return,
            Ok(Err(error)) => {
                tracing::warn!(%error, thread = thread_id, "a delegated wake could not be read");
                return;
            }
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
        if let Some(error) = refusal(self.dispatch_command(command, None).await) {
            tracing::warn!(thread = thread_id, %error, "a delegated task's wake was not dispatched");
        }
    }
}
