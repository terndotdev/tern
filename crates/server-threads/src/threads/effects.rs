//! The effect outbox (`EffectOutbox.ts`) and the effects own mode runs (`EffectWorker.ts`).
//!
//! A command queues its effects in its own transaction. After it commits, Rust runs the
//! thread's pending effects one at a time in the order they were queued, as upstream's worker
//! claims them (`claimableCandidatePredicate`: one effect per thread at a time, oldest first),
//! and records each as upstream does: claimed (`running`, one attempt, a lease), then
//! `succeeded` with the lease cleared.
//!
//! An effect that panics has failed: it is recorded so, or it would stay `running` and hold the
//! thread's later ones. The ones that hand the agent something end what they broke (`turns`).
//!
//! What each effect does in own mode, which has no previews or devices yet:
//!
//! - `terminal.cleanup`: stops the thread's terminals and deletes their history, in the bridge
//!   that runs them (`turns`), and closes its device sessions there.
//! - `preview.cleanup`: nothing to close (PR 13 brings previews).
//! - `provider-session.apply-thread-title`: gives the thread's live session the new title, when
//!   its driver takes one (`turns`).
//! - `provider-session.apply-model-selection`: gives the running turn's session the thread's new
//!   model, when its driver takes one while it runs (`turns`).
//! - `provider-session.detach`: takes the thread off its live session and releases it (`turns`).
//! - `attachment.cleanup`: removes a deleted thread's attachment files and their text.
//! - `provider-turn.start`: starts the run's turn through the bridge (`turns`). A turn that
//!   cannot start settles its run as failed, and the effect fails with why.
//! - `checkpoint.capture`: records the run's checkpoint (`turns`).
//! - `scheduled-tasks.cleanup`: deletes the thread's scheduled tasks and their deliveries.
//! - `thread-content.purge`: `purgeDeletedThread` (`purge`).
//! - `runtime-request.respond`: hands the recorded answer to the session that asked (`turns`). A
//!   delivery that fails sends `runtime-request.delivery.fail`, which shows it in the timeline.
//! - `provider-turn.interrupt`: stops the turn and waits for it to settle (`turns`), then sends
//!   `thread.background-work.settle`.
//! - `provider-turn.restart`: a steer's restart: stops the running turn, waits for it to
//!   settle and starts the run's new attempt (`turns`).
//! - `provider-turn.steer`: hands a steer to the running turn (`turns`). When the turn had
//!   completed first, its message is dispatched again to start a turn of its own; when the
//!   provider declined it, to queue behind the run (`steer_follow_up`).
//! - `provider-thread.rollback`: rolls the provider's conversation back to a checkpoint and
//!   marks the runs after it rolled back (`turns::rollback`). A rollback that fails sends
//!   `checkpoint.rollback.fail`, which shows the failure on the thread. Upstream retries it
//!   first, as it retries every effect; own mode tries once, as it does every effect.
//! - `provider-runtime.continue`: sends the message that continues a turn a restart cut short
//!   (`turns::continuation`).
//! - `delegated-tasks.stop`: a Stop's follow-up that stops the thread's delegated tasks, each
//!   child and the tasks it delegated in turn (`delegation`).
//! - `thread-title.generate`: generates the title through the bridge in the background and
//!   commits it (`titles`); the thread's other effects go on meanwhile, as upstream's title
//!   effects keep a lane of their own.

use std::path::Path;
use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, params};

use super::command::{Command, Kind};
use super::decide::Effect;
use super::purge;
use super::thread::iso;
use crate::db::Database;
use crate::turns::Turns;
use crate::unwind::caught_blocking;

mod steer;

/// The worker id own mode leases effects under.
const WORKER: &str = "tern-server";

fn now() -> String {
    iso(Timestamp::now().as_millisecond())
}

/// `EffectOutbox.enqueue`.
pub fn enqueue(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    effects: &[Effect],
) -> rusqlite::Result<()> {
    let now = now();
    enqueue_at(transaction, command_id, thread_id, effects, &now)
}

