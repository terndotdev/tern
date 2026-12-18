//! Side chats: the thread `/side` and `/btw` open beside another, a fork of it (`sideChat` in
//! its lineage) that shares its worktree. Its first message carries what the main thread did
//! since the side chat's starting point, as `tern-server-threads-model`'s `turns::side_chat`
//! decides from the parent's records read here (`prepareSideChatContext`). The context rides
//! ahead of the provider prompt, never replayed as budgeted history (`isSideChatContextHandoff`),
//! and waits for a turn that sends a prompt.

use rusqlite::Transaction;
use serde_json::{Map, Value};
use tern_server_threads_model::turns::side_chat as decide;

use super::fork::{inherited_items, run_items, visible_items};
use super::ids;
use super::rollback::records;

pub use tern_server_threads_model::turns::side_chat::{Prepare, is_context_handoff, is_side_chat};

type Record = Map<String, Value>;

/// What a side chat's context reads of its parent, in the transaction its first message is
/// decided in.
struct Store<'a, 'b>(&'a Transaction<'b>);

impl decide::Reads for Store<'_, '_> {
    type Error = rusqlite::Error;

    fn runs(&mut self, thread_id: &str) -> rusqlite::Result<Vec<Record>> {
        records(
            self.0,
            "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
             ORDER BY ordinal ASC",
            [thread_id],
        )
    }

    fn attempts(&mut self, thread_id: &str) -> rusqlite::Result<Vec<Record>> {
        records(
            self.0,
            "SELECT payload_json FROM orchestration_v2_projection_run_attempts WHERE thread_id = ?1 \
             ORDER BY run_id ASC, attempt_ordinal ASC",
            [thread_id],
        )
    }

    fn imported(&mut self, thread_id: &str) -> rusqlite::Result<bool> {
        Ok(crate::threads::thread::read(self.0, thread_id)?
            .and_then(Result::ok)
            .is_some_and(|parent| parent.text("historyOrigin") == Some("v1_import")))
    }

    fn inherited_items(&mut self, thread_id: &str) -> rusqlite::Result<Vec<Record>> {
        inherited_items(self.0, thread_id)
    }

    fn run_items(
        &mut self,
        thread_id: &str,
        run_ids: &[&str],
        imported: bool,
    ) -> rusqlite::Result<Vec<Record>> {
        run_items(self.0, thread_id, run_ids, imported)
    }

    fn visible(&mut self, runs: &[Record], attempts: &[Record], items: Vec<Record>) -> Vec<Record> {
        visible_items(runs, attempts, items)
    }
}

/// The side chat's context handoff (`prepareSideChatContext`), named for the instance its
/// context comes from.
pub fn prepare(transaction: &Transaction<'_>, input: Prepare<'_>) -> rusqlite::Result<Value> {
    let (thread_id, to_instance) = (input.thread_id, input.to_provider_instance_id);
    decide::prepare(&mut Store(transaction), input, |from_instance| {
        ids::allocate_context_handoff(thread_id, from_instance, to_instance)
    })
}
