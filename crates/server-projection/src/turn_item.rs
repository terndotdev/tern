//! `orchestration.getTurnItem`: one turn item, read from the
//! projection and sent as upstream sends it.
//!
//! Upstream reads the row's `payload_json`, decodes it with
//! `OrchestrationV2TurnItemJson`, bounds its long fields with
//! `projectTurnItemForDetail` (`orchestration-v2/WireProjection.ts`) and
//! encodes it with `OrchestrationV2TurnItem`. Rust does the same for the
//! three item types tern fetches (`command_execution`, `file_change` and
//! `dynamic_tool`, see `needs_fetch` in `tern-conversation`) and refuses
//! every other type, so it ports only what tern needs. Those decisions are
//! `tern-server-projection-model`'s `turn_item`; this module reads the row.
//!
//! Before it reads, upstream imports a V1 thread's transcript when its import
//! is pending (`ensureProjectionTranscript` in
//! `ThreadManagementService.ts`); own mode does that first (`own::legacy`).

use rusqlite::OptionalExtension;

use tern_server_store::Snapshot;

pub(crate) use tern_server_projection_model::turn_item::{
    FORMER_MCP_APP_OUTPUT_KEY, MCP_APP_OUTPUT_KEY, mcp_app_entry, mcp_app_reference,
};
pub use tern_server_projection_model::turn_item::{Input, Row, answer, detail, truncate};

/// Reads the row in one snapshot, after the same import check upstream
/// makes.
pub fn read(snapshot: &Snapshot<'_>, input: &Input) -> rusqlite::Result<Row> {
    let pending = snapshot
        .prepare_cached(
            "SELECT transcript_imported_at IS NULL FROM orchestration_v2_legacy_imports \
             WHERE thread_id = ?1 LIMIT 1",
        )?
        .query_row([&input.thread_id], |row| row.get::<_, bool>(0))
        .optional()?;
    if pending == Some(true) {
        return Ok(Row::ImportPending);
    }
    let payload = snapshot
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE turn_item_id = ?1 AND thread_id = ?2",
        )?
        .query_row([&input.item_id, &input.thread_id], |row| {
            row.get::<_, String>(0)
        })
        .optional()?;
    Ok(payload.map_or(Row::Missing, Row::Payload))
}