/// `EffectOutbox.enqueue` with `availableAt`: the effects wait until `available_at`.
pub fn enqueue_at(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    effects: &[Effect],
    available_at: &str,
) -> rusqlite::Result<()> {
    let now = now();
    for effect in effects {
        transaction
            .prepare_cached(
                "INSERT INTO orchestration_v2_effect_outbox (effect_id, command_id, thread_id, \
                 effect_type, payload_json, status, attempt_count, available_at, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 'pending', 0, ?6, ?7, ?7) \
                 ON CONFLICT(effect_id) DO NOTHING",
            )?
            .execute(params![
                effect.id,
                command_id,
                thread_id,
                effect.request["type"].as_str(),
                effect.request.to_string(),
                available_at,
                now,
            ])?;
    }
    Ok(())
}

/// `EffectOutbox.cancelUnsettled`.
pub fn cancel_unsettled(
    transaction: &Transaction<'_>,
    thread_id: &str,
    types: &[&str],
    reason: &str,
) -> rusqlite::Result<()> {
    let now = now();
    #[expect(
        clippy::expect_used,
        reason = "a slice of strings serializes to a JSON array without failure"
    )]
    let types = serde_json::to_string(types).expect("strings encode");
    transaction
        .prepare_cached(
            "UPDATE orchestration_v2_effect_outbox SET status = 'cancelled', lease_owner = NULL, \
             completed_at = ?2, updated_at = ?2, last_error = ?3 \
             WHERE thread_id = ?1 AND status IN ('pending', 'running') \
               AND effect_type IN (SELECT value FROM json_each(?4))",
        )?
        .execute(params![thread_id, now, reason, types])?;
    Ok(())
}

/// A claimed effect.
struct Claimed {
    id: String,
    command_id: String,
    kind: String,
    request: serde_json::Value,
}

