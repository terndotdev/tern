//! Project setup and settle scripts run inside thread terminals.
//!
//! Ported from `upstream/apps/server/src/project/ProjectSetupScriptRunner.ts`,
//! `upstream/packages/shared/src/projectScripts.ts`, and `bridge/src/workspace.ts`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_server_store::settings::Settings;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::manager::{CloseInput, OpenInput, TerminalEvent, TerminalManager, WriteInput};

const COMPLETION_SENTINEL_PREFIX: &str = "__T3_SETUP_DONE__";
const BRACKETED_PASTE_ON: &str = "\x1b[?2004h";
const BRACKETED_PASTE_OFF: &str = "\x1b[?2004l";
const SHELL_QUIET_FALLBACK: Duration = Duration::from_secs(3);
const PROMPT_RETURN_TIMEOUT: Duration = Duration::from_secs(1);
const SETTLE_WAIT_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const POSIX_MAX_LINE_BYTES: usize = 1_023;
const POSIX_APPEND: &str = "__t3_command=\"$__t3_command\"";
const PARTIAL_LINE_MAX_BYTES: usize = 4_096;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompletionShell {
    Posix,
    Fish,
    Nushell,
    PowerShell,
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

fn resolve_completion_shell(shell: &str) -> Option<CompletionShell> {
    let base = shell
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(shell)
        .to_ascii_lowercase();
    let base = base.strip_suffix(".exe").unwrap_or(&base);
    match base {
        "cmd" => None,
        "fish" => Some(CompletionShell::Fish),
        "nu" => Some(CompletionShell::Nushell),
        "pwsh" | "powershell" => Some(CompletionShell::PowerShell),
        _ => Some(CompletionShell::Posix),
    }
}

fn encode_posix_char(ch: char) -> String {
    let code = ch as u32;
    if ch == '\'' {
        "'\\''".to_owned()
    } else if ch == '\\' || code <= 0x1f || code == 0x7f {
        // Encode UTF-8 bytes or ASCII control codes cleanly; POSIX $'\...' or printf %b.
        if code <= 0x7f {
            format!("\\0{:03o}", code)
        } else {
            ch.to_string()
        }
    } else {
        ch.to_string()
    }
}

pub fn wrap_posix_command(command: &str, sentinel: &str) -> String {
    let normalized = command.replace("\r\n", "\n");
    let evaluate = |payload: &str| -> String {
        format!(
            "( __t3_command=$(printf '%b_' {payload}); eval \"${{__t3_command%_}}\" ); printf '\\n{sentinel}%s\\n' \"$?\""
        )
    };
    let encoded_full: String = normalized.chars().map(encode_posix_char).collect();
    let inline = evaluate(&format!("'{encoded_full}'"));
    if inline.len() + 2 <= POSIX_MAX_LINE_BYTES {
        return inline;
    }

    let max_chunk_bytes = POSIX_MAX_LINE_BYTES.saturating_sub(format!(" {POSIX_APPEND}''\r").len());
    let mut lines = Vec::new();
    let mut prefix = "__t3_command=";
    let mut chunk = String::new();
    for ch in normalized.chars() {
        let enc = encode_posix_char(ch);
        if chunk.len() + enc.len() > max_chunk_bytes {
            lines.push(format!("{prefix}'{chunk}'"));
            prefix = POSIX_APPEND;
            chunk.clear();
        }
        chunk.push_str(&enc);
    }
    lines.push(format!("{prefix}'{chunk}'"));
    lines.push(format!(
        "{}; unset __t3_command",
        evaluate("\"$__t3_command\"")
    ));
    lines.join("\r ")
}

fn wrap_command_for_completion(command: &str, shell: CompletionShell, sentinel: &str) -> String {
    let body = command.replace("\r\n", "\r").replace('\n', "\r");
    match shell {
        CompletionShell::PowerShell => format!(
            "$global:LASTEXITCODE = $null; & {{\r{body}\r}}; if ($null -ne $LASTEXITCODE) {{ $__t3c = $LASTEXITCODE }} elseif ($?) {{ $__t3c = 0 }} else {{ $__t3c = 1 }}; Write-Host \"{sentinel}$__t3c\""
        ),
        CompletionShell::Fish => {
            format!("begin\r{body}\rend; printf '\\n{sentinel}%s\\n' $status")
        }
        CompletionShell::Nushell => {
            let mut escaped = String::with_capacity(command.len());
            for ch in command.chars() {
                let code = ch as u32;
                if ch == '"' || ch == '\\' {
                    escaped.push('\\');
                    escaped.push(ch);
                } else if code <= 0x1f {
                    escaped.push_str(&format!("\\u{{{code:x}}}"));
                } else {
                    escaped.push(ch);
                }
            }
            [
                "$env.LAST_EXIT_CODE = 0".to_owned(),
                "let __t3f = try { mktemp --tmpdir-path $env.T3CODE_WORKTREE_PATH --suffix .nu .t3-setup-XXXXXXXX } catch {|e| print -e $e.msg; null }".to_owned(),
                format!("if $__t3f == null {{ $env.LAST_EXIT_CODE = 1 }} else {{ try {{ [$\"rm --permanent ($__t3f | to nuon)\" \"{escaped}\"] | str join (char newline) | save --force --raw $__t3f; ^$nu.current-exe --login --commands $\"cd $env.T3CODE_WORKTREE_PATH; source ($__t3f | to nuon)\" }} catch {{|e| if $e != null and $e.exit_code? == null {{ print -e $e.msg }}; if $env.LAST_EXIT_CODE == 0 {{ $env.LAST_EXIT_CODE = 1 }} }} }}"),
                "let __t3c = $env.LAST_EXIT_CODE".to_owned(),
                "try { if $__t3f != null and ($__t3f | path exists) { rm --permanent $__t3f } } catch {|e| print -e $e.msg }".to_owned(),
                format!("print $\"\\n{sentinel}($__t3c)\""),
            ]
            .join("; ")
        }
        CompletionShell::Posix => wrap_posix_command(command, sentinel),
    }
}

fn line_editor_reading(text: &str, previous: bool) -> bool {
    let on = text.rfind(BRACKETED_PASTE_ON);
    let off = text.rfind(BRACKETED_PASTE_OFF);
    match (on, off) {
        (None, None) => previous,
        (Some(_), None) => true,
        (None, Some(_)) => false,
        (Some(on), Some(off)) => on > off,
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
        (
            "T3CODE_PROJECT_ROOT".to_owned(),
            input.workspace_root.clone(),
        ),
        (
            "T3CODE_WORKTREE_PATH".to_owned(),
            input.worktree_path.clone(),
        ),
        ("COLORTERM".to_owned(), String::new()),
        ("T3CODE_TERMINAL_SHELL".to_owned(), String::new()),
        ("NO_COLOR".to_owned(), "1".to_owned()),
        ("FORCE_COLOR".to_owned(), "0".to_owned()),
    ]);

    let token = input
        .observe_completion
        .then(|| Uuid::new_v4().simple().to_string());
    let sentinel_pattern = token
        .as_deref()
        .map(|t| Regex::new(&format!("{COMPLETION_SENTINEL_PREFIX}_{t}:(-?\\d+)")).unwrap());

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
            ready_task.abort();
            if let Some(handle) = completion_task {
                handle.abort();
            }
            return Err(format!(
                "openTerminal: {}",
                err.to_wire_json()["message"].as_str().unwrap_or("failed")
            ));
        }
    };

    if let Some(error) = open_snapshot_error(&open_snap) {
        ready_task.abort();
        if let Some(handle) = completion_task {
            handle.abort();
        }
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
                ready_task.abort();
                if let Some(handle) = completion_task {
                    handle.abort();
                }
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
                let mut res = started;
                res["exitCode"] = json!(exit_code);
                Ok(res)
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
    let mut res = started;
    res["exitCode"] = json!(exit_code);
    Ok(res)
}

