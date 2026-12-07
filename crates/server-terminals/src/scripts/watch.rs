//! Watching terminal output for shell readiness and the completion sentinel.

use std::time::Duration;

use regex::Regex;

use crate::manager::TerminalEvent;
use crate::util::utf8_tail;

const PARTIAL_LINE_MAX_BYTES: usize = 4_096;

const BRACKETED_PASTE_OFF: &str = "\x1b[?2004l";

const BRACKETED_PASTE_ON: &str = "\x1b[?2004h";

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

/// Watches the target terminal for the completion sentinel and returns its exit code.
///
/// Once the sentinel is seen without trailing prompt text, completion falls back to a single
/// deadline (`prompt_return_timeout` after the sentinel). The deadline is persistent: events from
/// other terminals on the shared subscription must never push it back.
pub(super) async fn wait_for_completion(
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
                line_buffer = utf8_tail(remainder, PARTIAL_LINE_MAX_BYTES).to_owned();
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

pub(super) async fn wait_for_shell_readiness(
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
                        carry = utf8_tail(&text, BRACKETED_PASTE_ON.len() - 1).to_owned();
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
