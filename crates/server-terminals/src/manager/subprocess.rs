//! Subprocess polling, activity labels and idle detection.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::process::{ProcessTable, inspect_terminal_subprocess, snapshot_process_table};
use crate::util::LockExt;

use super::TerminalManager;
use super::session::{SessionKey, SessionState, SessionStatus};

const SUBPROCESS_POLL_INTERVAL: Duration = Duration::from_millis(1_000);
const MAX_SUBPROCESS_POLL_INTERVAL: Duration = Duration::from_millis(60_000);
const QUIET_SUBPROCESS_TICKS: u32 = 30;
const STEADY_SUBPROCESS_TICKS: u32 = 5;

#[derive(Clone)]
pub(super) struct QuietState {
    pub(super) process_instance_id: u64,
    pub(super) mark: u64,
    pub(super) process_key: Option<String>,
    pub(super) idle_snapshots: u32,
}

/// A running session's process as it was when a check started.
pub(super) struct RunningProcess {
    pub(super) key: SessionKey,
    pub(super) pid: u32,
    pub(super) instance_id: u64,
    pub(super) shell: Option<String>,
    pub(super) mark: u64,
    pub(super) has_running_subprocess: bool,
}

fn poll_delay(base: Duration, failure_count: u32, elapsed: Duration) -> Duration {
    let backed_off = base
        .saturating_mul(1u32.checked_shl(failure_count.min(16)).unwrap_or(u32::MAX))
        .max(elapsed.saturating_mul(4));
    backed_off.min(MAX_SUBPROCESS_POLL_INTERVAL)
}

/// Snapshots the process table off the async workers, or `None` when it cannot be read.
pub(super) async fn process_table() -> Option<ProcessTable> {
    tokio::task::spawn_blocking(snapshot_process_table)
        .await
        .ok()
        .and_then(Result::ok)
}

impl TerminalManager {
    /// The processes of running sessions that `filter` keeps.
    pub(super) fn running_processes(
        &self,
        filter: impl Fn(&SessionState) -> bool,
    ) -> Vec<RunningProcess> {
        self.sessions
            .lock_unpoisoned()
            .iter()
            .filter_map(|(key, s)| {
                if s.status == SessionStatus::Running
                    && let Some(pid) = s.pid
                    && filter(s)
                {
                    Some(RunningProcess {
                        key: key.clone(),
                        pid,
                        instance_id: s.process_instance_id,
                        shell: s.shell.clone(),
                        mark: s.activity_mark(),
                        has_running_subprocess: s.has_running_subprocess,
                    })
                } else {
                    None
                }
            })
            .collect()
    }

    /// The threads of the terminals that run a shell started in a folder `is_in` says yes to.
    pub fn threads_in(&self, is_in: impl Fn(&str) -> bool) -> Vec<String> {
        self.running_processes(|session| is_in(&session.cwd))
            .into_iter()
            .map(|process| process.key.thread_id)
            .collect()
    }

    pub async fn has_active_subprocess(&self, thread_id: &str) -> bool {
        let running = self.running_processes(|s| s.thread_id == thread_id && !s.stop_on_settle);
        if running.is_empty() {
            return false;
        }
        let table = process_table().await;
        for process in running {
            let active = match &table {
                Some(t) => {
                    inspect_terminal_subprocess(t, process.pid, process.shell.as_deref())
                        .await
                        .has_running_subprocess
                }
                None => process.has_running_subprocess,
            };
            if active {
                return true;
            }
        }
        false
    }

