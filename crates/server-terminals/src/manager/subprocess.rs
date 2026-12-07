//! Subprocess polling, activity labels and idle detection.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::process::{inspect_terminal_subprocess, snapshot_process_table};
use crate::util::LockExt;

use super::{TerminalManager, event::TerminalEvent, session::SessionKey, session::SessionStatus};

const STEADY_SUBPROCESS_TICKS: u32 = 5;
const QUIET_SUBPROCESS_TICKS: u32 = 30;
const MAX_SUBPROCESS_POLL_INTERVAL: Duration = Duration::from_millis(60_000);
const SUBPROCESS_POLL_INTERVAL: Duration = Duration::from_millis(1_000);

#[derive(Clone)]
pub(super) struct QuietState {
    pub(super) process_instance_id: u64,
    pub(super) mark: u64,
    pub(super) process_key: Option<String>,
    pub(super) idle_snapshots: u32,
}

pub(super) fn poll_delay(base: Duration, failure_count: u32, elapsed: Duration) -> Duration {
    let backed_off = base
        .saturating_mul(1u32.checked_shl(failure_count.min(16)).unwrap_or(u32::MAX))
        .max(elapsed.saturating_mul(4));
    backed_off.min(MAX_SUBPROCESS_POLL_INTERVAL)
}

impl TerminalManager {
    pub async fn has_active_subprocess(&self, thread_id: &str) -> bool {
        let running: Vec<(u32, Option<String>, bool)> = self
            .sessions
            .lock_unpoisoned()
            .values()
            .filter_map(|s| {
                if s.thread_id == thread_id
                    && s.status == SessionStatus::Running
                    && !s.stop_on_settle
                    && let Some(pid) = s.pid
                {
                    Some((pid, s.shell.clone(), s.has_running_subprocess))
                } else {
                    None
                }
            })
            .collect();
        if running.is_empty() {
            return false;
        }
        let table = tokio::task::spawn_blocking(snapshot_process_table)
            .await
            .ok()
            .and_then(Result::ok);
        for (pid, shell, last) in running {
            let active = match &table {
                Some(t) => {
                    inspect_terminal_subprocess(t, pid, shell.as_deref())
                        .await
                        .has_running_subprocess
                }
                None => last,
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
                let running: Vec<(SessionKey, u32, u64, Option<String>, u64)> = {
                    manager
                        .sessions
                        .lock_unpoisoned()
                        .iter()
                        .filter_map(|(k, s)| {
                            if s.status == SessionStatus::Running
                                && let Some(pid) = s.pid
                            {
                                Some((
                                    k.clone(),
                                    pid,
                                    s.process_instance_id,
                                    s.shell.clone(),
                                    s.activity_mark(),
                                ))
                            } else {
                                None
                            }
                        })
                        .collect()
                };
                if running.is_empty() {
                    failure_count = 0;
                    skipped_ticks = 0;
                    tokio::time::sleep(SUBPROCESS_POLL_INTERVAL).await;
                    continue;
                }
                let every_ticks = {
                    let quiet = manager.quiet_sessions.lock_unpoisoned();
                    running
                        .iter()
                        .map(|(k, _, inst, _, mark)| match quiet.get(k) {
                            Some(q)
                                if q.idle_snapshots >= 2
                                    && q.process_instance_id == *inst
                                    && q.mark == *mark =>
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
                };
                if skipped_ticks < every_ticks.saturating_sub(1) {
                    skipped_ticks += 1;
                    tokio::time::sleep(SUBPROCESS_POLL_INTERVAL).await;
                    continue;
                }
                skipped_ticks = 0;

                let started = Instant::now();
                let table = tokio::task::spawn_blocking(snapshot_process_table)
                    .await
                    .ok()
                    .and_then(Result::ok);
                let elapsed = started.elapsed();

                let Some(table) = table else {
                    manager.quiet_sessions.lock_unpoisoned().clear();
                    failure_count = (failure_count + 1).min(30);
                    let delay = poll_delay(SUBPROCESS_POLL_INTERVAL, failure_count, elapsed);
                    tokio::time::sleep(delay).await;
                    continue;
                };
                failure_count = 0;

                for (key, pid, inst, shell, mut mark) in running {
                    let prev = manager.quiet_sessions.lock_unpoisoned().remove(&key);
                    let inspect = inspect_terminal_subprocess(&table, pid, shell.as_deref()).await;
                    let still_same =
                        manager
                            .sessions
                            .lock_unpoisoned()
                            .get(&key)
                            .is_some_and(|s| {
                                s.status == SessionStatus::Running
                                    && s.pid == Some(pid)
                                    && s.process_instance_id == inst
                            });
                    if !still_same {
                        continue;
                    }
                    manager.ports.register_terminal_processes(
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
                        let mut sessions = manager.sessions.lock_unpoisoned();
                        let Some(session) = sessions.get_mut(&key) else {
                            continue;
                        };
                        if session.status == SessionStatus::Running
                            && session.pid == Some(pid)
                            && session.process_instance_id == inst
                            && (session.has_running_subprocess != inspect.has_running_subprocess
                                || session.child_command_label != next_child_label)
                        {
                            session.has_running_subprocess = inspect.has_running_subprocess;
                            session.child_command_label = next_child_label.clone();
                            let seq = session.advance_sequence();
                            mark += 1;
                            manager.publish_event(TerminalEvent::Activity {
                                thread_id: session.thread_id.clone(),
                                terminal_id: session.terminal_id.clone(),
                                sequence: seq,
                                has_running_subprocess: inspect.has_running_subprocess,
                                label: session.label(),
                                cols: None,
                                rows: None,
                            });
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
                    let mark_unchanged =
                        manager
                            .sessions
                            .lock_unpoisoned()
                            .get(&key)
                            .is_some_and(|s| {
                                s.status == SessionStatus::Running
                                    && s.pid == Some(pid)
                                    && s.process_instance_id == inst
                                    && s.activity_mark() == mark
                            });
                    if mark_unchanged {
                        let idle_snapshots = match prev {
                            Some(p)
                                if p.process_instance_id == inst
                                    && p.mark == mark
                                    && p.process_key == process_key =>
                            {
                                2
                            }
                            _ => 1,
                        };
                        manager.quiet_sessions.lock_unpoisoned().insert(
                            key,
                            QuietState {
                                process_instance_id: inst,
                                mark,
                                process_key,
                                idle_snapshots,
                            },
                        );
                    }
                }

                let delay = poll_delay(SUBPROCESS_POLL_INTERVAL, 0, elapsed);
                tokio::time::sleep(delay).await;
            }
        });
    }
}
