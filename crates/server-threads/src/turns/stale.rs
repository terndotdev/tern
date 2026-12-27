//! A provider turn that outlived its run: Stop settled the run before the turn opened, or the
//! turn went on after its run had ended without it. Nothing else stops such a turn, and while it
//! runs the provider works on unseen and refuses the thread's next turn. So a run stops a turn of
//! its own that opens too late (`run.rs`), and a start refused because of one stops it and starts
//! again ([`Turns::start_turn`]).

use rusqlite::Transaction;
use serde_json::{Map, Value};
use tern_server_provider::{AdapterError, Operation};
use tern_server_threads_model::turns::control::interrupt_input;

use super::{Session, Turns};

/// Whether the run is under way with this attempt.
pub(super) fn attempt_under_way(
    transaction: &Transaction<'_>,
    run_id: &str,
    attempt_id: &str,
) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
             WHERE run_id = ?1 AND json_extract(payload_json, '$.activeAttemptId') = ?2 \
               AND status IN ('starting', 'running', 'waiting'))",
        )?
        .query_row([run_id, attempt_id], |row| row.get(0))
}

impl Turns {
    /// Starts the turn with `operation`. When the session refuses it because a turn whose run has
    /// ended still runs, that turn is stopped and the start is tried once more.
    pub(super) async fn start_turn(
        &self,
        session: &Session,
        provider_thread: &Map<String, Value>,
        operation: Operation,
        input: Value,
    ) -> Result<(), AdapterError> {
        let Err(refused) = session.runtime.run(operation, input.clone()).await else {
            return Ok(());
        };
        if !self
            .stop_stale_turn(session, provider_thread, &refused)
            .await
        {
            return Err(refused);
        }
        session.runtime.run(operation, input).await.map(|_| ())
    }

    /// Stops the turn that `refused` another, when its run has ended. A turn whose run is under
    /// way is left alone. Returns whether the turn was stopped.
    async fn stop_stale_turn(
        &self,
        session: &Session,
        provider_thread: &Map<String, Value>,
        refused: &AdapterError,
    ) -> bool {
        let Some(turn) = refused.running_turn() else {
            return false;
        };
        let under_way = self
            .db
            .read(|transaction| attempt_under_way(transaction, &turn.run_id, &turn.attempt_id));
        match under_way {
            Ok(true) => return false,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(run = turn.run_id, %error, "the run of a provider turn was not read");
                return false;
            }
        }
        tracing::warn!(
            session = session.id,
            run = turn.run_id,
            turn = turn.provider_turn_id,
            "stopping a provider turn that outlived its run"
        );
        stop_ended_turn(session, provider_thread, &turn.provider_turn_id).await
    }
}

/// Stops a turn whose run has ended, with the work it left in the background, as Stop does.
/// Returns whether the provider took it.
pub(super) async fn stop_ended_turn(
    session: &Session,
    provider_thread: &Map<String, Value>,
    provider_turn_id: &str,
) -> bool {
    let input = interrupt_input(provider_thread, provider_turn_id, true, true);
    match session.runtime.run(Operation::InterruptTurn, input).await {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(
                session = session.id,
                turn = provider_turn_id,
                %error,
                "a provider turn that outlived its run was not stopped"
            );
            false
        }
    }
}