    pub(super) fn ensure_subprocess_poll_loop(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err()
            || self.poll_started.swap(true, Ordering::SeqCst)
        {
            return;
        }
        let manager = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut skipped_ticks: u32 = 0;
            let mut failure_count: u32 = 0;
            loop {
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                let running = manager.running_processes(|_| true);
                if running.is_empty() {
                    failure_count = 0;
                    skipped_ticks = 0;
                    tokio::time::sleep(SUBPROCESS_POLL_INTERVAL).await;
                    continue;
                }
                if skipped_ticks < manager.poll_every_ticks(&running).saturating_sub(1) {
                    skipped_ticks += 1;
                    tokio::time::sleep(SUBPROCESS_POLL_INTERVAL).await;
                    continue;
                }
                skipped_ticks = 0;

                let started = Instant::now();
                let table = process_table().await;
                let elapsed = started.elapsed();

                let Some(table) = table else {
                    manager.quiet_sessions.lock_unpoisoned().clear();
                    failure_count = (failure_count + 1).min(30);
                    let delay = poll_delay(SUBPROCESS_POLL_INTERVAL, failure_count, elapsed);
                    tokio::time::sleep(delay).await;
                    continue;
                };
                failure_count = 0;

                for process in running {
                    manager.refresh_subprocess(&table, process).await;
                }

                let delay = poll_delay(SUBPROCESS_POLL_INTERVAL, 0, elapsed);
                tokio::time::sleep(delay).await;
            }
        });
    }

    /// How many ticks the poll can wait: quiet sessions are checked less often, and the
    /// busiest session sets the pace.
    fn poll_every_ticks(&self, running: &[RunningProcess]) -> u32 {
        let quiet = self.quiet_sessions.lock_unpoisoned();
        running
            .iter()
            .map(|process| match quiet.get(&process.key) {
                Some(q)
                    if q.idle_snapshots >= 2
                        && q.process_instance_id == process.instance_id
                        && q.mark == process.mark =>
                {
                    if q.process_key.is_none() {
                        QUIET_SUBPROCESS_TICKS
                    } else {
                        STEADY_SUBPROCESS_TICKS
                    }
                }
                _ => 1,
            })
            .min()
            .unwrap_or(1)
    }

    /// Updates one session's subprocess label and ports from `table`, and how quiet it is.
    async fn refresh_subprocess(&self, table: &ProcessTable, process: RunningProcess) {
        let RunningProcess {
            key,
            pid,
            instance_id,
            shell,
            mut mark,
            ..
        } = process;
        let prev = self.quiet_sessions.lock_unpoisoned().remove(&key);
        let inspect = inspect_terminal_subprocess(table, pid, shell.as_deref()).await;
        let still_same = self
            .sessions
            .lock_unpoisoned()
            .get(&key)
            .is_some_and(|s| s.runs(pid, instance_id));
        if !still_same {
            return;
        }
        self.ports.register_terminal_processes(
            &key.thread_id,
            &key.terminal_id,
            &inspect.process_ids,
        );
        let next_child_label = if inspect.has_running_subprocess {
            inspect.child_command.clone()
        } else {
            None
        };
        {
            let mut sessions = self.sessions.lock_unpoisoned();
            let Some(session) = sessions.get_mut(&key) else {
                return;
            };
            if session.runs(pid, instance_id)
                && (session.has_running_subprocess != inspect.has_running_subprocess
                    || session.child_command_label != next_child_label)
            {
                session.has_running_subprocess = inspect.has_running_subprocess;
                session.child_command_label = next_child_label.clone();
                mark += 1;
                self.publish_event(session.activity_event(None));
            }
        }
        let mut sorted_pids = inspect.process_ids;
        sorted_pids.sort_unstable();
        let process_key = if inspect.has_running_subprocess {
            Some(format!(
                "{}:{}",
                next_child_label.as_deref().unwrap_or(""),
                sorted_pids
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            ))
        } else {
            None
        };
        let mark_unchanged = self
            .sessions
            .lock_unpoisoned()
            .get(&key)
            .is_some_and(|s| s.runs(pid, instance_id) && s.activity_mark() == mark);
        if mark_unchanged {
            let idle_snapshots = match prev {
                Some(p)
                    if p.process_instance_id == instance_id
                        && p.mark == mark
                        && p.process_key == process_key =>
                {
                    2
                }
                _ => 1,
            };
            self.quiet_sessions.lock_unpoisoned().insert(
                key,
                QuietState {
                    process_instance_id: instance_id,
                    mark,
                    process_key,
                    idle_snapshots,
                },
            );
        }
    }
}
