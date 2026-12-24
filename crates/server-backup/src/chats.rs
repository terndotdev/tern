//! A copy of the server's database without what lets anyone in, for another computer.

use std::path::Path;

use rusqlite::backup::Backup;
use rusqlite::{Connection, OpenFlags};
use tern_protocol::backup::BackupErrorReason as Reason;

use crate::Failure;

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

/// Copies the live database to `to` while the server goes on, and takes out what lets anyone in.
/// The copy is written anew, so nothing that was deleted, now or before, is left in its pages.
pub fn snapshot(live: &Connection, to: &Path) -> Result<(), Failure> {
    let mut copy = Connection::open(to).map_err(unreadable)?;
    let pause = std::time::Duration::from_millis(50);
    Backup::new(live, &mut copy)
        .and_then(|backup| backup.run_to_completion(i32::MAX, pause, None))
        .map_err(unreadable)?;
    refuse_running(&copy)?;
    let clean = || {
        copy.pragma_update(None, "journal_mode", "DELETE")?;
        without_access(&copy)?;
        copy.execute_batch("VACUUM")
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
