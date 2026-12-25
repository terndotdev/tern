//! Steps that wait for something outside the server, such as a pull request's checks, kept in
//! upstream's `workflow_waits` beside the [questions](super::questions), so a run goes on waiting
//! across restarts of the server.
//!
//! - A wait is written with its step's attempt and the run's waiting status in one transaction, and
//!   the run lets go. What the engine looks at is its [`Watch`] (upstream's `watch_json`), with
//!   what the looks so far came to and when the wait is over.
//! - The engine looks at every open wait in a loop of its own ([`Engine::look_at_waits`]), so
//!   neither the run nor a sweep is held up by an answer that takes long. A server that starts
//!   again goes on from what is kept.
//! - A look that ends the wait completes the step, and the run goes on. One that keeps failing fails
//!   the step, whose run then rests as a retryable step's does ([`super::engine::RESUME_AFTER`]).
//! - A paused run is not looked at for. Cancelling a run ends its waits.

use std::sync::Arc;

use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};
use tern_server_workflow_model::pull_request::{Look, Watch};

use super::builtin;
use super::engine::{Engine, StepOutcome, stuck};
use super::plan::PlanStep;
use super::store::{Json, StoreError, WorkflowStore, count, live, start_step};
use super::{RunStatus, StepKind};

/// An open wait of a run that goes on.
#[derive(Debug, Clone)]
struct Wait {
    run_id: String,
    step: String,
    /// The step's attempt that waits.
    attempt: u32,
    /// Names this wait, and no later one of the step.
    token: String,
    watch: Watch,
}

/// The open waits, of the run's `step` alone when one is named. One whose step no longer runs was
/// left by a server that stopped before it could close it.
const OPEN: &str = "SELECT w.run_id, w.name, s.attempts, w.token, w.watch_json \
     FROM workflow_waits w \
     JOIN workflow_runs r ON r.run_id = w.run_id \
     JOIN workflow_steps s ON s.run_id = w.run_id AND s.name = w.name \
     WHERE w.watch_json IS NOT NULL AND w.signalled_at IS NULL \
       AND r.ended_at IS NULL AND s.status = 'running'";

fn is_waiting(transaction: &Transaction<'_>, run_id: &str, step: &str) -> rusqlite::Result<bool> {
    let open = format!("{OPEN} AND w.run_id = ?1 AND w.name = ?2");
    let found = transaction
        .prepare_cached(&open)?
        .query_row([run_id, step], |_| Ok(()))
        .optional()?;
    Ok(found.is_some())
}

impl WorkflowStore {
    /// Has the run's step wait for what `watch` says, unless it does already. `false` while the run
    /// is paused, when nothing starts.
    fn wait_opened(&self, run_id: &str, step: &str, watch: &Watch) -> Result<bool, StoreError> {
        let at = self.stamp();
        self.write(|transaction| {
            if live(transaction, run_id)? == RunStatus::Paused {
                return Ok(false);
            }
            if is_waiting(transaction, run_id, step)? {
                return Ok(true);
            }
            start_step(transaction, run_id, step, StepKind::Wait, &at)?;
            transaction
                .prepare_cached("DELETE FROM workflow_waits WHERE run_id = ?1 AND name = ?2")?
                .execute([run_id, step])?;
            transaction
                .prepare_cached(
                    "INSERT INTO workflow_waits (run_id, name, workflow, token, schema_json, \
                     watch_json, opened_at) \
                     SELECT run_id, ?2, workflow, ?3, '{}', ?4, ?5 FROM workflow_runs \
                     WHERE run_id = ?1",
                )?
                .execute(params![
                    run_id,
                    step,
                    uuid::Uuid::new_v4().to_string(),
                    json!(watch).to_string(),
                    at,
                ])?;
            Ok(true)
        })
    }

