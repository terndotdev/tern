//! Stopping a local server's process group.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::util::{CommandFailure, LockExt, output_within};

use super::{PS_TIMEOUT, PortDiscovery, StopLocalServerError};

const STOP_POLL_INTERVAL: Duration = Duration::from_millis(250);

const STOP_GRACE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug)]
pub struct ProcessTableRow {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: i32,
}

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

pub fn stoppable_process_group(
    table: &HashMap<u32, ProcessTableRow>,
    pid: u32,
    server_pid: u32,
    launcher_pid: Option<u32>,
) -> Option<i32> {
    let group = table.get(&pid)?.pgid;
    if group <= 1 {
        return None;
    }
    let mut guarded = HashSet::from([server_pid]);
    if let Some(launcher) = launcher_pid {
        guarded.insert(launcher);
    }
    let mut parent = table.get(&server_pid).map(|r| r.ppid);
    while let Some(p) = parent {
        if p <= 1 || !guarded.insert(p) {
            break;
        }
        parent = table.get(&p).map(|r| r.ppid);
    }
    for row in table.values() {
        if row.pgid == group
            && (guarded.contains(&row.pid)
                || row.ppid == server_pid
                || launcher_pid.is_some_and(|l| row.ppid == l))
        {
            return None;
        }
    }
    Some(group)
}

/// How a server's group is asked to stop, then made to.
#[derive(Clone, Copy)]
enum Stop {
    Ask,
    Force,
}

/// Signals every process in `group`: SIGTERM to ask, SIGKILL to force.
/// Whether the group was still there.
#[cfg(unix)]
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

/// Windows has no process groups to signal; [`PortDiscovery::stop_server`]
/// says so before it gets here (#1219).
#[cfg(windows)]
fn signal_group(_group: i32, _stop: Stop) -> Result<bool, StopLocalServerError> {
    Err(StopLocalServerError::Unsupported)
}

impl PortDiscovery {
    pub async fn stop_server(
        self: &Arc<Self>,
        pid: u32,
        port: u16,
    ) -> Result<(), StopLocalServerError> {
        if cfg!(windows) {
            return Err(StopLocalServerError::Unsupported);
        }
        {
            let _guard = self.scan_lock.lock().await;
            self.socket_owners
                .lock_unpoisoned()
                .retain(|_, (owner_pid, _)| *owner_pid != pid);
        }
        self.agent_threads.lock_unpoisoned().remove(&pid);
        self.agent_scan_pending.store(true, Ordering::SeqCst);

        let listed = self
            .scan(&[])
            .await
            .into_iter()
            .any(|server| server.pid == Some(pid) && server.port == port && server.is_owned());
        if !listed {
            return Err(StopLocalServerError::NotFound);
        }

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
            if self.retain_count.load(Ordering::SeqCst) > 0 {
                self.poll_tick().await;
            }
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
                    if self.retain_count.load(Ordering::SeqCst) > 0 {
                        self.poll_tick().await;
                    }
                    return Ok(());
                }
            }
        }
        let _ = signal_group(group, Stop::Force)?;
        if self.retain_count.load(Ordering::SeqCst) > 0 {
            self.poll_tick().await;
        }
        Ok(())
    }
}
