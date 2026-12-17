//! What a message's text says it is: a command a provider runs, and the few the server treats on
//! its own (`isSlashCommand`, `isSlashCommandMessage`, `isNativeMaintenanceCommand`,
//! `isCompactionCommandMessage`, `parseGoalCommand`).

use serde_json::Value;

use tern_server_wire::schema::{is_js_whitespace, js_trim};

/// `isSlashCommand` (`composerTrigger.ts`): a command name with nothing attached. A steer that is
/// one waits for its own turn, since a provider runs it in place of the turn's task.
pub fn is_slash_command(text: &str, attachments: &[Value]) -> bool {
    if !attachments.is_empty() {
        return false;
    }
    let Some(rest) = js_trim(text).strip_prefix('/') else {
        return false;
    };
    let name = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '-'))
        .count();
    name > 0 && rest[name..].chars().next().is_none_or(is_js_whitespace)
}

/// `isSlashCommandMessage`: a text that opens with a command, attachments or not. Its turn takes
/// no handed over history, which waits for the next turn.
pub fn is_slash_command_message(text: &str) -> bool {
    let Some(rest) = text.trim_start_matches(is_js_whitespace).strip_prefix('/') else {
        return false;
    };
    let name: usize = rest
        .chars()
        .take_while(|c| !is_js_whitespace(*c) && *c != '/')
        .map(char::len_utf8)
        .sum();
    name > 0 && rest[name..].chars().next().is_none_or(is_js_whitespace)
}

/// `isNativeMaintenanceCommand`: `/compact` or `/logout` alone, which run as turns of their own.
pub fn is_maintenance(text: &str, attachments: &[Value]) -> bool {
    attachments.is_empty()
        && matches!(
            js_trim(text).to_lowercase().as_str(),
            "/compact" | "/logout"
        )
}

/// `isCompactionCommandMessage`: `/compact` alone.
pub fn is_compaction(text: &str, attachments: &[Value]) -> bool {
    attachments.is_empty() && js_trim(text).to_lowercase() == "/compact"
}

/// `parseGoalCommand` found a `/goal` command.
pub fn is_goal(text: &str, attachments: &[Value]) -> bool {
    if !attachments.is_empty() {
        return false;
    }
    js_trim(text)
        .strip_prefix("/goal")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(is_js_whitespace))
}

/// The answer to a steer that is a command running as a turn of its own (`ensureSteeringMessage`).
pub fn steering_refusal(text: &str, attachments: &[Value]) -> Option<&'static str> {
    if is_maintenance(text, attachments) {
        return Some(if is_compaction(text, attachments) {
            "Context compaction must run as a separate turn. Queue it or wait for the active turn to finish."
        } else {
            "Signing out must run as a separate turn. Queue it or wait for the active turn to finish."
        });
    }
    is_goal(text, attachments).then_some(
        "Goal commands must run as a separate turn. Queue it or wait for the active turn to finish.",
    )
}

/// The answer to a steer into a run whose input is one of those commands.
pub fn target_refusal(text: &str, attachments: &[Value]) -> Option<&'static str> {
    is_maintenance(text, attachments).then(|| {
        if is_compaction(text, attachments) {
            "Wait for context compaction to finish before steering the thread."
        } else {
            "Wait for sign-out to finish before steering the thread."
        }
    })
}
