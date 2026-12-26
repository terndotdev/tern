//! Use the same partial indexes as runtime recovery. A provider can ask a
//! nonblocking question (answer by message) while continuing to work. A real
//! approval wait also leaves the proposed tool itself marked as running.

use rusqlite::Transaction;

pub(super) fn working(tx: &Transaction<'_>) -> rusqlite::Result<bool> {
    tx.prepare_cached(
        "WITH blocked AS MATERIALIZED (
           SELECT q.thread_id, n.run_id, q.node_id, n.parent_node_id
           FROM orchestration_v2_projection_runtime_requests q
           LEFT JOIN orchestration_v2_projection_nodes n ON n.node_id = q.node_id
           WHERE q.status = 'pending'
             AND json_extract(q.payload_json, '$.responseCapability.type') IS NOT 'message'
         )
         SELECT EXISTS (
           SELECT 1 FROM orchestration_v2_projection_runs r
           WHERE r.status IN ('queued', 'preparing', 'starting', 'running', 'waiting')
             AND r.status IN ('preparing', 'starting', 'running')
             AND NOT EXISTS (
               SELECT 1 FROM blocked b WHERE b.thread_id = r.thread_id
                 AND (b.run_id IS NULL OR b.run_id = r.run_id)
             )
             AND NOT EXISTS (
               SELECT 1 FROM orchestration_v2_projection_turn_items card
               WHERE card.thread_id = r.thread_id AND card.run_id = r.run_id
                 AND card.type IN ('secret_request', 'link_request') AND card.status = 'waiting'
             )
         ) OR EXISTS (
           SELECT 1 FROM orchestration_v2_projection_provider_threads p
           WHERE CASE WHEN json_valid(p.payload_json)
             THEN json_array_length(p.payload_json, '$.pendingBackgroundTasks') > 0
             ELSE 0 END
             AND EXISTS (
               SELECT 1 FROM json_each(p.payload_json, '$.pendingBackgroundTasks') task
               WHERE json_extract(task.value, '$.kind') IS NOT 'monitor'
             )
         ) OR EXISTS (
           SELECT 1 FROM orchestration_v2_projection_turn_items i
           LEFT JOIN orchestration_v2_projection_runs r ON r.run_id = i.run_id
           WHERE i.type IN ('command_execution', 'dynamic_tool', 'subagent')
             AND i.status IN ('pending', 'running', 'waiting')
             AND i.status = 'running' AND r.status IS NOT 'rolled_back'
             AND json_extract(i.payload_json, '$.monitor') IS NOT 1
             AND NOT (i.type = 'dynamic_tool' AND json_extract(i.payload_json, '$.input.persistent') IS 1)
             AND NOT (i.type = 'subagent' AND json_extract(i.payload_json, '$.origin') IS 'app_owned')
             AND NOT EXISTS (
               SELECT 1 FROM blocked b WHERE b.thread_id = i.thread_id
                 AND (b.node_id = i.node_id OR b.parent_node_id = i.node_id)
             )
         )",
    )?.query_row([], |row| row.get(0))
}