    /// The waits to look at now. One of a paused run waits until that goes on.
    fn waits_due(&self) -> Result<Vec<Wait>, StoreError> {
        let now = self.now();
        let open: Vec<(String, String, u32, String, Json)> = self.snapshot(|transaction| {
            transaction
                .prepare_cached(&format!(
                    "{OPEN} AND r.status != 'paused' ORDER BY w.opened_at, w.rowid"
                ))?
                .query_map([], |row| {
                    let attempt = count(row, 2)?;
                    Ok((row.get(0)?, row.get(1)?, attempt, row.get(3)?, row.get(4)?))
                })?
                .collect::<rusqlite::Result<_>>()
        })?;
        let open = open
            .into_iter()
            .filter_map(|(run_id, step, attempt, token, Json(watch))| {
                // One a newer tern wrote keeps none of the others back.
                let watch = serde_json::from_value(watch)
                    .inspect_err(|error| {
                        tracing::warn!(run = run_id, step, %error, "a workflow's wait cannot be read");
                    })
                    .ok()?;
                Some(Wait {
                    run_id,
                    step,
                    attempt,
                    token,
                    watch,
                })
            });
        Ok(open.filter(|wait| wait.watch.next <= now).collect())
    }

    /// Keeps what a look came to, while the wait is still the one that was looked at.
    fn wait_kept(&self, wait: &Wait) -> Result<(), StoreError> {
        self.note(|transaction| {
            transaction
                .prepare_cached("UPDATE workflow_waits SET watch_json = ?2 WHERE token = ?1")?
                .execute([&wait.token, &json!(wait.watch).to_string()])?;
            Ok(())
        })
    }

    fn wait_closed(&self, token: &str) -> Result<(), StoreError> {
        self.note(|transaction| {
            transaction
                .prepare_cached("DELETE FROM workflow_waits WHERE token = ?1")?
                .execute([token])?;
            Ok(())
        })
    }
}

impl Engine {
    /// Has the wait step wait, unless it does already; the loop that looks drives the run again.
    /// `false` when the run paused instead.
    pub(super) async fn wait(
        self: &Arc<Self>,
        run_id: &str,
        step: &PlanStep,
        input: &Map<String, Value>,
    ) -> Result<bool, StoreError> {
        let watch = match builtin::watched(&step.operation, input, self.store().now()) {
            Ok(watch) => watch,
            Err(why) => {
                let detail = format!(
                    "Step {} cannot wait, because {why} This is a problem in tern: cancel the \
                     run, and report the problem.",
                    step.id
                );
                self.paused(run_id, detail, true).await?;
                return Ok(false);
            }
        };
        let (id, name) = (run_id.to_owned(), step.id.clone());
        self.store()
            .blocking(move |store| store.wait_opened(&id, &name, &watch))
            .await
    }

    /// Looks at what the open waits are for, as far as they are due, and goes on with the runs of
    /// those that are over. One that fails keeps none of the others back. Nothing while workflows
    /// are off.
    pub async fn look_at_waits(self: &Arc<Self>) -> Result<(), StoreError> {
        if !self.enabled() {
            return Ok(());
        }
        for mut wait in self.store().blocking(|store| store.waits_due()).await? {
            let found = self.look_for(wait.watch.clone()).await;
            let look = wait.watch.looked(found, self.store().now());
            let run_id = wait.run_id.clone();
            match self.looked_for(wait, look).await {
                Ok(true) => self.went_on(&run_id),
                Ok(false) => {}
                Err(error) => stuck(&run_id, &error),
            }
        }
        Ok(())
    }

    /// Records what the `look` means for the `wait`. `true` once that is over.
    async fn looked_for(&self, wait: Wait, look: Look) -> Result<bool, StoreError> {
        let outcome = match look {
            Look::Waits => {
                let kept = self.store().blocking(move |store| store.wait_kept(&wait));
                return kept.await.map(|()| false);
            }
            Look::Ends(came) => StepOutcome::Done {
                output: json!({
                    "result": came.result, "text": came.text, "commit": came.commit,
                    "url": wait.watch.url,
                }),
                said: None,
            },
            Look::Unread(why) => StepOutcome::Failed(why),
        };
        let Wait {
            run_id,
            step,
            attempt,
            token,
            ..
        } = wait;
        self.record(&run_id, &step, true, attempt, outcome).await?;
        let closed = self
            .store()
            .blocking(move |store| store.wait_closed(&token));
        closed.await.map(|()| true)
    }
}
