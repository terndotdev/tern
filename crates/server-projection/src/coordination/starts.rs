//! Which thread started which, as the threads and their first messages say.

use tern_protocol::coordination::CoordinationOrigin;
use tern_protocol::ids::ThreadId;
use tern_server_store::Snapshot;

use super::forest::{Origin, Start};
use crate::shell::rows::id_list;

/// A thread, whether an agent's tools started it, and by which thread. A provider's own subagents
/// (`creationSource` `provider`) and the steps of a workflow run (`server`) are no workers: they
/// show in their thread and in their run.
const STARTS: &str = "SELECT t.thread_id,
      json_extract(t.payload_json, '$.createdBy') IS 'agent'
        AND json_extract(t.payload_json, '$.creationSource') IS 'mcp' AS started,
      json_extract(t.payload_json, '$.lineage.relationshipToParent') IS 'subagent' AS delegated,
      CASE json_extract(t.payload_json, '$.lineage.relationshipToParent') IS 'subagent'
        WHEN 1 THEN json_extract(t.payload_json, '$.lineage.parentThreadId')
        ELSE (SELECT json_extract(first.payload_json, '$.senderThreadId')
          FROM orchestration_v2_projection_messages first
            INDEXED BY orchestration_v2_projection_messages_thread_created_idx
          WHERE first.thread_id = t.thread_id AND first.role = 'user'
          ORDER BY first.created_at, first.message_id
          LIMIT 1)
      END AS starter
    FROM orchestration_v2_projection_threads t
    WHERE ";

/// The starts of the threads that are neither archived nor deleted and that an agent started.
pub(super) fn present(snapshot: &Snapshot<'_>) -> rusqlite::Result<Vec<Start>> {
    let sql = format!(
        "{STARTS} t.deleted_at IS NULL AND t.archived_at IS NULL AND started
         ORDER BY t.thread_id"
    );
    let mut statement = snapshot.prepare_cached(&sql)?;
    statement.query_map([], read)?.collect()
}

/// The starts of `threads`, archived and deleted ones included, whose workers may still be there.
pub(super) fn of(snapshot: &Snapshot<'_>, threads: &[ThreadId]) -> rusqlite::Result<Vec<Start>> {
    let ids: Vec<String> = threads.iter().map(|id| id.0.clone()).collect();
    let sql = format!("{STARTS} t.thread_id IN (SELECT value FROM json_each(?1))");
    let mut statement = snapshot.prepare_cached(&sql)?;
    statement.query_map([id_list(&ids)], read)?.collect()
}

fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Start> {
    let thread = ThreadId(row.get(0)?);
    let starter = row.get::<_, Option<String>>(3)?.map(ThreadId);
    let origin = match (row.get(1)?, starter) {
        (false, _) => Origin::Person,
        (true, None) => Origin::NotSaid,
        (true, Some(by)) => Origin::Agent(
            by,
            match row.get(2)? {
                true => CoordinationOrigin::Delegated,
                false => CoordinationOrigin::Launched,
            },
        ),
    };
    Ok(Start { thread, origin })
}
