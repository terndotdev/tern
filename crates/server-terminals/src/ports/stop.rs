//! Stopping a local server with what runs beside it: its process group, and on Windows, which has
//! none, the command it belongs to in its terminal.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::process::ProcessTable;
use crate::util::LockExt;

use super::{PortDiscovery, StopLocalServerError};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

#[derive(Clone, Copy, Debug)]
pub struct ProcessTableRow {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: i32,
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

/// The command server `pid` belongs to in a terminal whose processes are `terminal`: the program
/// its shell started, such as the `npm` a development server runs under. `None` when `pid` is the
/// shell or is not in the terminal.
pub fn terminal_command(table: &ProcessTable, pid: u32, terminal: &HashSet<u32>) -> Option<u32> {
    let parent = |pid: u32| {
        table
            .children_by_parent
            .iter()
            .find(|(parent, children)| terminal.contains(parent) && children.contains(&pid))
            .map(|(parent, _)| *parent)
    };
    // The server first, and the shell, which nothing in the terminal started, last.
    let mut above = vec![pid];
    while let Some(parent) = parent(*above.last()?) {
        if above.contains(&parent) {
            return None;
        }
        above.push(parent);
    }
    let shell = above.pop()?;
    let command = above.pop()?;
    // Git's `bin\bash.exe` only starts the bash the terminal shows.
    let is_shell = table.command_by_pid.get(&command) == table.command_by_pid.get(&shell);
    match above.pop() {
        Some(started) if is_shell => Some(started),
        _ => Some(command),
    }
}

impl PortDiscovery {
    pub async fn stop_server(
        self: &Arc<Self>,
        pid: u32,
        port: u16,
    ) -> Result<(), StopLocalServerError> {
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
            .find(|server| server.pid == Some(pid) && server.port == port && server.is_owned());
        let Some(listed) = listed else {
            return Err(StopLocalServerError::NotFound);
        };
        let terminal = listed.terminal.and_then(|owner| {
            self.terminal_processes
                .lock_unpoisoned()
                .values()
                .find(|registered| registered.owner == owner)
                .map(|registered| registered.process_ids.clone())
        });

        platform::stop(pid, terminal.as_ref()).await?;
        if self.retain_count.load(Ordering::SeqCst) > 0 {
            self.poll_tick().await;
        }
        Ok(())
    }
}
