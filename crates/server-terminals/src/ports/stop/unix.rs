//! Stopping a server's process group with signals.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use super::{ProcessTableRow, stoppable_process_group};
use crate::ports::{PS_TIMEOUT, StopLocalServerError};
use crate::util::{CommandFailure, output_within};

const STOP_POLL_INTERVAL: Duration = Duration::from_millis(250);

const STOP_GRACE: Duration = Duration::from_secs(3);

async fn read_process_table() -> Result<HashMap<u32, ProcessTableRow>, StopLocalServerError> {
    let mut cmd = tokio::process::Command::new("ps");
    cmd.args(["-A", "-o", "pid=,ppid=,pgid="]);
    let output = output_within(&mut cmd, PS_TIMEOUT)
        .await
        .map_err(|failure| {
            StopLocalServerError::SignalFailed(match failure {
                CommandFailure::TimedOut => "ps timed out".to_owned(),
                CommandFailure::Io(e) => e.to_string(),
            })
        })?;
    if !output.status.success() {
        return Err(StopLocalServerError::SignalFailed(
            "ps exited with error".to_owned(),
        ));
    }
    Ok(parse_process_table(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

fn parse_process_table(raw: &str) -> HashMap<u32, ProcessTableRow> {
    let mut rows = HashMap::new();
    for line in raw.lines() {
        let mut cols = line.split_whitespace();
        if let (Some(Ok(pid)), Some(Ok(ppid)), Some(Ok(pgid))) = (
            cols.next().map(str::parse::<u32>),
            cols.next().map(str::parse::<u32>),
            cols.next().map(str::parse::<i32>),
        ) {
            rows.insert(pid, ProcessTableRow { pid, ppid, pgid });
        }
    }
    rows
}

/// How a server's group is asked to stop, then made to.
#[derive(Clone, Copy)]
enum Stop {
    Ask,
    Force,
}

/// Signals every process in `group`: SIGTERM to ask, SIGKILL to force.
/// Whether the group was still there.
fn signal_group(group: i32, stop: Stop) -> Result<bool, StopLocalServerError> {
    use nix::sys::signal::{Signal, kill};
    let signal = match stop {
        Stop::Ask => Signal::SIGTERM,
        Stop::Force => Signal::SIGKILL,
    };
    match kill(nix::unistd::Pid::from_raw(-group), signal) {
        Ok(()) => Ok(true),
        Err(nix::errno::Errno::ESRCH) => Ok(false),
        Err(err) => Err(StopLocalServerError::SignalFailed(err.to_string())),
    }
}

/// Asks the group of server `pid` to stop, then makes it. The group already leaves out the shell
/// of the server's `_terminal`.
pub(super) async fn stop(
    pid: u32,
    _terminal: Option<&HashSet<u32>>,
) -> Result<(), StopLocalServerError> {
    let table = read_process_table().await?;
    if !table.contains_key(&pid) {
        return Ok(());
    }
    let Some(group) = stoppable_process_group(&table, pid, std::process::id(), None) else {
        return Err(StopLocalServerError::SharedGroup);
    };
    let members: Vec<u32> = table
        .values()
        .filter(|row| row.pgid == group)
        .map(|row| row.pid)
        .collect();

    if !signal_group(group, Stop::Ask)? {
        return Ok(());
    }
    let deadline = Instant::now() + STOP_GRACE;
    while Instant::now() < deadline {
        tokio::time::sleep(STOP_POLL_INTERVAL).await;
        if let Ok(current) = read_process_table().await {
            let alive = members
                .iter()
                .any(|member| current.get(member).is_some_and(|r| r.pgid == group));
            if !alive {
                return Ok(());
            }
        }
    }
    signal_group(group, Stop::Force).map(drop)
}
