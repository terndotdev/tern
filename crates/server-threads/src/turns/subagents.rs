//! Ending provider-native subagents from their stored rows, when nothing will report on them any
//! more: Stop, a lost process, a restart. What ends and how is `tern-server-threads-model`'s
//! `turns::subagents`, decided from the rows read here in the transaction that commits it.

use std::collections::HashSet;

use rusqlite::{Transaction, params};
use serde_json::{Map, Value};
use tern_server_threads_model::turns::subagents as decide;

use super::rollback::records;
use crate::threads::decide::Event;

pub(crate) use tern_server_threads_model::turns::subagents::{
    Dying, active, owning_session, same_task, stoppable,
};

type Record = Map<String, Value>;

/// The rows ending native subagents reads, in the transaction that commits the events.
struct Store<'a, 'b>(&'a Transaction<'b>);

impl decide::Reads for Store<'_, '_> {
    type Error = rusqlite::Error;

    fn subagent(&mut self, subagent_id: &str) -> rusqlite::Result<Option<Record>> {
        read(self.0, subagent_id)
    }

    fn node(&mut self, node_id: &str) -> rusqlite::Result<Option<Record>> {
        Ok(records(
            self.0,
            "SELECT payload_json FROM orchestration_v2_projection_nodes WHERE node_id = ?1",
            [node_id],
        )?
        .pop())
    }

    fn open_subagent_item(
        &mut self,
        thread_id: &str,
        subagent_id: &str,
    ) -> rusqlite::Result<Option<Record>> {
        Ok(records(
            self.0,
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND type = 'subagent' \
               AND json_extract(payload_json, '$.subagentId') = ?2 \
               AND status IN ('pending', 'running', 'waiting') LIMIT 1",
            params![thread_id, subagent_id],
        )?
        .pop())
    }

    fn open_runless_root_turns(&mut self, thread_id: &str) -> rusqlite::Result<Vec<Record>> {
        records(
            self.0,
            "SELECT payload_json FROM orchestration_v2_projection_nodes \
             WHERE thread_id = ?1 AND kind = 'root_turn' AND run_id IS NULL \
               AND status IN ('pending', 'running', 'waiting') ORDER BY rowid",
            [thread_id],
        )
    }

    fn open_runless_items(
        &mut self,
        thread_id: &str,
        node_id: &str,
    ) -> rusqlite::Result<Vec<Record>> {
        records(
            self.0,
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND node_id = ?2 AND run_id IS NULL \
               AND status IN ('pending', 'running', 'waiting') ORDER BY ordinal",
            params![thread_id, node_id],
        )
    }

    fn open_runless_provider_turns(
        &mut self,
        thread_id: &str,
        node_id: &str,
    ) -> rusqlite::Result<Vec<Record>> {
        records(
            self.0,
            "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = ?1 AND node_id = ?2 AND run_attempt_id IS NULL \
               AND status IN ('pending', 'running', 'waiting') ORDER BY ordinal",
            params![thread_id, node_id],
        )
    }

    fn thread_exists(&mut self, thread_id: &str) -> rusqlite::Result<bool> {
        self.0
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_threads \
                 WHERE thread_id = ?1)",
            )?
            .query_row([thread_id], |row| row.get(0))
    }

    fn open_runless_subagent_items(&mut self, thread_id: &str) -> rusqlite::Result<Vec<Record>> {
        records(
            self.0,
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id IS NULL AND type = 'subagent' \
               AND status IN ('pending', 'running', 'waiting') ORDER BY ordinal",
            [thread_id],
        )
    }

    fn runless_native_subagents(&mut self, thread_id: &str) -> rusqlite::Result<Vec<Record>> {
        records(
            self.0,
            "SELECT payload_json FROM orchestration_v2_projection_subagents \
             WHERE thread_id = ?1 AND origin = 'provider_native' AND run_id IS NULL \
             ORDER BY COALESCE(started_at, ''), subagent_id",
            [thread_id],
        )
    }
}

/// A stored subagent.
pub(crate) fn read(
    transaction: &Transaction<'_>,
    subagent_id: &str,
) -> rusqlite::Result<Option<Record>> {
    Ok(records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_subagents WHERE subagent_id = ?1",
        [subagent_id],
    )?
    .pop())
}

/// `endOrphanedNativeSubagent`: a native subagent that will never report, its node and its item
/// on the parent thread ended with `status`.
pub(crate) fn end_orphaned(
    transaction: &Transaction<'_>,
    subagent_id: &str,
    status: &str,
    now: &str,
    emitted: &[Event],
) -> rusqlite::Result<Vec<Event>> {
    decide::end_orphaned(&mut Store(transaction), subagent_id, status, now, emitted)
}

/// `endRunlessRootTurns`: a native subagent's thread's open runless root turns, their runless
/// items and provider turns, ended with `status`.
pub(crate) fn end_runless_root_turns(
    transaction: &Transaction<'_>,
    thread_id: &str,
    provider_instance_id: Option<&str>,
    status: &str,
    now: &str,
    emitted: &[Event],
) -> rusqlite::Result<Vec<Event>> {
    decide::end_runless_root_turns(
        &mut Store(transaction),
        thread_id,
        provider_instance_id,
        status,
        now,
        emitted,
    )
}

/// `endNativeSubagentTrees`: each native subagent interrupted with its child thread's runless
/// turns, and the subagents it started there, which a provider can record on that thread.
pub(crate) fn end_trees(
    transaction: &Transaction<'_>,
    dying: Vec<Dying>,
    child_thread_ids: &mut HashSet<String>,
    now: &str,
    events: &mut Vec<Event>,
) -> rusqlite::Result<()> {
    decide::end_trees(
        &mut Store(transaction),
        dying,
        child_thread_ids,
        now,
        events,
    )
}