/// Watches the target terminal for the completion sentinel and returns its exit code.
///
/// Once the sentinel is seen without trailing prompt text, completion falls back to a single
/// deadline (`prompt_return_timeout` after the sentinel). The deadline is persistent: events from
/// other terminals on the shared subscription must never push it back.
async fn wait_for_completion(
    receiver: &mut tokio::sync::mpsc::UnboundedReceiver<TerminalEvent>,
    target_thread: &str,
    target_terminal: &str,
    pattern: &Regex,
    prompt_return_timeout: Duration,
) -> Option<i64> {
    let mut line_buffer = String::new();
    let mut settled: Option<Option<i64>> = None;
    let mut deadline: Option<tokio::time::Instant> = None;
    loop {
        let ev = tokio::select! {
            ev = receiver.recv() => ev,
            () = async {
                match deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            } => return settled.flatten(),
        };
        let Some(ev) = ev else {
            return settled.flatten();
        };
        if ev.thread_id() != target_thread || ev.terminal_id() != target_terminal {
            continue;
        }
        match ev {
            TerminalEvent::Output { data, .. } => {
                line_buffer.push_str(&data);
                let normalized = line_buffer.replace("\r\n", "\n").replace('\r', "\n");
                let mut parts: Vec<&str> = normalized.split('\n').collect();
                let remainder = parts.pop().unwrap_or("");
                for line in parts {
                    if settled.is_none()
                        && let Some(caps) = pattern.captures(line)
                    {
                        let code = caps.get(1).and_then(|m| m.as_str().parse::<i64>().ok());
                        settled = Some(code);
                        deadline = Some(tokio::time::Instant::now() + prompt_return_timeout);
                    }
                }
                let mut kept = remainder.to_owned();
                if kept.len() > PARTIAL_LINE_MAX_BYTES {
                    let mut start = kept.len() - PARTIAL_LINE_MAX_BYTES;
                    while !kept.is_char_boundary(start) {
                        start += 1;
                    }
                    kept = kept[start..].to_owned();
                }
                line_buffer = kept;
                if settled.is_some() && !line_buffer.is_empty() {
                    return settled.flatten();
                }
            }
            TerminalEvent::Exited { .. }
            | TerminalEvent::Closed { .. }
            | TerminalEvent::Error { .. } => {
                return settled.unwrap_or(None);
            }
            _ => {}
        }
    }
}

