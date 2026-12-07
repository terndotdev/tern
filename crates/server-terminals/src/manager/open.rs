//! Opening sessions and resolving their launch environment.

use crate::buffer::History;
use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::process::{home_directory, resolve_provider_instance_env};
use crate::sanitize::neutralize_inherited_history;
use crate::util::{LockExt, now_iso};

use super::{
    DEFAULT_HISTORY_BYTE_LIMIT, DEFAULT_HISTORY_LINE_LIMIT, DEFAULT_SNAPSHOT_HISTORY_BYTES,
    TerminalManager, error::TerminalError, input::OpenInput, input::ResizeInput,
    session::SessionKey, session::SessionState, session::SessionStatus,
};

const DEFAULT_OPEN_ROWS: u16 = 30;
const DEFAULT_OPEN_COLS: u16 = 120;

pub(super) async fn assert_valid_cwd(cwd: &str) -> Result<(), TerminalError> {
    let owned = cwd.to_owned();
    let meta = tokio::task::spawn_blocking(move || std::fs::metadata(&owned))
        .await
        .map_err(|err| TerminalError::CwdStat {
            cwd: cwd.to_owned(),
            cause: err.to_string(),
        })?
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                TerminalError::CwdNotFound {
                    cwd: cwd.to_owned(),
                }
            } else {
                TerminalError::CwdStat {
                    cwd: cwd.to_owned(),
                    cause: err.to_string(),
                }
            }
        })?;
    if !meta.is_dir() {
        return Err(TerminalError::CwdNotDirectory {
            cwd: cwd.to_owned(),
        });
    }
    Ok(())
}

pub(super) fn normalize_runtime_env(
    env: Option<BTreeMap<String, String>>,
) -> Option<BTreeMap<String, String>> {
    env.filter(|e| !e.is_empty())
}

impl TerminalManager {
    pub(super) fn resolve_launch_env(
        &self,
        provider_instance_id: Option<&str>,
        env: Option<BTreeMap<String, String>>,
    ) -> Result<Option<BTreeMap<String, String>>, TerminalError> {
        let Some(instance_id) = provider_instance_id else {
            return Ok(env);
        };
        let settings_value = match &self.settings {
            Some(s) => s.for_bridge(&s.current()),
            None => json!({}),
        };
        let home = home_directory(&self.base_env);
        resolve_provider_instance_env(&settings_value, instance_id, env.as_ref(), &home)
            .map(Some)
            .map_err(|err| {
                if let Some(id) = err.strip_prefix("not_found:") {
                    TerminalError::ProviderInstanceNotFound {
                        provider_instance_id: id.to_owned(),
                    }
                } else {
                    TerminalError::ProviderEnvironment {
                        provider_instance_id: instance_id.to_owned(),
                        cause: err,
                    }
                }
            })
    }

    pub async fn open(self: &Arc<Self>, input: OpenInput) -> Result<Value, TerminalError> {
        let lock = self.thread_lock(&input.thread_id);
        let guard = lock.lock_owned().await;
        let resolved_env =
            self.resolve_launch_env(input.provider_instance_id.as_deref(), input.env.clone())?;
        let resolved = OpenInput {
            env: resolved_env,
            ..input
        };
        let (snap, _guard) = self.open_locked_detached(resolved, false, guard).await?;
        Ok(snap)
    }

    pub fn get_shell(&self, thread_id: &str, terminal_id: &str) -> Result<String, TerminalError> {
        let key = SessionKey::new(thread_id, terminal_id);
        let sessions = self.sessions.lock_unpoisoned();
        let Some(session) = sessions.get(&key) else {
            return Err(TerminalError::SessionLookup {
                thread_id: thread_id.to_owned(),
                terminal_id: terminal_id.to_owned(),
            });
        };
        if session.status != SessionStatus::Running {
            return Err(TerminalError::NotRunning {
                thread_id: thread_id.to_owned(),
                terminal_id: terminal_id.to_owned(),
            });
        }
        session
            .shell
            .clone()
            .ok_or_else(|| TerminalError::NotRunning {
                thread_id: thread_id.to_owned(),
                terminal_id: terminal_id.to_owned(),
            })
    }

