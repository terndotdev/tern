//! A copy of the server's database without what lets anyone in, for another computer.

use std::path::Path;

use rusqlite::backup::Backup;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use tern_protocol::backup::BackupErrorReason as Reason;

use crate::{Failure, secrets};

/// Who may connect and what may run without asking. They name this computer's clients, so they
/// never leave it.
const ACCESS: [&str; 4] = [
    "auth_pairing_links",
    "auth_sessions",
    "auth_connect_devices",
    "peer_environment_links",
];
/// Also left behind: webhook deliveries, whose headers carry signatures, hook tokens, and
/// commands a person let run on the other computer.
const DROPPED: [&str; 6] = [
    "scheduled_task_webhook_deliveries",
    "scheduled_task_webhook_relay_deliveries",
    "scheduled_task_webhook_replay_keys",
    "scheduled_task_webhook_pending",
    "workflow_hooks",
    "layout_command_approvals",
];

/// What the user set up in tern rather than said in a thread: the table, what tells the user
/// which row it is, and the column. It loses its credentials as the settings do.
const SET_UP: [(&str, &str, &str); 8] = [
    ("projection_projects", "title", "scripts_json"),
    // What `projection_projects` was made from. The project above says what was left out.
    ("orchestration_events", "NULL", PROJECT_EVENT),
    ("scheduled_tasks", "title", "prompt"),
    ("workflow_triggers", "trigger_id", "tern_trigger_json"),
    ("workflow_runs", "title", "input_json"),
    ("workflow_runs", "title", "tern_definition_json"),
    ("workflow_waits", "workflow", "request_json"),
    (
        APPROVED,
        "replace(key, 'tern/definitions/', '')",
        "value_json",
    ),
];
const PROJECT_EVENT: &str = "payload_json";
/// The workflow definitions a person approved. One that changed is none, so it goes as a whole.
const APPROVED: &str = "workflow_store";

fn unreadable(error: rusqlite::Error) -> Failure {
    let full = error.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull);
    let reason = if full { Reason::Disk } else { Reason::Damaged };
    Failure::new(reason, format!("The database: {error}"))
}

/// Opens the live database only to read it.
pub fn live(path: &Path) -> Result<Connection, Failure> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags).map_err(unreadable)?;
    connection
        .busy_timeout(std::time::Duration::from_secs(5))
        .map_err(unreadable)?;
    Ok(connection)
}

/// The threads an agent works in right now.
pub fn running(connection: &Connection) -> Result<u32, Failure> {
    let sql = "SELECT COUNT(DISTINCT thread_id) FROM orchestration_v2_projection_runs \
               WHERE status IN ('preparing', 'starting', 'running', 'waiting')";
    connection
        .query_row(sql, [], |row| row.get(0))
        .map_err(unreadable)
}

pub fn refuse_running(connection: &Connection) -> Result<(), Failure> {
    match running(connection)? {
        0 => Ok(()),
        count => Err(Failure::new(
            Reason::Running,
            format!("{count} threads are still working. Wait for them or stop them first."),
        )),
    }
}

/// Copies the live database to `to` while the server goes on, takes out what lets anyone in and
/// gives where that was in what the user set up. The copy is written anew, so nothing that was
/// deleted, now or before, is left in its pages.
pub fn snapshot(live: &Connection, to: &Path) -> Result<Vec<String>, Failure> {
    let mut copy = Connection::open(to).map_err(unreadable)?;
    let pause = std::time::Duration::from_millis(50);
    Backup::new(live, &mut copy)
        .and_then(|backup| backup.run_to_completion(i32::MAX, pause, None))
        .map_err(unreadable)?;
    refuse_running(&copy)?;
    let clean = || {
        copy.pragma_update(None, "journal_mode", "DELETE")?;
        without_access(&copy)?;
        let removed = without_credentials(&copy)?;
        copy.execute_batch("VACUUM")?;
        Ok(removed)
    };
    clean().map_err(unreadable)
}

fn without_access(connection: &Connection) -> rusqlite::Result<()> {
    for table in ACCESS.iter().chain(&DROPPED) {
        connection.execute(&format!("DELETE FROM {table}"), [])?;
    }
    connection.execute(
        "UPDATE scheduled_tasks SET webhook_token = NULL, webhook_secret = NULL",
        [],
    )?;
    Ok(())
}

fn without_credentials(connection: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut removed = Vec::new();
    for (table, name, column) in SET_UP {
        let rows: Vec<(i64, Option<String>, String)> = connection
            .prepare(&format!(
                "SELECT rowid, {name}, {column} FROM {table} WHERE {column} IS NOT NULL{}",
                if column == PROJECT_EVENT {
                    " AND aggregate_kind = 'project'"
                } else {
                    ""
                }
            ))?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (row, name, text) in rows {
            let (mut at, mut value) = (column, Value::String(text));
            if column.ends_with("_json")
                && let Some(fields) = value
                    .as_str()
                    .and_then(|text| serde_json::from_str(text).ok())
            {
                (at, value) = ("", fields);
            }
            let mut found = Vec::new();
            secrets::json(&mut value, at, &mut found);
            if found.is_empty() {
                continue;
            }
            if table == APPROVED {
                connection.execute(&format!("DELETE FROM {table} WHERE rowid = ?1"), [row])?;
            } else {
                let text = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                let update = format!("UPDATE {table} SET {column} = ?1 WHERE rowid = ?2");
                connection.execute(&update, (text, row))?;
            }
            let name = name.iter();
            removed
                .extend(name.flat_map(|name| found.iter().map(move |at| format!("{name}: {at}"))));
        }
    }
    removed.sort();
    removed.dedup();
    Ok(removed)
}