/// `claimNext`, for one thread: its oldest pending effect, unless one is running.
fn claim(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<Option<Claimed>> {
    let now = now();
    transaction
        .prepare_cached(
            "UPDATE orchestration_v2_effect_outbox SET status = 'running', \
             attempt_count = attempt_count + 1, lease_owner = ?2, updated_at = ?3, last_error = NULL \
             WHERE effect_id = ( \
               SELECT candidate.effect_id FROM orchestration_v2_effect_outbox AS candidate \
               WHERE candidate.thread_id = ?1 AND candidate.status = 'pending' \
                 AND candidate.available_at <= ?3 \
                 AND NOT EXISTS ( \
                   SELECT 1 FROM orchestration_v2_effect_outbox AS active \
                   WHERE active.thread_id = candidate.thread_id \
                     AND (active.status = 'running' \
                       OR (active.status = 'pending' AND active.rowid < candidate.rowid)) \
                     AND ((candidate.effect_type = 'thread-title.generate' \
                         AND active.effect_type = 'thread-title.generate') \
                       OR (candidate.effect_type != 'thread-title.generate' \
                         AND active.effect_type != 'thread-title.generate'))) \
               ORDER BY candidate.available_at ASC, candidate.created_at ASC, candidate.effect_id ASC \
               LIMIT 1) \
             RETURNING effect_id, command_id, effect_type, payload_json",
        )?
        .query_row(params![thread_id, WORKER, now], |row| {
            Ok(Claimed {
                id: row.get(0)?,
                command_id: row.get(1)?,
                kind: row.get(2)?,
                request: serde_json::from_str(&row.get::<_, String>(3)?).unwrap_or_default(),
            })
        })
        .optional()
}

/// `EffectOutbox.succeed`.
pub(super) fn succeed(transaction: &Transaction<'_>, effect_id: &str) -> rusqlite::Result<()> {
    transaction
        .prepare_cached(
            "UPDATE orchestration_v2_effect_outbox SET status = 'succeeded', lease_owner = NULL, \
             completed_at = ?2, updated_at = ?2, last_error = NULL \
             WHERE effect_id = ?1 AND status = 'running' AND lease_owner = ?3",
        )?
        .execute(params![effect_id, now(), WORKER])?;
    Ok(())
}

/// `EffectOutbox.fail`, once an effect cannot finish.
pub(super) fn fail(
    transaction: &Transaction<'_>,
    effect_id: &str,
    error: &str,
) -> rusqlite::Result<()> {
    transaction
        .prepare_cached(
            "UPDATE orchestration_v2_effect_outbox SET status = 'failed', lease_owner = NULL, \
             completed_at = ?2, updated_at = ?2, last_error = ?3 \
             WHERE effect_id = ?1 AND status = 'running' AND lease_owner = ?4",
        )?
        .execute(params![effect_id, now(), error, WORKER])?;
    Ok(())
}

/// `ScheduledTaskService.deleteForThread`.
fn delete_scheduled_tasks(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<()> {
    transaction.execute(
        "DELETE FROM scheduled_task_webhook_deliveries \
         WHERE task_id IN (SELECT task_id FROM scheduled_tasks WHERE thread_id = ?1)",
        [thread_id],
    )?;
    transaction.execute(
        "DELETE FROM scheduled_tasks WHERE thread_id = ?1",
        [thread_id],
    )?;
    Ok(())
}

/// The effects own mode runs.
const RUNS: &[&str] = &[
    "terminal.cleanup",
    "preview.cleanup",
    "provider-session.apply-thread-title",
    "provider-session.apply-model-selection",
    "provider-session.detach",
    "attachment.cleanup",
    "scheduled-tasks.cleanup",
    "thread-content.purge",
    "provider-turn.start",
    "checkpoint.capture",
    "thread-title.generate",
    "runtime-request.respond",
    "provider-turn.interrupt",
    "provider-runtime.continue",
    "provider-turn.restart",
    "provider-turn.steer",
    "provider-thread.rollback",
    "delegated-tasks.stop",
];

/// Stops the tasks a thread delegated, for its Stop's command and reason
/// (`delegated-tasks.stop`).
pub type StopDelegated<'a> = dyn Fn(&str, Option<&str>) -> Result<(), String> + 'a;

/// Runs the thread's pending effects until none is left to claim. An effect own mode does not
/// run, which only a copied database can hold, goes back to pending and holds the ones after it,
/// as an effect upstream cannot finish does.
/// It blocks, so call it off the async threads, inside the runtime.
pub fn run(
    db: &Database,
    state_dir: &Path,
    thread_id: &str,
    turns: &Arc<Turns>,
    dispatch: &dyn Fn(&Command),
    title: &dyn Fn(super::titles::Job),
    stop_delegated: &StopDelegated<'_>,
) -> rusqlite::Result<bool> {
    let worker = Worker {
        db,
        state_dir,
        thread_id,
        turns,
        dispatch,
        stop_delegated,
    };
    // A continuation can finish without starting a run. There is then no run event
    // to trigger a second attempt at storing the delegated result.
    let mut continued = false;
    loop {
        let Some(claimed) = db.write(|transaction| claim(transaction, thread_id))? else {
            return Ok(continued);
        };
        if !RUNS.contains(&claimed.kind.as_str()) {
            tracing::warn!(
                effect = claimed.id,
                kind = claimed.kind,
                "an effect own mode does not run"
            );
            db.write(|transaction| {
                transaction.execute(
                    "UPDATE orchestration_v2_effect_outbox SET status = 'pending', \
                     attempt_count = attempt_count - 1, lease_owner = NULL WHERE effect_id = ?1",
                    [&claimed.id],
                )
            })?;
            return Ok(continued);
        }
        if claimed.kind == "thread-title.generate" {
            title(super::titles::Job {
                effect_id: claimed.id,
                command_id: claimed.command_id,
                thread_id: thread_id.to_owned(),
                kind: claimed.request["kind"].clone(),
            });
            continue;
        }
        continued |= claimed.kind == "provider-runtime.continue";
        match caught_blocking(|| worker.perform(&claimed)) {
            Ok(performed) => performed?,
            Err(panicked) => {
                tracing::error!(effect = claimed.id, "an effect panicked");
                db.write(|transaction| fail(transaction, &claimed.id, &panicked.to_string()))?;
            }
        }
    }
}

/// What runs a thread's claimed effects.
struct Worker<'a> {
    db: &'a Database,
    state_dir: &'a Path,
    thread_id: &'a str,
    turns: &'a Arc<Turns>,
    dispatch: &'a dyn Fn(&Command),
    stop_delegated: &'a StopDelegated<'a>,
}

impl Worker<'_> {
    /// Runs a claimed effect and records how it ended.
    fn perform(&self, claimed: &Claimed) -> rusqlite::Result<()> {
        let Self {
            db,
            state_dir,
            thread_id,
            turns,
            dispatch,
            stop_delegated,
        } = *self;
        let field = |key: &str| claimed.request[key].as_str().unwrap_or_default().to_owned();
        let outcome = match claimed.kind.as_str() {
            "provider-turn.start" => {
                tokio::runtime::Handle::current().block_on(turns.start(thread_id, &field("runId")))
            }
            "checkpoint.capture" => {
                turns.capture_checkpoint(thread_id, &field("runId"), &field("scopeId"))
            }
            "runtime-request.respond" => {
                let delivered = tokio::runtime::Handle::current()
                    .block_on(turns.respond(thread_id, &claimed.request));
                if delivered.is_err() {
                    // The answer stays recorded; the timeline shows that it may not have arrived.
                    dispatch(&Command {
                        command_id: format!("{}:delivery-failed", claimed.command_id),
                        thread_id: thread_id.to_owned(),
                        kind: Kind::DeliveryFail {
                            request_id: field("requestId"),
                        },
                    });
                }
                delivered
            }
            "provider-turn.interrupt" => {
                let interrupted = tokio::runtime::Handle::current()
                    .block_on(turns.interrupt(thread_id, &claimed.request));
                if interrupted.is_ok() {
                    dispatch(&Command {
                        command_id: format!("{}:background-work-settled", claimed.id),
                        thread_id: thread_id.to_owned(),
                        kind: Kind::BackgroundWorkSettle {
                            provider_thread_id: field("providerThreadId"),
                            provider_turn_id: field("providerTurnId"),
                            stopped_run_id: claimed.request["stoppedRunId"]
                                .as_str()
                                .map(str::to_owned),
                        },
                    });
                    if claimed.request["expectedRunId"].is_string() {
                        turns.start_queued(thread_id, &Default::default());
                    }
                }
                interrupted
            }
            "provider-turn.restart" => {
                let run_id = field("runId");
                tokio::runtime::Handle::current().block_on(turns.restart(
                    thread_id,
                    &run_id,
                    &claimed.request,
                ))
            }
            "provider-turn.steer" => {
                let queued = steer::deliver_steer(db, thread_id, claimed, turns.as_ref(), || {
                    tokio::runtime::Handle::current()
                        .block_on(turns.steer(thread_id, &claimed.request))
                })?;
                if queued {
                    turns.start_queued(thread_id, &Default::default());
                }
                return Ok(());
            }
            "provider-runtime.continue" => {
                let source = field("sourceRunId");
                let loss = claimed.request["processLossCount"].as_i64();
                let continues = |project: &str| turns.continues_after_restart(project);
                let now = Timestamp::now().as_millisecond();
                let message = db.read(|transaction| {
                    crate::turns::continuation::message(
                        transaction,
                        thread_id,
                        &source,
                        loss,
                        &continues,
                        now,
                    )
                })?;
                if let Some(message) = message {
                    dispatch(&Command {
                        command_id: tern_server_threads_model::turns::continuation::command_id(
                            &source,
                        ),
                        thread_id: thread_id.to_owned(),
                        kind: Kind::Message(Box::new(message)),
                    });
                }
                Ok(())
            }
            "provider-thread.rollback" => {
                let rolled = tokio::runtime::Handle::current().block_on(turns.rollback(
                    thread_id,
                    &claimed.request,
                    &claimed.command_id,
                ));
                if let Err(failed) = &rolled {
                    dispatch(&Command {
                        command_id: format!("{}:rollback-failed", claimed.command_id),
                        thread_id: thread_id.to_owned(),
                        kind: Kind::RollbackFail {
                            request_id: claimed.command_id.clone(),
                            message: failed.message.clone(),
                        },
                    });
                }
                rolled.map_err(|failed| failed.cause)
            }
            "delegated-tasks.stop" => {
                stop_delegated(&claimed.command_id, claimed.request["reason"].as_str())
            }
            "provider-session.detach" => {
                let handle = tokio::runtime::Handle::current();
                handle.block_on(turns.detach(thread_id, &field("providerSessionId")));
                // An archive or a delete revokes the thread's agent tools, live session or not.
                if claimed.request["revokeMcpCredential"] == true {
                    turns.mcp.revoke_thread(thread_id);
                }
                Ok(())
            }
            // Both run, and the first failure is the effect's, as upstream partitions them.
            "terminal.cleanup" => tokio::runtime::Handle::current().block_on(async {
                let terminals = turns.close_terminals(thread_id).await;
                let devices = turns.close_devices(thread_id).await;
                terminals.and(devices)
            }),
            "provider-session.apply-thread-title" => tokio::runtime::Handle::current()
                .block_on(turns.apply_title(thread_id, &field("title"))),
            "provider-session.apply-model-selection" => tokio::runtime::Handle::current()
                .block_on(turns.apply_model_selection(thread_id, &claimed.request)),
            "attachment.cleanup" => {
                let ids: Vec<String> = claimed.request["attachmentIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| id.as_str().map(str::to_owned))
                    .collect();
                let attachments = state_dir.join("attachments");
                crate::assets::names::cleanup(&attachments.to_string_lossy(), &ids)
                    .map_err(|error| error.to_string())
            }
            _ => Ok(()),
        };
        if let Err(error) = &outcome {
            tracing::warn!(effect = claimed.id, %error, "an effect failed");
            if claimed.kind != "checkpoint.capture" {
                return db.write(|transaction| fail(transaction, &claimed.id, error));
            }
        }
        let mut plan_queued = false;
        db.write(|transaction| {
            match claimed.kind.as_str() {
                "scheduled-tasks.cleanup" => delete_scheduled_tasks(transaction, thread_id)?,
                "thread-content.purge" => purge::purge_deleted_thread(transaction, thread_id)?,
                "checkpoint.capture" => {
                    match &outcome {
                        Ok(()) => succeed(transaction, &claimed.id)?,
                        Err(error) => fail(transaction, &claimed.id, error)?,
                    }
                    if let Some(run_id) = claimed.request["runId"].as_str() {
                        crate::turns::queue::release_unattended_holds(
                            transaction,
                            thread_id,
                            run_id,
                        )?;
                    }
                    // A completed run's queue starts once its checkpoint is recorded, or could
                    // not be: no other message would wake it. A start that changes the model is
                    // planned after this write.
                    let started = crate::turns::queue::start_next(
                        transaction,
                        thread_id,
                        &crate::turns::queue::Options {
                            ended_run_id: claimed.request["runId"].as_str().map(str::to_owned),
                            ..Default::default()
                        },
                    )?;
                    plan_queued = matches!(started, crate::turns::queue::Started::Prepare { .. });
                    return Ok(());
                }
                _ => {}
            }
            succeed(transaction, &claimed.id)
        })?;
        if plan_queued {
            turns.start_queued(thread_id, &crate::turns::queue::Options::default());
        }
        Ok(())
    }
}