    pub(super) async fn open_locked_detached(
        self: &Arc<Self>,
        input: OpenInput,
        supports_snapshot_sequence_state: bool,
        guard: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<(Value, tokio::sync::OwnedMutexGuard<()>), TerminalError> {
        let manager = self.clone();
        let thread_id = input.thread_id.clone();
        let terminal_id = input.terminal_id.clone();
        // Run open/startup in an independent task holding the thread lock so cancelling the
        // attaching request neither aborts shell spawning nor strands a `Starting` session.
        match tokio::spawn(async move {
            let result = manager
                .open_locked(input, supports_snapshot_sequence_state)
                .await;
            (result, guard)
        })
        .await
        {
            Ok((Ok(snap), guard)) => Ok((snap, guard)),
            Ok((Err(err), _guard)) => Err(err),
            Err(join_err) => Err(TerminalError::History {
                operation: "open",
                thread_id,
                terminal_id,
                cause: join_err.to_string(),
            }),
        }
    }

    pub(super) async fn open_locked(
        self: &Arc<Self>,
        input: OpenInput,
        supports_snapshot_sequence_state: bool,
    ) -> Result<Value, TerminalError> {
        assert_valid_cwd(&input.cwd).await?;
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        let viewer_key = key.viewer_key();
        let shared_grid = self.shared_grid(&viewer_key);
        let cols = shared_grid.map(|g| g.cols).or(input.cols);
        let rows = shared_grid.map(|g| g.rows).or(input.rows);
        let normalized_env = normalize_runtime_env(input.env);

        let exists = { self.sessions.lock_unpoisoned().contains_key(&key) };

        if !exists {
            self.flush_persist(&key).await;
            let inherited = self
                .history_store
                .load(&input.thread_id, &input.terminal_id)
                .map_err(|err| TerminalError::History {
                    operation: "read",
                    thread_id: input.thread_id.clone(),
                    terminal_id: input.terminal_id.clone(),
                    cause: err.to_string(),
                })?;
            let neutralized = neutralize_inherited_history(
                &inherited.value(),
                DEFAULT_HISTORY_LINE_LIMIT,
                DEFAULT_HISTORY_BYTE_LIMIT.min(DEFAULT_SNAPSHOT_HISTORY_BYTES),
            );
            let mut history = History::new(DEFAULT_HISTORY_LINE_LIMIT, DEFAULT_HISTORY_BYTE_LIMIT);
            history.append(&neutralized);

            let cols = cols.unwrap_or(DEFAULT_OPEN_COLS);
            let rows = rows.unwrap_or(DEFAULT_OPEN_ROWS);
            let session = SessionState {
                thread_id: input.thread_id.clone(),
                terminal_id: input.terminal_id.clone(),
                cwd: input.cwd.clone(),
                worktree_path: input.worktree_path.clone(),
                status: SessionStatus::Starting,
                pid: None,
                process_instance_id: 0,
                pty: None,
                shell: None,
                history,
                pending_history_control_sequence: String::new(),
                exit_code: None,
                exit_signal: None,
                updated_at: now_iso(),
                event_sequence: 0,
                input_count: 0,
                cols,
                rows,
                has_running_subprocess: false,
                child_command_label: None,
                runtime_env: normalized_env,
                stop_on_settle: input.stop_on_settle,
                startup_error: None,
            };

            {
                let mut sessions = self.sessions.lock_unpoisoned();
                sessions.insert(key.clone(), session);
                self.closed_keys.lock_unpoisoned().remove(&key);
            }
            self.evict_inactive_sessions_if_needed();
            self.start_session(&key, &input.cwd, input.worktree_path, cols, rows, true)
                .await;

            let sessions = self.sessions.lock_unpoisoned();
            return Ok(sessions
                .get(&key)
                .expect("inserted session exists")
                .snapshot(supports_snapshot_sequence_state));
        }

        let (need_stop, need_start, target_cols, target_rows, next_worktree) = {
            let mut sessions = self.sessions.lock_unpoisoned();
            let session = sessions.get_mut(&key).expect("session exists");
            session.stop_on_settle = input.stop_on_settle;
            let target_cols = cols.unwrap_or(session.cols);
            let target_rows = rows.unwrap_or(session.rows);
            let next_worktree = input
                .worktree_path
                .clone()
                .or_else(|| session.worktree_path.clone());
            let launch_changed = session.cwd != input.cwd
                || session.runtime_env != normalized_env
                || session.worktree_path != next_worktree;
            let inactive = matches!(session.status, SessionStatus::Exited | SessionStatus::Error);
            if launch_changed {
                session.cwd = input.cwd.clone();
                session.worktree_path = next_worktree.clone();
                session.runtime_env = normalized_env;
                session.history.clear();
                session.pending_history_control_sequence.clear();
            } else if inactive {
                session.runtime_env = normalized_env;
                session.worktree_path = next_worktree.clone();
                session.history.clear();
                session.pending_history_control_sequence.clear();
            }
            let need_start = launch_changed || session.pty.is_none();
            (
                launch_changed,
                need_start,
                target_cols,
                target_rows,
                next_worktree,
            )
        };

        if need_stop {
            self.stop_process(&key).await;
            self.flush_persist(&key).await;
        } else if need_start {
            self.flush_persist(&key).await;
        }

        if need_start {
            self.start_session(
                &key,
                &input.cwd,
                next_worktree,
                target_cols,
                target_rows,
                false,
            )
            .await;
        } else {
            let need_resize = {
                let sessions = self.sessions.lock_unpoisoned();
                sessions
                    .get(&key)
                    .is_some_and(|s| s.cols != target_cols || s.rows != target_rows)
            };
            if need_resize {
                self.resize_locked(
                    ResizeInput {
                        thread_id: input.thread_id.clone(),
                        terminal_id: input.terminal_id.clone(),
                        cols: target_cols,
                        rows: target_rows,
                    },
                    None,
                )?;
            }
        }

        let sessions = self.sessions.lock_unpoisoned();
        Ok(sessions
            .get(&key)
            .expect("session exists")
            .snapshot(supports_snapshot_sequence_state))
    }
}