async fn wait_for_shell_readiness(
    receiver: &mut tokio::sync::mpsc::UnboundedReceiver<TerminalEvent>,
    target_thread: &str,
    target_terminal: &str,
    quiet_fallback: Duration,
) -> &'static str {
    let mut reading = false;
    let mut carry = String::new();
    let mut busy = false;
    let mut deadline = tokio::time::Instant::now() + quiet_fallback;
    loop {
        tokio::select! {
            ev = receiver.recv() => {
                let Some(ev) = ev else { return "exited" };
                if ev.thread_id() != target_thread || ev.terminal_id() != target_terminal {
                    continue;
                }
                match ev {
                    TerminalEvent::Started { .. } | TerminalEvent::Restarted { .. } => {
                        busy = false;
                        reading = false;
                        carry.clear();
                        deadline = tokio::time::Instant::now() + quiet_fallback;
                    }
                    TerminalEvent::Activity { has_running_subprocess, .. } => {
                        busy = has_running_subprocess;
                        deadline = tokio::time::Instant::now() + quiet_fallback;
                    }
                    TerminalEvent::Output { data, .. } => {
                        deadline = tokio::time::Instant::now() + quiet_fallback;
                        let text = format!("{carry}{data}");
                        let tail_start = text.len().saturating_sub(BRACKETED_PASTE_ON.len() - 1);
                        let mut b = tail_start;
                        while !text.is_char_boundary(b) {
                            b += 1;
                        }
                        carry = text[b..].to_owned();
                        reading = line_editor_reading(&text, reading);
                        if reading {
                            return "ready";
                        }
                    }
                    TerminalEvent::Exited { .. }
                    | TerminalEvent::Closed { .. }
                    | TerminalEvent::Error { .. } => {
                        return "exited";
                    }
                    _ => {}
                }
            }
            () = tokio::time::sleep_until(deadline) => {
                if !busy {
                    return "quiet";
                }
                deadline = tokio::time::Instant::now() + quiet_fallback;
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::PortDiscovery;

    #[test]
    fn resolves_project_scripts_precedence_like_upstream() {
        let project_scripts = vec![ProjectScript {
            id: "s1".into(),
            name: "Setup".into(),
            command: "echo proj".into(),
            icon: "configure".into(),
            run_on_worktree_create: true,
            run_on_settle: None,
            stop_on_settle: None,
            r#async: Some(false),
        }];
        let settings = json!({
            "defaultProjectScripts": [{
                "id": "def",
                "name": "Def",
                "command": "echo def",
                "icon": "configure",
                "runOnWorktreeCreate": true,
            }],
            "projectScriptOverrides": { "p-null": null },
            "projectSettingsOverrides": {
                "p-override": {
                    "defaultProjectScripts": [{
                        "id": "ov",
                        "name": "Override",
                        "command": "echo ov",
                        "icon": "configure",
                        "runOnWorktreeCreate": true,
                    }]
                }
            }
        });
        assert_eq!(
            resolve_project_scripts(&settings, "p-override", &project_scripts)[0].id,
            "ov"
        );
        assert_eq!(
            resolve_project_scripts(&settings, "p-null", &project_scripts)[0].id,
            "def"
        );
        assert_eq!(
            resolve_project_scripts(&settings, "p-proj", &project_scripts)[0].id,
            "s1"
        );
    }

    #[tokio::test]
    async fn runs_sync_setup_script_and_observes_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join("settings.json");
        let settings = Settings::open(settings_path);
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        let ports = PortDiscovery::new();
        let terminals = TerminalManager::new(dir.path().join("logs"), None, ports).unwrap();

        let res = run_script(
            &terminals,
            &settings,
            RunScriptInput {
                thread_id: "t-setup".into(),
                project_id: "p-1".into(),
                workspace_root: dir.path().to_string_lossy().into_owned(),
                worktree_path: worktree.to_string_lossy().into_owned(),
                scripts: vec![ProjectScript {
                    id: "setup".into(),
                    name: "Setup".into(),
                    command: "printf ok-script > done.txt".into(),
                    icon: "configure".into(),
                    run_on_worktree_create: true,
                    run_on_settle: None,
                    stop_on_settle: None,
                    r#async: Some(false),
                }],
                trigger: ScriptTrigger::Setup,
                observe_completion: true,
            },
        )
        .await
        .unwrap();

        assert_eq!(res["status"], "started");
        assert_eq!(res["async"], false);
        assert_eq!(res["exitCode"], 0);
        assert_eq!(
            std::fs::read_to_string(worktree.join("done.txt")).unwrap(),
            "ok-script"
        );
    }

    #[tokio::test]
    async fn quiet_fallback_ignores_events_from_other_terminals() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let flood = tokio::spawn(async move {
            for seq in 1..=20 {
                let _ = tx.send(TerminalEvent::Output {
                    thread_id: "other-thread".into(),
                    terminal_id: "other-term".into(),
                    sequence: seq,
                    data: "noisy\n".into(),
                });
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        });

        let status = tokio::time::timeout(
            Duration::from_millis(150),
            wait_for_shell_readiness(
                &mut rx,
                "target-thread",
                "target-term",
                Duration::from_millis(40),
            ),
        )
        .await
        .expect("readiness deadline must not be starved by unrelated terminal output");
        assert_eq!(status, "quiet");
        flood.abort();
    }

    #[tokio::test]
    async fn completion_deadline_ignores_events_from_other_terminals() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let pattern = Regex::new("__T3_SETUP_DONE___tok:(-?\\d+)").unwrap();
        // The sentinel arrives with no prompt text after it, so only the deadline can finish.
        tx.send(TerminalEvent::Output {
            thread_id: "target-thread".into(),
            terminal_id: "target-term".into(),
            sequence: 1,
            data: "\n__T3_SETUP_DONE___tok:0\n".into(),
        })
        .unwrap();
        let flood = tokio::spawn(async move {
            let mut seq = 1;
            loop {
                seq += 1;
                if tx
                    .send(TerminalEvent::Output {
                        thread_id: "other-thread".into(),
                        terminal_id: "other-term".into(),
                        sequence: seq,
                        data: "noisy\n".into(),
                    })
                    .is_err()
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });

        let code = tokio::time::timeout(
            Duration::from_millis(500),
            wait_for_completion(
                &mut rx,
                "target-thread",
                "target-term",
                &pattern,
                Duration::from_millis(60),
            ),
        )
        .await
        .expect("completion deadline must not be restarted by unrelated terminal output");
        assert_eq!(code, Some(0));
        flood.abort();
    }

    #[test]
    fn open_snapshot_error_reports_terminal_startup_failure() {
        assert_eq!(open_snapshot_error(&json!({ "status": "running" })), None);
        assert_eq!(
            open_snapshot_error(
                &json!({ "status": "error", "lastStartupError": "PTY spawn failed" })
            ),
            Some("PTY spawn failed".to_owned())
        );
        assert_eq!(
            open_snapshot_error(&json!({ "status": "error" })),
            Some("Failed to start project script terminal.".to_owned())
        );
    }
}
