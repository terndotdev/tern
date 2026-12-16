//! Project setup and settle scripts run inside thread terminals.
//!
//! Ported from `upstream/apps/server/src/project/ProjectSetupScriptRunner.ts`,
//! `upstream/packages/shared/src/projectScripts.ts`, and `bridge/src/workspace.ts`.

mod command;
#[cfg(test)]
mod tests;
mod watch;

pub use command::wrap_posix_command;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_server_store::settings::Settings;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::manager::{CloseInput, OpenInput, TerminalManager, WriteInput};

use self::command::{CompletionShell, resolve_completion_shell, wrap_command_for_completion};
use self::watch::{wait_for_completion, wait_for_shell_readiness};

const SETTLE_WAIT_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const PROMPT_RETURN_TIMEOUT: Duration = Duration::from_secs(1);
const SHELL_QUIET_FALLBACK: Duration = Duration::from_secs(3);
const COMPLETION_SENTINEL_PREFIX: &str = "__TERN_SETUP_DONE__";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptTrigger {
    Setup,
    Settle,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectScript {
    pub id: String,
    pub name: String,
    pub command: String,
    pub icon: String,
    #[serde(default)]
    pub run_on_worktree_create: bool,
    #[serde(default)]
    pub run_on_settle: Option<bool>,
    #[serde(default)]
    pub stop_on_settle: Option<bool>,
    #[serde(default)]
    pub r#async: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct RunScriptInput {
    pub thread_id: String,
    pub project_id: String,
    pub workspace_root: String,
    pub worktree_path: String,
    pub scripts: Vec<ProjectScript>,
    pub trigger: ScriptTrigger,
    pub observe_completion: bool,
}

pub fn resolve_project_scripts(
    settings: &Value,
    project_id: &str,
    project_scripts: &[ProjectScript],
) -> Vec<ProjectScript> {
    if let Some(override_val) = settings
        .get("projectSettingsOverrides")
        .and_then(|o| o.get(project_id))
        .and_then(|p| p.get("defaultProjectScripts"))
        && let Ok(parsed) = serde_json::from_value::<Vec<ProjectScript>>(override_val.clone())
    {
        return parsed;
    }
    let default_scripts: Vec<ProjectScript> = settings
        .get("defaultProjectScripts")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    if settings
        .get("projectSettingsFolded")
        .and_then(Value::as_bool)
        == Some(true)
    {
        return default_scripts;
    }
    if let Some(legacy) = settings
        .get("projectScriptOverrides")
        .and_then(|o| o.get(project_id))
    {
        if legacy.is_null() {
            return default_scripts;
        }
        if let Ok(parsed) = serde_json::from_value::<Vec<ProjectScript>>(legacy.clone()) {
            return parsed;
        }
    }
    if project_scripts.is_empty() {
        default_scripts
    } else {
        project_scripts.to_vec()
    }
}

pub fn select_script(scripts: &[ProjectScript], trigger: ScriptTrigger) -> Option<&ProjectScript> {
    match trigger {
        ScriptTrigger::Settle => scripts.iter().find(|s| s.run_on_settle == Some(true)),
        ScriptTrigger::Setup => scripts.iter().find(|s| s.run_on_worktree_create),
    }
}

/// Runs a project's setup or settle script in a thread terminal, returning the JSON answer
/// `workspace.runScript` produces.
pub async fn run_script(
    terminals: &Arc<TerminalManager>,
    settings: &Settings,
    input: RunScriptInput,
) -> Result<Value, String> {
    let settings_val = settings.current();
    let scripts = resolve_project_scripts(&settings_val, &input.project_id, &input.scripts);
    let Some(script) = select_script(&scripts, input.trigger).cloned() else {
        return Ok(json!({ "status": "no-script" }));
    };

    let terminal_id = match input.trigger {
        ScriptTrigger::Settle => {
            let short = Uuid::new_v4().to_string();
            format!("settle-{}-{}", script.id, &short[..8])
        }
        ScriptTrigger::Setup => format!("setup-{}", script.id),
    };

    if input.trigger == ScriptTrigger::Setup {
        terminals
            .close(CloseInput {
                thread_id: input.thread_id.clone(),
                terminal_id: Some(terminal_id.clone()),
                delete_history: false,
            })
            .await
            .map_err(|err| format!("openTerminal: {:?}", err.to_wire_json()))?;
    }

    let is_async = script.r#async != Some(false);
    let mut env = BTreeMap::from([
        ("TERN_PROJECT_ROOT".to_owned(), input.workspace_root.clone()),
        ("TERN_WORKTREE_PATH".to_owned(), input.worktree_path.clone()),
        // The names setup scripts from before #910 read.
        (
            "T3CODE_PROJECT_ROOT".to_owned(),
            input.workspace_root.clone(),
        ),
        (
            "T3CODE_WORKTREE_PATH".to_owned(),
            input.worktree_path.clone(),
        ),
        ("COLORTERM".to_owned(), String::new()),
        ("TERN_TERMINAL_SHELL".to_owned(), String::new()),
        ("NO_COLOR".to_owned(), "1".to_owned()),
        ("FORCE_COLOR".to_owned(), "0".to_owned()),
    ]);

    let token = input
        .observe_completion
        .then(|| Uuid::new_v4().simple().to_string());
    let sentinel_pattern = token
        .as_deref()
        .map(|t| Regex::new(&format!("{COMPLETION_SENTINEL_PREFIX}_{t}:(-?\\d+)")))
        .transpose()
        .map_err(|_| {
            "Could not prepare terminal completion tracking. Retry the script.".to_owned()
        })?;

    // Subscribe BEFORE opening the terminal so neither readiness nor sentinel can race.
    let mut ready_sub = terminals.subscribe();
    let completion_sub = input.observe_completion.then(|| terminals.subscribe());

    let (ready_tx, ready_rx) = oneshot::channel::<&'static str>();
    let target_thread = input.thread_id.clone();
    let target_terminal = terminal_id.clone();
    let ready_task = tokio::spawn(async move {
        let status = wait_for_shell_readiness(
            &mut ready_sub.receiver,
            &target_thread,
            &target_terminal,
            SHELL_QUIET_FALLBACK,
        )
        .await;
        drop(ready_sub);
        let _ = ready_tx.send(status);
    });

    let (completion_rx, completion_task) =
        if let (Some(mut sub), Some(pattern)) = (completion_sub, sentinel_pattern) {
            let (done_tx, done_rx) = oneshot::channel::<Option<i64>>();
            let target_thread = input.thread_id.clone();
            let target_terminal = terminal_id.clone();
            let handle = tokio::spawn(async move {
                let code = wait_for_completion(
                    &mut sub.receiver,
                    &target_thread,
                    &target_terminal,
                    &pattern,
                    PROMPT_RETURN_TIMEOUT,
                )
                .await;
                let _ = done_tx.send(code);
            });
            (Some(done_rx), Some(handle))
        } else {
            (None, None)
        };
    let stop_watching = || {
        ready_task.abort();
        if let Some(handle) = &completion_task {
            handle.abort();
        }
    };

    let open_snap = match terminals
        .open(OpenInput {
            thread_id: input.thread_id.clone(),
            terminal_id: terminal_id.clone(),
            cwd: input.worktree_path.clone(),
            worktree_path: Some(input.worktree_path.clone()),
            cols: None,
            rows: None,
            env: Some(std::mem::take(&mut env)),
            provider_instance_id: None,
            stop_on_settle: script.stop_on_settle.unwrap_or(false),
        })
        .await
    {
        Ok(snap) => snap,
        Err(err) => {
            stop_watching();
            return Err(format!("openTerminal: {}", err.message()));
        }
    };

    if let Some(error) = open_snapshot_error(&open_snap) {
        stop_watching();
        return Err(error);
    }

    let shell = if open_snap["status"] == "running" {
        terminals.get_shell(&input.thread_id, &terminal_id).ok()
    } else {
        None
    };

    let (completion_shell, command_line) = match (shell, token.as_deref()) {
        (None, _) => (None, None),
        (Some(shell_name), Some(tok)) => {
            let Some(cs) = resolve_completion_shell(&shell_name) else {
                stop_watching();
                terminals
                    .close_idle(&input.thread_id, Some(&terminal_id))
                    .await;
                return Err(
                    "Project script completion is not supported in cmd.exe. Install PowerShell and retry."
                        .to_owned(),
                );
            };
            let sentinel = format!("{COMPLETION_SENTINEL_PREFIX}_{tok}:");
            (
                Some(cs),
                Some(wrap_command_for_completion(&script.command, cs, &sentinel)),
            )
        }
        (Some(shell_name), None) => (
            resolve_completion_shell(&shell_name),
            Some(script.command.clone()),
        ),
    };

    let terminals_writer = terminals.clone();
    let write_thread = input.thread_id.clone();
    let write_terminal = terminal_id.clone();
    tokio::spawn(async move {
        let ready = if completion_shell == Some(CompletionShell::PowerShell)
            || completion_shell.is_none()
        {
            "ready"
        } else {
            ready_rx.await.unwrap_or("exited")
        };
        if ready == "exited" {
            return;
        }
        let Some(command_line) = command_line else {
            return;
        };
        let payload = if ready == "ready"
            && completion_shell == Some(CompletionShell::Posix)
            && command_line.contains('\r')
        {
            format!(" \x1b[200~{}\x1b[201~\r", command_line.replace('\r', "\n"))
        } else {
            format!(" {command_line}\r")
        };
        if let Err(err) = terminals_writer
            .write(
                WriteInput {
                    thread_id: write_thread.clone(),
                    terminal_id: write_terminal.clone(),
                    data: payload,
                    bracketed_paste: None,
                    plain_write: None,
                    binary: false,
                    reply: false,
                    expected_pid: None,
                },
                None,
            )
            .await
        {
            tracing::warn!(
                thread_id = write_thread,
                terminal_id = write_terminal,
                error = ?err,
                "project script command was not written"
            );
        }
    });

    let started = json!({
        "status": "started",
        "terminalId": terminal_id,
        "async": is_async,
    });
    let Some(completion_rx) = completion_rx else {
        return Ok(started);
    };

    let cleanup_terminals = terminals.clone();
    let cleanup_thread = input.thread_id.clone();
    let cleanup_terminal = terminal_id.clone();
    let trigger = input.trigger;
    let finish_cleanup = move |exit_code: Option<i64>| async move {
        if exit_code == Some(0) {
            if trigger == ScriptTrigger::Settle {
                let _ = cleanup_terminals
                    .close(CloseInput {
                        thread_id: cleanup_thread,
                        terminal_id: Some(cleanup_terminal),
                        delete_history: false,
                    })
                    .await;
            } else {
                cleanup_terminals
                    .close_idle(&cleanup_thread, Some(&cleanup_terminal))
                    .await;
            }
        }
    };

    if trigger == ScriptTrigger::Settle {
        return match tokio::time::timeout(SETTLE_WAIT_TIMEOUT, completion_rx).await {
            Ok(Ok(exit_code)) => {
                finish_cleanup(exit_code).await;
                Ok(with_exit_code(started, exit_code))
            }
            _ => Ok(started),
        };
    }

    if is_async {
        tokio::spawn(async move {
            if let Ok(exit_code) = completion_rx.await {
                finish_cleanup(exit_code).await;
            }
        });
        return Ok(started);
    }

    let exit_code = completion_rx.await.ok().flatten();
    finish_cleanup(exit_code).await;
    Ok(with_exit_code(started, exit_code))
}

fn with_exit_code(mut started: Value, exit_code: Option<i64>) -> Value {
    started["exitCode"] = json!(exit_code);
    started
}

fn open_snapshot_error(open_snap: &Value) -> Option<String> {
    if open_snap["status"] == "error" {
        Some(
            open_snap["lastStartupError"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("Failed to start project script terminal.")
                .to_owned(),
        )
    } else {
        None
    }
}
