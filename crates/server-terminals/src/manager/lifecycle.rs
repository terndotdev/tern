//! Spawning the shell, pumping its output and stopping it.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use tokio::sync::mpsc;

use crate::process::{
    create_spawn_env, escalate_kill, home_directory, probe_shell_executable,
    resolve_shell_candidates,
};
use crate::pty::{PtyEvent, PtyHandle};
use crate::sanitize::sanitize_history_chunk;
use crate::util::{LockExt, now_iso};
use crate::viewers::Grid;

use super::{TerminalManager, event::TerminalEvent, session::SessionKey, session::SessionStatus};

const MAX_RETAINED_INACTIVE_SESSIONS: usize = 128;

impl TerminalManager {
    pub(super) async fn start_session(
        self: &Arc<Self>,
        key: &SessionKey,
        cwd: &str,
        worktree_path: Option<String>,
        cols: u16,
        rows: u16,
        initial_start: bool,
    ) {
        self.stop_process(key).await;
        let runtime_env = {
            let mut sessions = self.sessions.lock_unpoisoned();
            let Some(session) = sessions.get_mut(key) else {
                return;
            };
            session.status = SessionStatus::Starting;
            session.startup_error = None;
            session.shell = None;
            session.cwd = cwd.to_owned();
            session.worktree_path = worktree_path;
            session.cols = cols;
            session.rows = rows;
            session.exit_code = None;
            session.exit_signal = None;
            session.has_running_subprocess = false;
            session.child_command_label = None;
            session.updated_at = now_iso();
            session.runtime_env.clone()
        };

        let shell_override = runtime_env
            .as_ref()
            .and_then(|e| e.get("T3CODE_TERMINAL_SHELL"))
            .map(String::as_str)
            .or_else(|| {
                self.base_env
                    .get("T3CODE_TERMINAL_SHELL")
                    .map(String::as_str)
            });
        let candidates = resolve_shell_candidates(shell_override, &self.base_env);
        let home = home_directory(&self.base_env);
        let spawn_env = create_spawn_env(
            &self.base_env,
            runtime_env.as_ref(),
            &home,
            &key.thread_id,
            &self.app_version,
        );
        let path_env = spawn_env
            .iter()
            .find(|(k, _)| k == "PATH")
            .and_then(|(_, v)| v.to_str())
            .map(str::to_owned);

        let cwd_path = Path::new(cwd);
        let mut spawned: Option<(Arc<PtyHandle>, mpsc::UnboundedReceiver<PtyEvent>, String)> = None;
        let mut last_error: Option<String> = None;
        for candidate in &candidates {
            let Some(executable) =
                probe_shell_executable(candidate, cwd_path, path_env.as_deref()).await
            else {
                last_error = Some(format!("Shell executable not found: {}", candidate.shell));
                continue;
            };
            let args: Vec<OsString> = candidate.args.iter().map(OsString::from).collect();
            match PtyHandle::spawn(
                &executable,
                &args,
                cwd_path,
                &spawn_env,
                Grid { cols, rows },
            ) {
                Ok((handle, rx)) => {
                    spawned = Some((handle, rx, candidate.shell.clone()));
                    break;
                }
                Err(error) => {
                    last_error = Some(error.to_string());
                }
            }
        }

        let Some((pty, mut rx, shell)) = spawned else {
            let message = last_error.unwrap_or_else(|| "Failed to spawn terminal shell".to_owned());
            {
                let mut sessions = self.sessions.lock_unpoisoned();
                let Some(session) = sessions.get_mut(key) else {
                    return;
                };
                session.status = SessionStatus::Error;
                session.startup_error = Some(message.clone());
                session.pid = None;
                session.pty = None;
                session.has_running_subprocess = false;
                session.child_command_label = None;
                let seq = session.advance_sequence();
                self.publish_event(TerminalEvent::Error {
                    thread_id: session.thread_id.clone(),
                    terminal_id: session.terminal_id.clone(),
                    sequence: seq,
                    message,
                });
            }
            self.ports
                .unregister_terminal(&key.thread_id, &key.terminal_id);
            self.evict_inactive_sessions_if_needed();
            return;
        };

        let instance_id = self
            .next_process_instance_id
            .fetch_add(1, Ordering::Relaxed);
        let pid = pty.pid;
        self.active_pastes
            .lock_unpoisoned()
            .insert(instance_id, Arc::new(tokio::sync::Mutex::new(None)));

        {
            let mut sessions = self.sessions.lock_unpoisoned();
            let Some(session) = sessions.get_mut(key) else {
                drop(sessions);
                let exited = pty.exited_receiver();
                let thread_id = key.thread_id.clone();
                let terminal_id = key.terminal_id.clone();
                tokio::spawn(async move {
                    escalate_kill(pid, exited, &thread_id, &terminal_id).await;
                });
                return;
            };
            session.pty = Some(pty.clone());
            session.process_instance_id = instance_id;
            session.shell = Some(shell);
            session.pid = Some(pid);
            session.status = SessionStatus::Running;
            let seq = session.advance_sequence();
            let snap = session.snapshot(false);
            let startup_event = if initial_start {
                TerminalEvent::Started {
                    thread_id: session.thread_id.clone(),
                    terminal_id: session.terminal_id.clone(),
                    sequence: seq,
                    snapshot: snap,
                }
            } else {
                TerminalEvent::Restarted {
                    thread_id: session.thread_id.clone(),
                    terminal_id: session.terminal_id.clone(),
                    sequence: seq,
                    snapshot: snap,
                }
            };
            self.publish_event(startup_event);
        }

        let manager = Arc::downgrade(self);
        let key = key.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                match ev {
                    PtyEvent::Output(data) => {
                        let should_persist = {
                            let mut sessions = manager.sessions.lock_unpoisoned();
                            let Some(session) = sessions.get_mut(&key) else {
                                return;
                            };
                            if session.process_instance_id != instance_id
                                || session.status != SessionStatus::Running
                            {
                                return;
                            }
                            let sanitized = sanitize_history_chunk(
                                &session.pending_history_control_sequence,
                                &data,
                            );
                            session.pending_history_control_sequence =
                                sanitized.pending_control_sequence;
                            let persisted = !sanitized.visible_text.is_empty();
                            if persisted {
                                session.history.append(&sanitized.visible_text);
                            }
                            let seq = session.advance_sequence();
                            // Publish while still holding `sessions` so delivery order strictly
                            // matches sequence order relative to concurrent `clear` / `exit`.
                            manager.publish_event(TerminalEvent::Output {
                                thread_id: session.thread_id.clone(),
                                terminal_id: session.terminal_id.clone(),
                                sequence: seq,
                                data,
                            });
                            persisted
                        };
                        if should_persist {
                            manager.queue_persist(key.clone());
                        }
                    }
                    PtyEvent::Exit {
                        exit_code,
                        exit_signal,
                    } => {
                        {
                            let mut sessions = manager.sessions.lock_unpoisoned();
                            let Some(session) = sessions.get_mut(&key) else {
                                return;
                            };
                            if session.process_instance_id != instance_id
                                || session.status != SessionStatus::Running
                            {
                                return;
                            }
                            session.pty = None;
                            session.pid = None;
                            session.has_running_subprocess = false;
                            session.child_command_label = None;
                            session.status = SessionStatus::Exited;
                            session.pending_history_control_sequence.clear();
                            session.exit_code = exit_code;
                            session.exit_signal = exit_signal;
                            let seq = session.advance_sequence();
                            manager.publish_event(TerminalEvent::Exited {
                                thread_id: session.thread_id.clone(),
                                terminal_id: session.terminal_id.clone(),
                                sequence: seq,
                                exit_code,
                                exit_signal,
                            });
                        }
                        manager.release_paste(instance_id).await;
                        manager
                            .ports
                            .unregister_terminal(&key.thread_id, &key.terminal_id);
                        manager.evict_inactive_sessions_if_needed();
                        return;
                    }
                }
            }
        });
    }

    pub(super) async fn stop_process(&self, key: &SessionKey) {
        let taken = {
            let mut sessions = self.sessions.lock_unpoisoned();
            let Some(session) = sessions.get_mut(key) else {
                return;
            };
            let Some(pty) = session.pty.take() else {
                return;
            };
            let instance_id = session.process_instance_id;
            session.pid = None;
            session.has_running_subprocess = false;
            session.child_command_label = None;
            session.status = SessionStatus::Exited;
            session.pending_history_control_sequence.clear();
            session.updated_at = now_iso();
            (pty, instance_id)
        };
        let (pty, instance_id) = taken;
        // Interrupt blocked PTY writes and signal the child before awaiting `paste_lock`,
        // otherwise a blocked split write on a full PTY deadlocks `release_paste`.
        pty.cancel_writes();
        self.ports
            .unregister_terminal(&key.thread_id, &key.terminal_id);
        let exited = pty.exited_receiver();
        let pid = pty.pid;
        let thread_id = key.thread_id.clone();
        let terminal_id = key.terminal_id.clone();
        tokio::spawn(async move {
            escalate_kill(pid, exited, &thread_id, &terminal_id).await;
        });
        self.release_paste(instance_id).await;
    }

    pub(super) fn evict_inactive_sessions_if_needed(&self) {
        let mut sessions = self.sessions.lock_unpoisoned();
        let mut inactive: Vec<(String, SessionKey)> = sessions
            .iter()
            .filter(|(_, s)| s.status != SessionStatus::Running)
            .map(|(k, s)| (s.updated_at.clone(), k.clone()))
            .collect();
        if inactive.len() <= MAX_RETAINED_INACTIVE_SESSIONS {
            return;
        }
        inactive.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then(a.1.thread_id.cmp(&b.1.thread_id))
                .then(a.1.terminal_id.cmp(&b.1.terminal_id))
        });
        let to_evict = inactive.len() - MAX_RETAINED_INACTIVE_SESSIONS;
        let mut closed = self.closed_keys.lock_unpoisoned();
        for (_, key) in inactive.into_iter().take(to_evict) {
            sessions.remove(&key);
            closed.insert(key);
        }
    }
}
