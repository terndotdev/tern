//! Stopping a server's programs on Windows, which has no signal to ask them with.

use std::collections::HashSet;

use super::terminal_command;
use crate::ports::StopLocalServerError;
use crate::process::snapshot_process_table;

/// Ends server `pid` with the command it belongs to in its `terminal`. One an agent started ends
/// with what it started only, since the programs above it lead to the agent.
pub(super) async fn stop(
    pid: u32,
    terminal: Option<&HashSet<u32>>,
) -> Result<(), StopLocalServerError> {
    let terminal = terminal.cloned();
    tokio::task::spawn_blocking(move || {
        let program = match terminal {
            Some(terminal) => {
                let table = snapshot_process_table().map_err(|error| failed(&error))?;
                if !table.command_by_pid.contains_key(&pid) {
                    return Ok(());
                }
                terminal_command(&table, pid, &terminal).ok_or(StopLocalServerError::SharedGroup)?
            }
            None => pid,
        };
        tern_server_process::end_running(program).map_err(|error| failed(&error))
    })
    .await
    .map_err(|error| failed(&error))?
}

fn failed(error: &dyn std::fmt::Display) -> StopLocalServerError {
    StopLocalServerError::SignalFailed(error.to_string())
}
