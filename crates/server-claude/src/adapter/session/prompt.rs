//! The prompt a turn sends (`makeClaudeUserMessage` without attachments or skills, and
//! `applyClaudePromptEffortPrefix`).

use serde_json::{Value, json};

/// `isClaudeProviderContinuationTurn`: a turn Claude started on its own, which sends no prompt.
pub(crate) fn is_continuation(input: &Value) -> bool {
    input["message"]["createdBy"] == "agent" && input["message"]["creationSource"] == "provider"
}

/// `applyClaudePromptEffortPrefix`: Ultrathink rides in the prompt, except before a slash
/// command, which the prefix would stop Claude from running.
pub(crate) fn with_effort_prefix(text: &str, effort: Option<&str>) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() || effort != Some("ultrathink") || is_slash_command(trimmed) {
        return trimmed.to_owned();
    }
    if trimmed.starts_with("Ultrathink:") {
        return trimmed.to_owned();
    }
    format!("Ultrathink:\n{trimmed}")
}

/// `/name` followed by whitespace or the end, the name holding no second slash.
fn is_slash_command(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('/') else {
        return false;
    };
    let name_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let name = &rest[..name_end];
    !name.is_empty() && !name.contains('/')
}

/// `makeClaudeUserMessage`: a prompt with its uuid, so Claude's echo of it can be told apart.
pub(crate) fn user_message(text: &str, uuid: &str) -> Value {
    json!({
        "type": "user",
        "message": { "role": "user", "content": text },
        "parent_tool_use_id": null,
        "uuid": uuid,
    })
}

/// The empty prompt that resumes an interrupted turn: Claude replays the turn itself.
pub(crate) fn resume_message(uuid: &str) -> Value {
    json!({
        "type": "user",
        "message": { "role": "user", "content": [] },
        "parent_tool_use_id": null,
        "uuid": uuid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ultrathink_prefixes_a_prompt_but_never_a_command() {
        assert_eq!(
            with_effort_prefix(" fix it ", Some("ultrathink")),
            "Ultrathink:\nfix it"
        );
        assert_eq!(with_effort_prefix("fix it", Some("high")), "fix it");
        assert_eq!(
            with_effort_prefix("/review now", Some("ultrathink")),
            "/review now"
        );
        assert_eq!(
            with_effort_prefix("/usr/bin is odd", Some("ultrathink")),
            "Ultrathink:\n/usr/bin is odd"
        );
        assert_eq!(
            with_effort_prefix("Ultrathink:\nagain", Some("ultrathink")),
            "Ultrathink:\nagain"
        );
    }
}
